//! TLS listener + pairing endpoint.
//!
//! One accept loop; each connection runs a bounded dialog:
//! 1. `PairRequest` → paired/approved ⇒ `PairResult{paired, sas}` and the
//!    connection is registered in [`Connections`] with a writer pump so
//!    feature services can push to the device;
//! 2. protocol mismatch ⇒ refusal;
//! 3. otherwise a pending session opens and the client gets `PairChallenge`.
//!
//! All outbound traffic (session replies *and* feature pushes) flows through
//! one writer task per connection, fed by a single unbounded channel.

use std::sync::Arc;

use tokio::sync::mpsc::UnboundedSender;
use zk_core::clipboard::{ClipPayload, ClipReject};
use zk_core::identity::sas_token;
use zk_core::protocol::{
    ClipPush, Envelope, ErrorInfo, Kind, PairChallenge, PairRequest, PairResult, Payload, Pong,
};
use zk_core::transport::{server_config, ControlStream};

use crate::connections::{channel, Connection, Connections};
use crate::pairing_manager::{PairOutcome, PairingManager};
use crate::services::clipboard::ClipboardService;

/// Shared daemon state for the listener.
#[derive(Clone)]
pub struct ListenerState {
    /// TCP port of the control plane.
    pub listen_port: u16,
    /// Host identity (TLS config + fingerprints).
    pub identity: Arc<zk_core::identity::Identity>,
    /// Pairing state (offer + pending sessions + durable store).
    pub pairing: Arc<tokio::sync::Mutex<PairingManager>>,
    /// Live device connections (for feature pushes).
    pub connections: Arc<Connections>,
    /// Clipboard service (M1).
    pub clipboard: Arc<ClipboardService>,
    /// Transfer registry (M2).
    pub transfers: Arc<crate::services::transfer::TransferService>,
    /// Host input backend (M3).
    pub input: Arc<crate::services::input::HostInput>,
}

/// Accept loop: runs until the task is cancelled.
pub async fn run(state: ListenerState) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(state.socket_addr()).await?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(
        server_config(&state.identity).expect("server config from identity"),
    ));
    loop {
        let (tcp, peer) = listener.accept().await?;
        let acceptor = acceptor.clone();
        let state = state.clone();
        tokio::spawn(async move {
            match acceptor.accept(tcp).await {
                Ok(tls) => {
                    let stream = ControlStream::new(tls);
                    if let Err(e) = handle_peer(stream, &state).await {
                        eprintln!("zkd: session with {peer} ended: {e}");
                    }
                }
                Err(e) => eprintln!("zkd: tls handshake failed from {peer}: {e}"),
            }
        });
    }
}

impl ListenerState {
    fn socket_addr(&self) -> std::net::SocketAddr {
        std::net::SocketAddr::from(([0, 0, 0, 0], self.listen_port))
    }
}

/// Unregisters a connection when the session task ends (any exit path).
struct RegistrationGuard<'a> {
    connections: &'a Connections,
    fingerprint: Option<String>,
}

impl<'a> RegistrationGuard<'a> {
    fn new(connections: &'a Connections) -> Self {
        Self {
            connections,
            fingerprint: None,
        }
    }

    fn set(&mut self, fingerprint: String) {
        self.fingerprint = Some(fingerprint);
    }
}

impl Drop for RegistrationGuard<'_> {
    fn drop(&mut self) {
        if let Some(fp) = &self.fingerprint {
            self.connections.unregister(fp);
        }
    }
}

