//! Daemon supervisor: owns identity, device store and pairing state; spawns
//! the service tasks and keeps their bookkeeping honest.
//!
//! Memory posture (docs/MEMORY_BUDGET.md): a current-thread runtime, three
//! long-lived tasks (announce / accept / local api) and a 30 s ticker that
//! expires stale pairings. No worker pools, no per-connection buffers beyond
//! the framed envelopes.

use std::sync::Arc;
use std::time::Duration;

use crate::config::Config;
use crate::connections::Connections;
use crate::hostcaps;
use crate::pairing_manager::PairingManager;
use crate::services::announce;
use crate::services::clipboard::{self, ClipboardService};
use crate::services::listen::{self, ListenerState};
use crate::services::localapi::{self, LocalApiState};

/// Ticker interval for housekeeping (pairing expiry, etc.).
const TICK: Duration = Duration::from_secs(30);

/// Long-lived daemon components.
pub struct Supervisor {
    config: Config,
    identity: Arc<zk_core::identity::Identity>,
    store: zk_core::pairing::DeviceStore,
}

impl Supervisor {
    /// Load (or create) the identity and device store from config paths.
    pub fn bootstrap(config: Config) -> Result<Self, String> {
        std::fs::create_dir_all(&config.identity_dir)
            .map_err(|e| format!("identity dir: {e}"))?;
        let identity = zk_core::identity::Identity::load_or_create(&config.identity_dir)
            .map_err(|e| format!("identity: {e}"))?;
        std::fs::create_dir_all(&config.state_dir)
            .map_err(|e| format!("state dir: {e}"))?;
        let store = zk_core::pairing::DeviceStore::load_or_create(config.devices_path())
            .map_err(|e| format!("device store: {e}"))?;
        Ok(Self {
            config,
            identity: Arc::new(identity),
            store,
        })
    }