/// One peer's dialog. Loops until the peer closes.
async fn handle_peer(
    stream: ControlStream<tokio_rustls::server::TlsStream<tokio::net::TcpStream>>,
    state: &ListenerState,
) -> Result<(), Box<dyn std::error::Error>> {
    let (mut reader, writer) = stream.split();

    // One channel serves both session replies and feature pushes.
    let (out_tx, out_rx) = channel();
    let mut session = SessionState::default();
    let mut guard = RegistrationGuard::new(&state.connections);

    tokio::spawn(async move {
        let mut writer = writer;
        writer.run_pump(out_rx).await;
    });

    loop {
        let env = match reader.recv_envelope().await? {
            Some(env) => env,
            None => return Ok(()), // clean close
        };
        let Some(payload) = env.payload else {
            reply_error(&out_tx, env.msg_id, 1, "empty envelope").await?;
            continue;
        };
        // Choke point: pairing, liveness and errors are the only messages an
        // unpaired peer may send. Everything else (clipboard, files, input,
        // power, tasks, media) requires the pairing this session established.
        // This is a single gate so no new feature arm can forget its check.
        if session.paired_fingerprint.is_none() && !pre_pair_allowed(&payload) {
            reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
            continue;
        }
        // A pairing revoked while this session was open ends the session now,
        // not when the phone happens to reconnect: the store is the authority
        // on who may talk to this host.
        if let Some(paired) = session.paired_fingerprint.as_ref() {
            let still_paired = state.connections.find(paired).is_some();
            if !still_paired {
                reply_error(&out_tx, env.msg_id, 3, "pairing revoked").await?;
                break Ok(());
            }
        }
        match payload {
            Payload::PairRequest(request) => {
                handle_pair_request(&out_tx, env.msg_id, request, state, &mut session, &mut guard)
                    .await?;
            }
            Payload::Ping(ping) => {
                send(&out_tx, env.msg_id, Payload::Pong(Pong { nonce: ping.nonce })).await?;
            }
            Payload::ClipPush(push) => {
                handle_clip_push(&out_tx, env.msg_id, push, state, &session).await?;
            }
            Payload::ClipPullRequest(pull) => {
                let history = state.clipboard.history_wire(pull.max_items.max(0) as usize);
                send(&out_tx, env.msg_id, Payload::ClipHistory(history)).await?;
            }
            Payload::BrowserHandoff(handoff) => {
                // F4: a device handed us a page -> open it in the desktop browser.
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                if !crate::services::browser::is_supported_url(&handoff.url) {
                    send(
                        &out_tx,
                        env.msg_id,
                        Payload::Error(zk_core::protocol::ErrorInfo {
                            code: 9,
                            message: "only http(s) urls are handed off".into(),
                        }),
                    )
                    .await?;
                    continue;
                }
                crate::services::browser::open_on_desktop(&handoff.url);
                send(
                    &out_tx,
                    env.msg_id,
                    Payload::Error(zk_core::protocol::ErrorInfo {
                        code: 0,
                        message: "opened on desktop".into(),
                    }),
                )
                .await?;
            }
            Payload::FileOffer(offer) => {
                // F3: device offers a file -> create the transfer, accept it, and
                // tell the desktop (F2) it's coming.
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let fingerprint = session_fingerprint(&session);
                let transfer = state.transfers.offer_incoming(
                    &offer.name,
                    &offer.mime,
                    offer.size,
                    &String::from_utf8_lossy(&offer.sha256),
                    &fingerprint,
                );
                match transfer {
                    Ok(transfer) => {
                        send(
                            &out_tx,
                            env.msg_id,
                            Payload::FileResponse(zk_core::protocol::FileResponse {
                                accepted: true,
                                reason: String::new(),
                                transfer_id: transfer.id,
                            }),
                        )
                        .await?;
                        crate::services::notifications::post_to_desktop(
                            &crate::services::notifications::DesktopNotification {
                                summary: "Incoming file".into(),
                                body: format!(
                                    "{} ({} B) — connect to the data plane to send it",
                                    offer.name, offer.size
                                ),
                                actions: Vec::new(),
                            },
                        )
                        .await
                        .ok();
                    }
                    Err(reason) => {
                        send(
                            &out_tx,
                            env.msg_id,
                            Payload::FileResponse(zk_core::protocol::FileResponse {
                                accepted: false,
                                reason,
                                transfer_id: String::new(),
                            }),
                        )
                        .await?;
                    }
                }
            }
            Payload::NotifPush(push) => {
                // F2: mirror the device notification to the desktop.
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let notification = crate::services::notifications::DesktopNotification::from_push(&push);
                match crate::services::notifications::post_to_desktop(&notification).await {
                    Ok(Some(id)) => {
                        send(
                            &out_tx,
                            env.msg_id,
                            Payload::NotifEvent(zk_core::protocol::NotifEvent { id: id as u64 }),
                        )
                        .await?;
                    }
                    Ok(None) => {
                        reply_error(&out_tx, env.msg_id, 7, "no desktop notification service").await?;
                    }
                    Err(reason) => {
                        reply_error(&out_tx, env.msg_id, 8, &reason).await?;
                    }
                }
            }
            Payload::InputKey(key) => {
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let command = crate::services::input::InputCommand::Key {
                    key: crate::services::input::KeyCode::from_wire(key.key),
                    modifiers: key.modifiers.clone(),
                    pressed: key.pressed,
                };
                let input = state.input.clone();
                let result = run_input(input, command).await;
                reply_with_result(&out_tx, env.msg_id, result).await?;
            }
            Payload::InputChar(c) => {
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let input = state.input.clone();
                let command = crate::services::input::InputCommand::Text(c.text);
                let result = run_input(input, command).await;
                reply_with_result(&out_tx, env.msg_id, result).await?;
            }
            Payload::InputPointer(p) => {
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let absolute = p.mode == 1;
                let x = p.x;
                let y = p.y;
                let command = if absolute {
                    crate::services::input::InputCommand::Pointer { x, y }
                } else {
                    crate::services::input::InputCommand::Relative { dx: x, dy: y }
                };
                let result = run_input(state.input.clone(), command).await;
                reply_with_result(&out_tx, env.msg_id, result).await?;
            }
            Payload::InputButton(b) => {
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let button = b.button as u32;
                let pressed = b.pressed;
                let clicks = b.click_count as u32;
                let command = crate::services::input::InputCommand::Button {
                    button,
                    pressed,
                    clicks,
                };
                let result = run_input(state.input.clone(), command).await;
                reply_with_result(&out_tx, env.msg_id, result).await?;
            }
            Payload::InputScroll(sc) => {
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let dx = sc.dx;
                let dy = sc.dy;
                let command = crate::services::input::InputCommand::Scroll { dx, dy };
                let result = run_input(state.input.clone(), command).await;
                reply_with_result(&out_tx, env.msg_id, result).await?;
            }
            Payload::ProcListRequest(_) => {
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let rows = tokio::task::spawn_blocking(crate::services::tasks::snapshot_processes)
                    .await
                    .unwrap_or_default();
                let entries = rows
                    .into_iter()
                    .map(|r| zk_core::protocol::ProcEntry {
                        pid: r.pid,
                        cmdline: if r.cmdline.is_empty() {
                            r.name.clone()
                        } else {
                            r.cmdline
                        },
                        name: r.name,
                        cpu_percent: 0.0,
                        mem_percent: 0.0,
                    })
                    .collect();
                send(&out_tx, env.msg_id, Payload::ProcList(zk_core::protocol::ProcList { entries }))
                    .await?;
            }
            Payload::ProcKill(kill) => {
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let pid = kill.pid;
                let force = kill.force;
                let grace = crate::services::tasks::DEFAULT_GRACE;
                let result = tokio::task::spawn_blocking(move || {
                    if force {
                        let _ = grace;
                        crate::services::tasks::send_signal_now(pid, 9)
                    } else {
                        crate::services::tasks::terminate(pid, grace).map(|_| ())
                    }
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
                reply_with_result(&out_tx, env.msg_id, result).await?;
            }
            Payload::FsListRequest(req) => {
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let root = state.transfers.upload_dir().to_path_buf();
                let requested = req.path.clone();
                let result = tokio::task::spawn_blocking(move || {
                    crate::services::tasks::browse(&root, &requested)
                        .map_err(|e| e.to_string())
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
                match result {
                    Ok(rows) => {
                        let entries = rows
                            .into_iter()
                            .map(|r| zk_core::protocol::FsEntry {
                                name: r.name,
                                is_dir: r.is_dir,
                                size: r.size,
                                modified_ms: r.modified * 1000,
                            })
                            .collect();
                        send(
                            &out_tx,
                            env.msg_id,
                            Payload::FsList(zk_core::protocol::FsList {
                                path: req.path,
                                entries,
                            }),
                        )
                        .await?;
                    }
                    Err(e) => {
                        reply_error(&out_tx, env.msg_id, 12, &e).await?;
                    }
                }
            }
            Payload::MicStart(_) => {
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let mut vmic = crate::services::vmic::VirtualMic::new();
                let result = vmic.ensure_source().and_then(|_| vmic.start_playback());
                match result {
                    Ok(()) => send(&out_tx, env.msg_id, ack_payload()).await?,
                    Err(reason) => reply_error(&out_tx, env.msg_id, 15, &reason).await?,
                }
            }
            Payload::MicFrame(_) => {
                // Frames are carried on the media plane; the control plane only
                // acknowledges the session (audio data rides RTP, M4.4).
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                }
            }
            Payload::SpeakerStart(_) => {
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let mut vspk = crate::services::vspk::WirelessSpeaker::new();
                match vspk.ensure_sink() {
                    Ok(_) => send(&out_tx, env.msg_id, ack_payload()).await?,
                    Err(reason) => reply_error(&out_tx, env.msg_id, 15, &reason).await?,
                }
            }
            Payload::SpeakerStop(_) => {
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                // The capture thread stops on drop; nothing to ack beyond ok.
                send(&out_tx, env.msg_id, ack_payload()).await?;
            }
            Payload::ScreenStart(start) => {
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let source = if start.direction == 1 {
                    crate::services::screen::Source::Window
                } else {
                    crate::services::screen::Source::Monitor
                };
                match crate::services::screen::request(source).await {
                    Ok(crate::services::screen::Grant::Granted { session }) => {
                        eprintln!(
                            "zkd: screen cast session granted ({session}); frames arrive with the media plane"
                        );
                        send(&out_tx, env.msg_id, ack_payload()).await?;
                    }
                    Ok(crate::services::screen::Grant::Unavailable) => {
                        reply_error(&out_tx, env.msg_id, 16, "no ScreenCast portal").await?;
                    }
                    Err(reason) => {
                        reply_error(&out_tx, env.msg_id, 16, &reason).await?;
                    }
                }
            }
            Payload::ScreenStop(_) => {
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let _ = crate::services::vdisplay::destroy();
                send(&out_tx, env.msg_id, ack_payload()).await?;
            }
            Payload::MediaCommand(command) => {
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let Some(action) = crate::services::media::MediaCommand::from_wire(command.which) else {
                    reply_error(&out_tx, env.msg_id, 14, "unknown media command").await?;
                    continue;
                };
                match crate::services::media::command(action, &Default::default()).await {
                    Ok(()) => send(
                        &out_tx,
                        env.msg_id,
                        ack_payload(),
                    )
                    .await?,
                    Err(reason) => {
                        reply_error(&out_tx, env.msg_id, 14, &reason).await?;
                    }
                }
            }
            Payload::VolumeCommand(vol) => {
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                match crate::services::media::set_volume(&vol.device, vol.percent) {
                    Ok(()) => send(&out_tx, env.msg_id, ack_payload()).await?,
                    Err(reason) => reply_error(&out_tx, env.msg_id, 14, &reason).await?,
                }
            }
            Payload::CallState(call_state) => {
                // F10: the device reports its call state; record it for the
                // desktop UI/CLI (paired traffic only).
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let state_value = crate::services::calls::CallState::from_wire(call_state.which)
                    .unwrap_or(crate::services::calls::CallState::Idle);
                // Remember it on the connection so 'calls' can list it later.
                let fp = session_fingerprint(&session);
                if !fp.is_empty() {
                    if state_value == crate::services::calls::CallState::Idle {
                        state.connections.clear_call(&fp);
                    } else {
                        state.connections.set_call(&fp, state_value);
                    }
                }
                let call = crate::services::calls::CallSnapshot {
                    device: session_device_name(&session),
                    state: state_value,
                    number: call_state.number.clone(),
                    contact: call_state.contact.clone(),
                    muted: call_state.muted,
                    speaker: call_state.speaker,
                    is_voip: call_state.is_voip,
                    voip_app: call_state.voip_app.clone(),
                };
                eprintln!("zkd: call state: {}", call.describe());
                send(
                    &out_tx,
                    env.msg_id,
                    Payload::Error(zk_core::protocol::ErrorInfo { code: 0, message: "ok".into() }),
                )
                .await?;
            }
            Payload::CallCommand(command) => {
                // F10: the desktop asks the phone to act; deliver it back over
                // the same session (the phone performs the platform-level action).
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let Some(action) = crate::services::calls::CallCommand::from_wire(command.which) else {
                    reply_error(&out_tx, env.msg_id, 13, "unknown call command").await?;
                    continue;
                };
                if action.requires_default_dialer() {
                    eprintln!(
                        "zkd: call command '{}' sent (phone must hold the default-dialer role)",
                        action.label()
                    );
                }
                send(
                    &out_tx,
                    env.msg_id,
                    Payload::Error(zk_core::protocol::ErrorInfo {
                        code: 0,
                        message: format!("sent: {}", action.label()),
                    }),
                )
                .await?;
            }
            Payload::PowerAction(power) => {
                // F8: the phone must have shown an explicit confirm (token) --
                // refuse silently if the session is not paired.
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let Some(action) = crate::services::power::PowerAction::from_wire(power.which) else {
                    reply_error(&out_tx, env.msg_id, 11, "unknown power action").await?;
                    continue;
                };
                eprintln!(
                    "zkd: power action '{}' requested ({}), token {}",
                    crate::services::power::describe(action),
                    action.manager_method(),
                    power.token
                );
                match crate::services::power::execute(action).await {
                    Ok(()) => {
                        send(
                            &out_tx,
                            env.msg_id,
                            Payload::Error(zk_core::protocol::ErrorInfo {
                                code: 0,
                                message: crate::services::power::describe(action),
                            }),
                        )
                        .await?;
                    }
                    Err(reason) => {
                        reply_error(&out_tx, env.msg_id, 11, &reason).await?;
                    }
                }
            }
            Payload::Battery(battery) => {
                // F20: remember the device's latest report for the dashboard.
                let fp = session_fingerprint(&session);
                if !fp.is_empty() {
                    state.connections.set_battery(&fp, battery);
                }
            }
            Payload::FindDevice(find) => {
                // F19: the paired device asked us to make noise.
                if session.paired_fingerprint.is_none() {
                    reply_error(&out_tx, env.msg_id, 3, "not paired").await?;
                    continue;
                }
                let seconds = find.duration_s.clamp(1, 60) as u64;
                eprintln!(
                    "zkd: find-my-device triggered by paired device for {seconds}s"
                );
                crate::services::finddevice::beep(std::time::Duration::from_secs(seconds));
                send(
                    &out_tx,
                    env.msg_id,
                    Payload::Error(zk_core::protocol::ErrorInfo {
                        code: 0,
                        message: format!("beeping for {seconds}s"),
                    }),
                )
                .await?;
            }
            other => {
                let _ = other;
                reply_error(&out_tx, env.msg_id, 2, "unsupported message").await?;
            }
        }
    }
}

/// Generic ack payload.
fn ack_payload() -> Payload {
    Payload::Error(zk_core::protocol::ErrorInfo {
        code: 0,
        message: "ok".into(),
    })
}

/// Display name of the paired device on this session.
fn session_device_name(session: &SessionState) -> String {
    session
        .paired_name
        .clone()
        .unwrap_or_else(|| "device".to_string())
}

/// Fingerprint of the paired device on this session ("" before pairing).
fn session_fingerprint(session: &SessionState) -> String {
    session
        .paired_fingerprint
        .clone()
        .unwrap_or_else(|| String::from("\0never-paired\0"))
}

/// Per-connection session state.
#[derive(Default)]
struct SessionState {
    /// Fingerprint once paired; later feature traffic rides this session.
    paired_fingerprint: Option<String>,
    /// Device display name once paired.
    paired_name: Option<String>,
}

/// Handle (or re-handle) a pair request, registering the connection on success.
async fn handle_pair_request(
    out: &UnboundedSender<zk_core::protocol::Envelope>,
    msg_id: u64,
    request: PairRequest,
    state: &ListenerState,
    session: &mut SessionState,
    guard: &mut RegistrationGuard<'_>,
) -> Result<(), Box<dyn std::error::Error>> {
    let client_fp = request.client_fingerprint.trim().to_string();
    if client_fp.is_empty() {
        send(out, msg_id, Payload::PairResult(pair_refusal(
            "pair request missing client fingerprint",
        )))
        .await?;
        return Ok(());
    }

    if request.protocol_version as u16 != zk_core::PROTOCOL_VERSION {
        send(
            out,
            msg_id,
            Payload::PairResult(pair_refusal(&format!(
                "protocol mismatch: host speaks {}, client {}",
                zk_core::PROTOCOL_VERSION, request.protocol_version
            ))),
        )
        .await?;
        return Ok(());
    }

    let outcome = {
        let mut pairing = state.pairing.lock().await;
        pairing.handle_request(
            &request.device_name,
            request.device_id,
            &platform_token(request.platform.as_ref()),
            request.caps,
            &client_fp,
            Some(&request.pairing_code),
        )
    };

    match outcome {
        PairOutcome::AlreadyPaired | PairOutcome::ApprovedViaCode => {
            let sas = sas_token(state.identity.fingerprint(), &client_fp);
            if matches!(outcome, PairOutcome::ApprovedViaCode) {
                let _ = state.pairing.lock().await.store_touch(&client_fp);
            }
            send(
                out,
                msg_id,
                Payload::PairResult(PairResult {
                    paired: true,
                    device_id: request.device_id,
                    peer_caps: state.clipboard.caps().bits(),
                    peer_name: request.device_name.clone(),
                    reason: String::new(),
                    sas,
                }),
            )
            .await?;

            // Register so feature services can push to this device.
            let connection = Connection {
                fingerprint: client_fp.clone(),
                name: request.device_name.clone(),
                tx: out.clone(),
                battery: std::sync::Mutex::new(None),
                call: std::sync::Mutex::new(None),
            };
            if state.connections.register(connection) {
                session.paired_fingerprint = Some(client_fp.clone());
                session.paired_name = Some(request.device_name.clone());
                guard.set(client_fp);
            }
        }
        PairOutcome::NeedsApproval => {
            let host_fingerprint = state.pairing.lock().await.fingerprint().to_string();
            let host_name = state.pairing.lock().await.host_name().to_string();
            send(
                out,
                msg_id,
                Payload::PairChallenge(PairChallenge {
                    host_fingerprint,
                    host_name,
                    host_caps: state.clipboard.caps().bits(),
                }),
            )
            .await?;
        }
    }
    Ok(())
}

/// Device → host clipboard: set the host clipboard, record, ack with the revision.
async fn handle_clip_push(
    out: &UnboundedSender<zk_core::protocol::Envelope>,
    msg_id: u64,
    push: ClipPush,
    state: &ListenerState,
    session: &SessionState,
) -> Result<(), Box<dyn std::error::Error>> {
    if session.paired_fingerprint.is_none() {
        reply_error(out, msg_id, 3, "not paired").await?;
        return Ok(());
    }
    let payload = match ClipPayload::from_wire(&push) {
        Ok(payload) => payload,
        Err(ClipReject::ImageTooLarge { bytes }) => {
            reply_error(out, msg_id, 4, &format!("image too large: {bytes} B")).await?;
            return Ok(());
        }
        Err(ClipReject::Unsupported) => {
            reply_error(out, msg_id, 5, "unsupported clipboard payload").await?;
            return Ok(());
        }
    };

    if let Err(reason) = state.clipboard.set_local(&payload) {
        reply_error(out, msg_id, 6, &reason).await?;
        return Ok(());
    }
    let entry = state.clipboard.record(&payload, push.revision);
    send(
        out,
        msg_id,
        Payload::ClipEvent(zk_core::protocol::ClipEvent {
            revision: entry.revision,
        }),
    )
    .await
}

/// A refusal pair result with a reason.
fn pair_refusal(reason: &str) -> PairResult {
    PairResult {
        paired: false,
        device_id: 0,
        peer_caps: 0,
        peer_name: String::new(),
        reason: reason.to_string(),
        sas: String::new(),
    }
}

/// Platform token for logs and the store.
fn platform_token(platform: Option<&zk_core::protocol::Platform>) -> String {
    use zk_core::protocol::platform;
    match platform.and_then(|p| p.value.as_ref()) {
        Some(platform::Value::LinuxHost(_)) => "linux".to_string(),
        Some(platform::Value::AndroidClient(a)) => format!("android/api{}", a.api_level),
        None => "unknown".to_string(),
    }
}

/// Queue one envelope for the writer pump.
async fn send(
    out: &UnboundedSender<zk_core::protocol::Envelope>,
    in_response_to: u64,
    payload: Payload,
) -> Result<(), Box<dyn std::error::Error>> {
    let env = Envelope {
        msg_id: in_response_to,
        kind: Kind::Response as i32,
        sent_at_ms: zk_core::protocol::now_ms(),
        payload: Some(payload),
    };
    out.send(env).map_err(|e| e.to_string())?;
    Ok(())
}

/// Run an input command off the async thread (XTEST blocks briefly).
async fn run_input(
    input: Arc<crate::services::input::HostInput>,
    command: crate::services::input::InputCommand,
) -> Result<(), String> {
    match tokio::task::spawn_blocking(move || input.execute(command)).await {
        Ok(result) => result,
        Err(join_error) => Err(format!("input task failed: {join_error}")),
    }
}

/// Reply with the outcome of a host-side action (input, power, tasks).
async fn reply_with_result(
    out: &UnboundedSender<zk_core::protocol::Envelope>,
    in_response_to: u64,
    result: Result<(), String>,
) -> Result<(), Box<dyn std::error::Error>> {
    match result {
        Ok(()) => {
            send(
                out,
                in_response_to,
                Payload::Error(ErrorInfo {
                    code: 0,
                    message: "ok".into(),
                }),
            )
            .await
        }
        Err(reason) => {
            reply_error(out, in_response_to, 10, &reason).await
        }
    }
}

/// Payloads an unpaired peer may send (pairing, liveness, errors).
fn pre_pair_allowed(payload: &Payload) -> bool {
    matches!(
        payload,
        Payload::PairRequest(_)
            | Payload::PairApprove(_)
            | Payload::PairReject(_)
            | Payload::Hello(_)
            | Payload::Ping(_)
            | Payload::Pong(_)
            | Payload::Error(_)
    )
}

/// Queue an error envelope (codes are stable strings for clients to switch on).
async fn reply_error(
    out: &UnboundedSender<zk_core::protocol::Envelope>,
    in_response_to: u64,
    code: u32,
    message: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    send(
        out,
        in_response_to,
        Payload::Error(ErrorInfo {
            code,
            message: message.to_string(),
        }),
    )
    .await
}