    /// Run until the process is asked to stop. Returns on graceful shutdown.
    pub async fn run(self) -> Result<(), String> {
        let port = self.config.listen.port();

        let pairing = Arc::new(tokio::sync::Mutex::new(PairingManager::new(
            (*self.identity).clone(),
            self.store.clone(),
            self.config.device_name.clone(),
        )));

        // M3: host input backend (XTEST on X11; unavailable on Wayland hosts).
        let input = Arc::new(crate::services::input::HostInput::detect());
        let state_input_available = input.available();
        eprintln!("zkd: input backend: {}", input.kind());

        // M1: clipboard backend + connection registry.
        let mut clipboard = ClipboardService::detect();
        let announced_caps = hostcaps::announced_caps(clipboard.caps().bits());
        let clipboard_watch = clipboard.take_watch();
        let clipboard = Arc::new(clipboard);
        let connections = Arc::new(Connections::new());
        eprintln!("zkd: clipboard backend: {}", clipboard.kind());

        // Watch bridge: blocking X11 thread -> async push to paired devices.
        let clipboard_push = clipboard.clone();
        let connections_push = connections.clone();
        let watch_task = tokio::spawn(async move {
            let Some(watch_rx) = clipboard_watch else {
                return;
            };
            let (bridge_tx, mut bridge_rx) = tokio::sync::mpsc::unbounded_channel();
            std::thread::spawn(move || {
                while let Ok(payload) = watch_rx.recv() {
                    if bridge_tx.send(payload).is_err() {
                        break;
                    }
                }
            });
            while let Some(payload) = bridge_rx.recv().await {
                let entry = clipboard_push.record_local(&payload);
                let envelope = zk_core::protocol::Envelope {
                    msg_id: entry.revision as u64,
                    kind: zk_core::protocol::Kind::Event as i32,
                    sent_at_ms: clipboard::clipip_now_ms(),
                    payload: Some(zk_core::protocol::Payload::ClipPush(
                        payload.to_wire(entry.revision),
                    )),
                };
                let delivered = connections_push.send_all(envelope);
                if delivered > 0 {
                    eprintln!(
                        "zkd: clipboard -> {delivered} device(s) (rev {}, {} B)",
                        entry.revision,
                        payload.approx_bytes()
                    );
                }
            }
        });

        // M2: transfer registry (uploads land in the configured directory).
        let transfers = Arc::new(crate::services::transfer::TransferService::with_upload_dir(
            self.config.transfer_dir.clone(),
        ));

        // F16: the edge-crossing cursor needs cursor reads + injection (X11).
        if state_input_available {
            eprintln!("zkd: cross-device cursor available (X11 XTest + cursor reads)");
        } else {
            eprintln!("zkd: cross-device cursor unavailable (no X cursor access)");
        }

        // F8: outstanding power approvals (the second approval the schema asks
        // for; minted on demand and consumed by a matching `PowerAction`).
        let approvals = Arc::new(crate::services::power::Approvals::new());

        // F12: report whether a virtual monitor can be created (X11/RandR 1.5).
        // F23: web portal tokens (the HTTP server lands with M6).
        let portal = Arc::new(crate::services::portal::Portal::new(
            self.config.transfer_dir.clone(),
        ));
        eprintln!(
            "zkd: web portal ready (uploads land in {})",
            portal.upload_dir().display()
        );


        if crate::services::vdisplay::list_outputs().is_ok() {
            eprintln!("zkd: extended display available (X11 RandR monitors)");
        } else {
            eprintln!("zkd: extended display unavailable (no RandR monitor support)");
        }

        // F11: report whether the ScreenCast portal exists (GNOME's mechanism).
        let _screen_probe = tokio::spawn(async {
            if crate::services::screen::available().await {
                eprintln!("zkd: screen mirroring available (xdg-desktop-portal ScreenCast)");
            } else {
                eprintln!("zkd: screen mirroring unavailable (no ScreenCast portal)");
            }
        });

        // F14/F15: the audio backends must live for the daemon's lifetime —
        // they own the PipeWire modules, and dropping them unloads those
        // modules (the Drop impls clean up). One shared holder is what makes
        // "created at startup, removed at shutdown" hold, and it is also what
        // `SpeakerStart`/`MicStart` use: a device created inside a request
        // handler died at the end of the match arm.
        let audio = Arc::new(crate::services::audio::AudioDevices::new());
        let audio_probe = audio.clone();
        let audio_report = tokio::task::spawn_blocking(move || {
            let mut report = Vec::new();
            match audio_probe.ensure_speaker() {
                Ok(true) => report.push(format!(
                    "virtual speaker created ({})",
                    crate::services::vspk::SINK_NAME
                )),
                Ok(false) => report.push(format!(
                    "virtual speaker already present ({})",
                    crate::services::vspk::SINK_NAME
                )),
                Err(e) => report.push(format!("virtual speaker unavailable: {e}")),
            }
            match audio_probe.ensure_mic() {
                Ok(true) => report.push(format!(
                    "virtual mic created ({})",
                    crate::services::vmic::SOURCE_NAME
                )),
                Ok(false) => report.push(format!(
                    "virtual mic already present ({})",
                    crate::services::vmic::SOURCE_NAME
                )),
                Err(e) => report.push(format!("virtual mic unavailable: {e}")),
            }
            report
        });
        let _audio_guard = audio.clone();
        let audio_report = audio_report.await.unwrap_or_default();
        for line in audio_report {
            eprintln!("zkd: {line}");
        }

        // F7: foreground-app watcher (X11/EWMH) driving smart context buttons.
        // The poll is blocking X I/O, so it runs on the blocking pool with one
        // display opened for the daemon's lifetime: doing it inline on the
        // current-thread runtime stalled every other task twice a second.
        let foreground_task = tokio::spawn({
            let connections = connections.clone();
            async move {
                let mut last = String::new();
                let watcher = std::sync::Arc::new(
                    tokio::task::spawn_blocking(crate::services::foreground::ForegroundWatcher::open)
                        .await
                        .unwrap_or_default(),
                );
                loop {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    let poll = watcher.clone();
                    let app = match tokio::task::spawn_blocking(move || poll.poll()).await {
                        Ok(app) => app,
                        Err(join_error) => {
                            eprintln!("zkd: foreground watcher task failed: {join_error}");
                            continue;
                        }
                    };
                    let Some(app) = app else {
                        continue; // no X display: nothing to report
                    };
                    if app.app_id.is_empty() || app.app_id == last {
                        continue;
                    }
                    last = app.app_id.clone();
                    let envelope = zk_core::protocol::Envelope {
                        msg_id: 0,
                        kind: zk_core::protocol::Kind::Event as i32,
                        sent_at_ms: crate::services::clipboard::clipip_now_ms(),
                        payload: Some(zk_core::protocol::Payload::ForegroundApp(
                            zk_core::protocol::ForegroundApp {
                                app_id: app.app_id,
                                title: app.title,
                            },
                        )),
                    };
                    if connections.send_all(envelope) > 0 {
                        eprintln!("zkd: foreground app -> {last}");
                    }
                }
            }
        });

        // F21: automations engine with default rules.
        let automations = Arc::new(std::sync::Mutex::new(
            crate::services::automations::Engine::new(),
        ));
        {
            let loaded = automations
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .load_json(crate::services::automations::DEFAULT_RULES);
            eprintln!("zkd: automations loaded ({loaded} rules)");
        }

        // --- services -------------------------------------------------------
        // The announce packet is rebuilt per tick from the *current* LAN
        // address: building it once at startup is what left mDNS advertising a
        // stale IP after a DHCP renew or adapter switch.
        let announce_config = announce::AnnounceConfig {
            mdns_group: self.config.mdns,
            instance: self.config.device_name.clone(),
            host: self.config.device_name.clone(),
            port,
            caps: announced_caps.bits(),
            session: zk_core::discovery::detect_session().as_str().to_string(),
            data_port: self.config.data_port,
        };
        let mdns_announce = tokio::spawn({
            let config = announce_config.clone();
            let interval = self.config.announce_interval;
            async move {
                if let Err(e) = announce::run(config, interval).await {
                    eprintln!("zkd: mdns announce stopped: {e}");
                }
            }
        });

        let listener = tokio::spawn({
            let state = ListenerState {
                listen_port: port,
                identity: self.identity.clone(),
                pairing: pairing.clone(),
                connections: connections.clone(),
                clipboard: clipboard.clone(),
                transfers: transfers.clone(),
                input: input.clone(),
                approvals: approvals.clone(),
                audio: audio.clone(),
            };
            async move {
                if let Err(e) = listen::run(state).await {
                    eprintln!("zkd: listener stopped: {e}");
                }
            }
        });

        // M2: TLS data plane for file transfers (control negotiates, this streams).
        let data_task = tokio::spawn({
            let identity = self.identity.clone();
            let transfers = transfers.clone();
            let connections = connections.clone();
            let port = self.config.data_port;
            async move {
                if let Err(e) = crate::services::datalistener::run(
                    crate::services::datalistener::DataListenerState {
                        identity,
                        transfers,
                        connections,
                        port,
                    },
                )
                .await
                {
                    eprintln!("zkd: data listener stopped: {e}");
                }
            }
        });

        // F2: desktop action clicks -> paired devices (no-op without a session bus).
        let actions_task = tokio::spawn({
            let connections = connections.clone();
            async move {
                crate::services::notifications::run_action_listener(connections).await;
            }
        });

// F20: battery push task (no-op on desktops without a battery).
        let battery_task = tokio::spawn({
            let connections = connections.clone();
            async move {
                crate::services::battery::run(
                    crate::services::battery::PUSH_INTERVAL,
                    connections,
                )
                .await;
            }
        });

        let local_api = tokio::spawn({
            let state = LocalApiState {
                listen_port: port,
                identity: self.identity.clone(),
                pairing: pairing.clone(),
                connections: connections.clone(),
                clipboard: clipboard.clone(),
                transfers: transfers.clone(),
                input: input.clone(),
                portal: portal.clone(),
                approvals: approvals.clone(),
                audio: audio.clone(),
            };
            let socket = self.config.socket_path();
            async move {
                if let Err(e) = localapi::run(state, socket).await {
                    eprintln!("zkd: local api stopped: {e}");
                }
            }
        });

        let ticker = tokio::spawn({
            let pairing = pairing.clone();
            let transfers = transfers.clone();
            async move {
                let mut last_connected = connections.len();
                loop {
                    tokio::time::sleep(TICK).await;
                    let expired = pairing.lock().await.expire_stale();
                    if expired > 0 {
                        eprintln!("zkd: expired {expired} stale pairing(s)");
                    }
                    // Batched last-seen persistence: one small write per tick at
                    // most, never inside the pairing lock a request needs.
                    let mut pairing = pairing.lock().await;
                    if pairing.flush_seen() {
                        eprintln!("zkd: persisted device last-seen updates");
                    }
                    drop(pairing);
                    // F21: connection-change events drive the engine.
                    let connected = connections.len();
                    if connected != last_connected {
                        let trigger = if connected > last_connected {
                            crate::services::automations::Trigger::PeerOnline { peer: "*".into() }
                        } else {
                            crate::services::automations::Trigger::PeerOffline { peer: "*".into() }
                        };
                        let event = crate::services::automations::Event {
                            trigger,
                            peer: "*".into(),
                            text: String::new(),
                        };
                        let actions = automations
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .match_event(&event, crate::services::automations::COOLDOWN);
                        run_automation_actions(
                            actions,
                            &clipboard,
                            &connections,
                            &audio,
                            &approvals,
                        )
                        .await;
                        last_connected = connected;
                    }
                    let stale = transfers.expire_stale();
                    if stale > 0 {
                        eprintln!("zkd: expired {stale} stale transfer(s)");
                    }
                }
            }
        });

        // --- first-run guidance --------------------------------------------
        let paired = pairing.lock().await.store().devices().iter().filter(|d| !d.revoked).count();
        if paired == 0 {
            eprintln!(
                "zkd: no devices paired yet. Open the Zypherknot app and pair a phone — it shows the pairing QR."
            );
        } else {
            eprintln!("zkd: {paired} paired device(s) restored");
        }
        eprintln!(
            "zkd: listening on :{port} (protocol {}, fingerprint {})",
            zk_core::PROTOCOL_VERSION,
            &self.identity.fingerprint()[..16.min(self.identity.fingerprint().len())]
        );

        // --- shutdown -------------------------------------------------------
        wait_for_shutdown_signal().await;
        eprintln!("zkd: shutting down");
        mdns_announce.abort();
        listener.abort();
        local_api.abort();
        ticker.abort();
        battery_task.abort();
        foreground_task.abort();
        data_task.abort();
        actions_task.abort();
        watch_task.abort();
        if let Err(e) = std::fs::remove_file(self.config.socket_path()) {
        // A leftover socket is harmless (the next start removes it), but saying
        // so is better than swallowing it silently.
        if e.kind() != std::io::ErrorKind::NotFound {
            eprintln!("zkd: could not remove the control socket: {e}");
        }
    }
        Ok(())
    }
}

/// Execute the actions a matched rule produced.
///
/// The engine stays pure and testable; this is the impure half. Before this,
/// matched actions were only `eprintln!`'d, so the shipped default rules
/// ("clipboard on connect", "lock at 5 %") did nothing at all.
async fn run_automation_actions(
    actions: Vec<crate::services::automations::Action>,
    clipboard: &Arc<ClipboardService>,
    connections: &Arc<Connections>,
    audio: &Arc<crate::services::audio::AudioDevices>,
    approvals: &Arc<crate::services::power::Approvals>,
) {
    use crate::services::automations::Action;
    for action in actions {
        match action {
            Action::SendClipboard => {
                // Share the host clipboard with every connected device.
                let Some(entry) = clipboard.latest_revision() else {
                    continue; // nothing copied yet
                };
                let payload = entry.payload.clone();
                let wire = payload.to_wire(entry.revision);
                let delivered = connections.send_all(zk_core::protocol::Envelope {
                    msg_id: entry.revision as u64,
                    kind: zk_core::protocol::Kind::Event as i32,
                    sent_at_ms: crate::services::clipboard::clipip_now_ms(),
                    payload: Some(zk_core::protocol::Payload::ClipPush(wire)),
                });
                eprintln!("zkd: automation sent clipboard rev {} to {delivered} device(s)", entry.revision);
            }
            Action::Power { what } => {
                // A rule can still lock the session: it needs the same second
                // approval as any other power action, minted for the local user.
                let Some(action) = crate::services::power::PowerAction::from_wire(
                    match what.as_str() {
                        "off" => 0,
                        "reboot" => 1,
                        "sleep" => 2,
                        "hibernate" => 3,
                        "lock" => 4,
                        "suspend-then-hibernate" => 5,
                        _ => -1,
                    },
                ) else {
                    eprintln!("zkd: automation: unknown power action '{what}'");
                    continue;
                };
                let code = approvals.request(action);
                eprintln!(
                    "zkd: automation wants {} — approval code {code} (present it as the PowerAction token)",
                    crate::services::power::describe(action)
                );
                crate::services::notifications::post_to_desktop(
                    &crate::services::notifications::DesktopNotification {
                        summary: "Zypherknot automation".into(),
                        body: format!(
                            "Approve {} with code {code}",
                            crate::services::power::describe(action)
                        ),
                        actions: Vec::new(),
                    },
                )
                .await
                .ok();
            }
            Action::FindDevice { seconds } => {
                let started = crate::services::finddevice::beep(
                    std::time::Duration::from_secs(seconds.min(60) as u64),
                );
                eprintln!("zkd: automation beep for {seconds}s: {started}");
            }
            Action::Notify { title, body } => {
                crate::services::notifications::post_to_desktop(
                    &crate::services::notifications::DesktopNotification {
                        summary: title,
                        body,
                        actions: Vec::new(),
                    },
                )
                .await
                .ok();
            }
            Action::OpenUrl { url } => {
                if crate::services::browser::is_supported_url(&url) {
                    crate::services::browser::open_on_desktop(&url);
                } else {
                    eprintln!("zkd: automation: refusing to open {url}");
                }
            }
        }
    }
    let _ = audio;
}

/// Ctrl-C or SIGTERM (systemd stop) → return.
async fn wait_for_shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = match signal(SignalKind::terminate()) {
        Ok(sig) => sig,
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
            return;
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {},
        _ = term.recv() => {},
    }
}
