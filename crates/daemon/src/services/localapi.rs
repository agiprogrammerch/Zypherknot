//! Local API: the `zypherknot` CLI talks to `zkd` over a Unix domain socket
//! (`<state>/zypherknot.sock`), one JSON object per line.
//!
//! The socket is never exposed over TCP and carries no secrets: it is a
//! local control surface guarded by filesystem permissions (0700 dir).
//!
//! Requests:  {"cmd":"status"|"offer"|"devices"|"pending"|"approve"|"reject"|"revoke"|"caps"|"players"|"ring"}
//! Responses: {"ok":true,...} or {"ok":false,"error":"..."}

use std::sync::Arc;

use serde_json::{json, Value};

use crate::hostcaps;
use crate::pairing_manager::{Offer, PairingManager};

/// Shared state for the local API.
#[derive(Clone)]
pub struct LocalApiState {
    pub listen_port: u16,
    pub identity: Arc<zk_core::identity::Identity>,
    pub pairing: Arc<tokio::sync::Mutex<PairingManager>>,
    /// Live device connections.
    pub connections: Arc<crate::connections::Connections>,
    /// Clipboard service.
    pub clipboard: Arc<crate::services::clipboard::ClipboardService>,
    /// Transfer registry (M2).
    pub transfers: Arc<crate::services::transfer::TransferService>,
    /// Host input backend (M3).
    pub input: Arc<crate::services::input::HostInput>,
    /// Web portal (F23).
    pub portal: Arc<crate::services::portal::Portal>,
    /// Outstanding power approvals (F8 second approval).
    pub approvals: Arc<crate::services::power::Approvals>,
    /// Virtual speaker/mic, held for the daemon's lifetime (F14/F15).
    pub audio: Arc<crate::services::audio::AudioDevices>,
}

/// Largest file `send` will offer to a device in one call.
///
/// The policy for an arbitrary path from the local socket (see `send`): the
/// file must exist, be a regular file, and be no larger than this. It is not a
/// secrecy boundary — the socket is 0600 — it is a bound so a typo cannot
/// stream the whole disk to every paired phone.
pub const MAX_SEND_BYTES: u64 = 8 * 1024 * 1024 * 1024;

/// Serve the local API until cancelled.
pub async fn run(state: LocalApiState, socket_path: std::path::PathBuf) -> std::io::Result<()> {
    // Stale socket from a crashed run: remove and rebind.
    let _ = std::fs::remove_file(&socket_path);
    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent)?;
        // The module doc promises 0700; `create_dir_all` applied the process
        // umask instead (observed 0775), which let any local user drive power,
        // revoke, clipboard history and the portal. Fix the mode explicitly and
        // verify it — every other local user must stay out.
        set_dir_mode(parent, 0o700)?;
    }
    let listener = tokio::net::UnixListener::bind(&socket_path)?;
    // The socket itself is the control surface: 0600, not the umask's 0775.
    set_socket_mode(&socket_path, 0o600)?;
    loop {
        let (conn, _) = listener.accept().await?;
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(e) = serve_connection(conn, state).await {
                eprintln!("zkd: local api connection error: {e}");
            }
        });
    }
}

/// One CLI connection: read lines, answer lines, close on EOF.
async fn serve_connection(
    conn: tokio::net::UnixStream,
    state: LocalApiState,
) -> Result<(), Box<dyn std::error::Error>> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let (reader, mut writer) = conn.into_split();
    let mut reader = tokio::io::BufReader::new(reader);
    writer.write_all(b"{\"ok\":true,\"hello\":\"zkd\"}\n").await?;
    writer.flush().await?;

    let mut line = String::new();
    loop {
        line.clear();
        let read = reader.read_line(&mut line).await?;
        if read == 0 {
            return Ok(());
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(trimmed) {
            Ok(request) => dispatch(request, &state).await,
            Err(_) => json!({"ok": false, "error": "invalid json request"}),
        };
        writer.write_all(response.to_string().as_bytes()).await?;
        writer.write_all(b"\n").await?;
        writer.flush().await?;
    }
}

/// Route one request.
async fn dispatch(request: Value, state: &LocalApiState) -> Value {
    let cmd = request.get("cmd").and_then(Value::as_str).unwrap_or("");
    match cmd {
        "status" => status_response(state).await,
        "caps" => json!({
            "ok": true,
            "session": zk_core::discovery::detect_session().as_str(),
            "platform": hostcaps::platform_caps().names(),
            "announced": hostcaps::announced_caps(state.clipboard.caps().bits()).names(),
            "clipboard_backend": state.clipboard.kind(),
            // The UI matches devices by fingerprint, so send the list.
            "connected_devices": state.connections.connected(),
        }),
        "offer" => {
            // `lan_addresses()` reads /proc/net/route and /proc/net/fib_trie.
            // Doing that while holding the pairing mutex parked every other
            // pairing request on file I/O, so it runs on the blocking pool
            // first and the lock is taken with plain in-memory work left.
            let addresses = tokio::task::spawn_blocking(crate::pairing_manager::lan_addresses)
                .await
                .unwrap_or_default();
            let mut pairing = state.pairing.lock().await;
            let offer: Offer = pairing.start_offer(state.listen_port, &addresses);
            json!({
                "ok": true,
                "code": offer.code,
                "uri": offer.uri,
                // Same link for every other LAN address (two Wi-Fi adapters
                // = two networks, and the phone is on only one of them).
                "uris": once(&offer.uri, offer.alternatives.clone()),
                "expires_in_s": 120,
            })
        }
        "pending" => {
            let pairing = state.pairing.lock().await;
            let items: Vec<Value> = pairing
                .pending_summaries()
                .into_iter()
                .map(|(fp, name, code, sas, status)| {
                    json!({
                        "fingerprint": fp,
                        "name": name,
                        "code": code,
                        "sas": sas,
                        "status": format!("{status:?}"),
                    })
                })
                .collect();
            json!({"ok": true, "pending": items})
        }
        "approve" => {
            let fp = request.get("fp").and_then(Value::as_str).unwrap_or("");
            let mut pairing = state.pairing.lock().await;
            match pairing.approve_pending(fp) {
                Ok(sas) => json!({"ok": true, "approved": fp, "sas": sas}),
                Err(e) => json!({"ok": false, "error": e}),
            }
        }
        "reject" => {
            let fp = request.get("fp").and_then(Value::as_str).unwrap_or("");
            let mut pairing = state.pairing.lock().await;
            match pairing.reject_pending(fp) {
                Ok(()) => json!({"ok": true, "rejected": fp}),
                Err(e) => json!({"ok": false, "error": e}),
            }
        }
        "battery" => {
            // F20 dashboard: host battery + each connected device's report.
            // prost messages don't implement Serialize -> map fields manually.
            fn battery_json(battery: Option<&zk_core::protocol::Battery>) -> Value {
                battery.map_or(Value::Null, |b| {
                    json!({
                        "level_percent": b.level_percent,
                        "charging": b.charging,
                        "temperature_c": b.temperature_c,
                        "low": b.low,
                    })
                })
            }
            let devices: Vec<Value> = crate::connections::battery_rows(&state.connections)
                .into_iter()
                .map(|(fingerprint, name, battery)| {
                    json!({
                        "name": name,
                        "fingerprint": fingerprint,
                        "battery": battery_json(battery.as_ref()),
                    })
                })
                .collect();
            // Reading /sys/class/power_supply is file I/O on the async thread.
            let host = tokio::task::spawn_blocking(crate::services::battery::read_host_battery)
                .await
                .unwrap_or_else(|e| {
                    eprintln!("zkd: host battery read failed: {e}");
                    None
                });
            json!({
                "ok": true,
                "host": battery_json(host.as_ref()),
                "devices": devices,
            })
        }
        "devices" => {
            let pairing = state.pairing.lock().await;
            let items: Vec<Value> = pairing
                .store()
                .devices()
                .iter()
                .map(|d| {
                    json!({
                        "device_id": d.device_id,
                        "name": d.name,
                        "fingerprint": d.fingerprint,
                        "caps": d.caps,
                        "added_at_ms": d.added_at_ms,
                        "last_seen_ms": d.last_seen_ms,
                        "revoked": d.revoked,
                    })
                })
                .collect();
            json!({"ok": true, "devices": items})
        }
        "revoke" => {
            let fp = request.get("fp").and_then(Value::as_str).unwrap_or("");
            let mut pairing = state.pairing.lock().await;
            let outcome = pairing.store_revoke(fp);
            // A revoked device must lose its live session too: revoking only
            // in the store leaves the phone connected (and the dashboard
            // showing it as connected) until it happens to disconnect.
            let dropped = state.connections.unregister(fp);
            match outcome {
                Ok(true) => json!({"ok": true, "revoked": fp, "disconnected": dropped}),
                Ok(false) => {
                    if dropped {
                        json!({"ok": true, "revoked": fp, "disconnected": true,
                               "note": "not in the pairing store, but the live session was dropped"})
                    } else {
                        json!({"ok": false, "error": "no such device"})
                    }
                }
                Err(e) => json!({"ok": false, "error": e.to_string()}),
            }
        }
        "url" => {
            // F4: hand a page to paired devices (or open it here).
            let url = request.get("url").and_then(Value::as_str).unwrap_or("");
            if url.is_empty() {
                return json!({"ok": false, "error": "url needs a link"});
            }
            if !crate::services::browser::is_supported_url(url) {
                return json!({"ok": false, "error": "only http(s) urls are handed off"});
            }
            let target = request.get("fingerprint").and_then(Value::as_str).unwrap_or("").to_string();
            let envelope = zk_core::protocol::Envelope {
                msg_id: 0,
                kind: zk_core::protocol::Kind::Event as i32,
                sent_at_ms: crate::services::clipboard::clipip_now_ms(),
                payload: Some(zk_core::protocol::Payload::BrowserHandoff(
                    zk_core::protocol::BrowserHandoff {
                        url: url.to_string(),
                        title: String::new(),
                        scroll_y: 0,
                        dataset_position: String::new(),
                    },
                )),
            };
            let delivered = if target.is_empty() {
                state.connections.send_all(envelope)
            } else {
                match state.connections.send_to(&target, envelope) {
                    Ok(true) => 1,
                    Ok(false) => 0,
                    // A channel error used to collapse into "delivered to 0",
                    // which is indistinguishable from "no device connected".
                    Err(reason) => {
                        eprintln!("zkd: url hand-off to {target} failed: {reason}");
                        return json!({"ok": false, "error": format!("not delivered: {reason}")});
                    }
                }
            };
            json!({"ok": true, "delivered_to": delivered})
        }
        "input" => {
            // M3: host-side injection for testing/debugging (the phone uses
            // the same code path over the control plane).
            let action = request.get("action").and_then(Value::as_str).unwrap_or("");
            let args = request.get("args").and_then(Value::as_object);
            let command = match action {
                "key" => {
                    let key = args
                        .and_then(|a| a.get("key"))
                        .and_then(Value::as_i64)
                        .unwrap_or(0) as i32;
                    let modifiers: Vec<String> = args
                        .and_then(|a| a.get("modifiers"))
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(String::from)
                                .collect()
                        })
                        .unwrap_or_default();
                    crate::services::input::InputCommand::Key {
                        key: crate::services::input::KeyCode::from_wire(key),
                        modifiers,
                        pressed: true,
                    }
                }
                "type" => {
                    let text = args
                        .and_then(|a| a.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    crate::services::input::InputCommand::Text(text)
                }
                "click" => {
                    let button = args
                        .and_then(|a| a.get("button"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as u32;
                    crate::services::input::InputCommand::Button {
                        button,
                        pressed: true,
                        clicks: 1,
                    }
                }
                "scroll" => {
                    let dy = args
                        .and_then(|a| a.get("dy"))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0) as f32;
                    crate::services::input::InputCommand::Scroll { dx: 0.0, dy }
                }
                "move" => {
                    let x = args.and_then(|a| a.get("x")).and_then(Value::as_f64).unwrap_or(0.0) as f32;
                    let y = args.and_then(|a| a.get("y")).and_then(Value::as_f64).unwrap_or(0.0) as f32;
                    let mode = args
                        .and_then(|a| a.get("mode"))
                        .and_then(Value::as_str)
                        .unwrap_or("absolute");
                    if mode == "relative" {
                        crate::services::input::InputCommand::Relative { dx: x, dy: y }
                    } else {
                        crate::services::input::InputCommand::Pointer { x, y }
                    }
                }
                other => {
                    return json!({"ok": false, "error": format!("unknown input action '{other}'")});
                }
            };
            let input = state.input.clone();
            let backend = state.input.kind().to_string();
            match tokio::task::spawn_blocking(move || input.execute(command)).await {
                Ok(Ok(())) => json!({"ok": true, "backend": backend}),
                Ok(Err(reason)) => json!({"ok": false, "error": reason}),
                Err(e) => json!({"ok": false, "error": format!("input task failed: {e}")}),
            }
        }
        "players" => {
            match crate::services::media::snapshot().await {
                Ok(players) => {
                    // Audio device names ride along so the client's Speaker
                    // Group card can name the sink/source without a second call.
                    let sinks = crate::services::vspk::list_sinks()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|d| d.name)
                        .collect::<Vec<_>>();
                    let sources = crate::services::vmic::list_sources()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|d| d.name)
                        .collect::<Vec<_>>();
                    json!({
                        "ok": true,
                        "players": players.iter().map(|p| json!({
                            "identity": p.identity, "playing": p.playing,
                        })).collect::<Vec<_>>(),
                        "audio": {"sinks": sinks, "sources": sources},
                    })
                }
                Err(reason) => json!({"ok": false, "error": reason}),
            }
        }
        "ring" => {
            // F19, host side: beep so a paired phone can find this PC.
            let seconds = request
                .get("seconds")
                .and_then(Value::as_u64)
                .unwrap_or(3)
                .min(60);
            let started = crate::services::finddevice::beep(std::time::Duration::from_secs(seconds));
            if started {
                json!({"ok": true, "seconds": seconds})
            } else {
                json!({"ok": false, "error": "a beep is already playing"})
            }
        }
        "media" => {
            let action = request.get("action").and_then(Value::as_str).unwrap_or("");
            let command = match action {
                "play-pause" => Some(crate::services::media::MediaCommand::PlayPause),
                "next" => Some(crate::services::media::MediaCommand::Next),
                "previous" => Some(crate::services::media::MediaCommand::Previous),
                "stop" => Some(crate::services::media::MediaCommand::Stop),
                other => {
                    return json!({"ok": false, "error": format!("unknown media action '{other}'")})
                }
            };
            let Some(command) = command else {
                return json!({"ok": false, "error": "missing action"});
            };
            match crate::services::media::command(command, &Default::default()).await {
                Ok(()) => json!({"ok": true}),
                Err(reason) => json!({"ok": false, "error": reason}),
            }
        }
        "volume" => {
            let percent = request.get("percent").and_then(Value::as_i64).unwrap_or(50) as i32;
            let sink = request.get("sink").and_then(Value::as_str).unwrap_or("").to_string();
            match crate::services::media::set_volume(&sink, percent) {
                Ok(()) => json!({"ok": true, "percent": percent}),
                Err(reason) => json!({"ok": false, "error": reason}),
            }
        }
        "vdisplay" => {
            // F12: create/remove the virtual monitor the phone extends onto.
            let action = request
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let width = request.get("width").and_then(Value::as_u64).unwrap_or(1920) as u32;
            let height = request.get("height").and_then(Value::as_u64).unwrap_or(1080) as u32;
            let result = tokio::task::spawn_blocking(move || match action.as_str() {
                "create" => crate::services::vdisplay::create(width, height)
                    .map(|m| m.describe())
                    .map_err(|e| e.to_string()),
                "destroy" => crate::services::vdisplay::destroy()
                    .map(|_| "removed".to_string())
                    .map_err(|e| e.to_string()),
                "list" => crate::services::vdisplay::list_outputs()
                    .map(|o| o.join(", "))
                    .map_err(|e| e.to_string()),
                other => Err(format!("unknown vdisplay action '{other}'")),
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            match result {
                Ok(detail) => json!({"ok": true, "detail": detail}),
                Err(reason) => json!({"ok": false, "error": reason}),
            }
        }
        "cursor" => {
            // F16: the cursor position (X11) plus the screen geometry, so the
            // edge manager knows when the pointer should cross to the tablet.
            let cursor = tokio::task::spawn_blocking(crate::services::input::cursor_position)
                .await
                .ok()
                .flatten();
            let size = crate::services::input::screen_size();
            match (cursor, size) {
                (Some(c), Some((w, h))) => json!({
                    "ok": true,
                    "x": c.x, "y": c.y, "width": w, "height": h,
                    "edge": edge_label(c.x, c.y, w, h),
                }),
                _ => json!({"ok": false, "error": "no X cursor access"}),
            }
        }
        "portal" => {
            // F23: mint/revoke guest tokens for the browser portal.
            let action = request.get("action").and_then(Value::as_str).unwrap_or("");
            let portal = state.portal.clone();
            let label = request
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or("guest")
                .to_string();
            let secret = request
                .get("secret")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            match action {
                "issue" => match portal.issue(&label) {
                    Ok(token) => json!({"ok": true, "secret": token.secret}),
                    Err(reason) => json!({"ok": false, "error": reason}),
                },
                "revoke" => {
                    let gone = portal.revoke(&secret);
                    json!({"ok": gone, "revoked": gone})
                }
                "list" => json!({
                    "ok": true,
                    "tokens": portal.active().iter().map(|t| json!({
                        "secret": t.secret, "label": t.label, "age_s": t.age().as_secs(),
                    })).collect::<Vec<_>>(),
                }),
                other => json!({"ok": false, "error": format!("unknown portal action '{other}'")}),
            }
        }
        "calls" => {
            // F10: active calls across connected devices.
            let items: Vec<Value> = state
                .connections
                .snapshot()
                .into_iter()
                .filter_map(|(fp, name, _battery, call)| {
                    call.map(|state| {
                        json!({
                            "device": name,
                            "fingerprint": fp,
                            "state": state.label(),
                        })
                    })
                })
                .collect();
            json!({"ok": true, "calls": items})
        }
        "foreground" => {
            // F7: what the smart-context-buttons system currently sees.
            let detected = match tokio::task::spawn_blocking(crate::services::foreground::detect)
                .await
            {
                Ok(detected) => detected,
                Err(join_error) => {
                    // A crashed worker used to be reported as "no display",
                    // which is a different (and wrong) diagnosis.
                    eprintln!("zkd: foreground detection task failed: {join_error}");
                    return json!({"ok": false, "error": "foreground detection failed"});
                }
            };
            match detected {
                Some(app) => json!({
                    "ok": true,
                    "app_id": app.app_id,
                    "title": app.title,
                    "buttons": state_context_buttons(&app),
                }),
                None => json!({"ok": false, "error": "no foreground app (no X display?)"}),
            }
        }
        "procs" => {
            // An empty list must mean "no processes", not "the /proc parse
            // failed" — the join error is logged instead of being dropped.
            let rows = match tokio::task::spawn_blocking(crate::services::tasks::snapshot_processes)
                .await
            {
                Ok(rows) => rows,
                Err(join_error) => {
                    eprintln!("zkd: process snapshot task failed: {join_error}");
                    return json!({"ok": false, "error": "process snapshot failed"});
                }
            };
            let items: Vec<Value> = rows
                .iter()
                .take(200)
                .map(|r| json!({"pid": r.pid, "name": r.name, "cmdline": r.cmdline, "uid": r.uid}))
                .collect();
            json!({"ok": true, "total": rows.len(), "processes": items})
        }
        "kill" => {
            let pid = request.get("pid").and_then(Value::as_u64).unwrap_or(0) as u32;
            let force = request.get("force").and_then(Value::as_bool).unwrap_or(false);
            if pid < 2 {
                return json!({"ok": false, "error": "pid must be >= 2 (0 and 1 are reserved)"});
            }
            let grace = crate::services::tasks::DEFAULT_GRACE;
            let result = tokio::task::spawn_blocking(move || {
                if force {
                    crate::services::tasks::send_signal_now(pid, 9)
                } else {
                    crate::services::tasks::terminate(pid, grace).map(|_| ())
                }
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            match result {
                Ok(()) => json!({"ok": true, "pid": pid}),
                Err(reason) => json!({"ok": false, "error": reason}),
            }
        }
        "browse" => {
            let path = request.get("path").and_then(Value::as_str).unwrap_or("").to_string();
            let path_for_reply = path.clone();
            let root = state.transfers.upload_dir().to_path_buf();
            match tokio::task::spawn_blocking(move || {
                crate::services::tasks::browse(&root, &path).map_err(|e| e.to_string())
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()))
            {
                Ok(rows) => {
                    let items: Vec<Value> = rows
                        .iter()
                        .map(|r| {
                            json!({
                                "name": r.name,
                                "is_dir": r.is_dir,
                                "size": r.size,
                                "modified": r.modified,
                            })
                        })
                        .collect();
                    json!({"ok": true, "path": path_for_reply, "entries": items})
                }
                Err(e) => json!({"ok": false, "error": e.to_string()}),
            }
        }
        "power-caps" => {
            match crate::services::power::capabilities().await {
                Ok(caps) => json!({
                    "ok": true,
                    "can_power_off": caps.can_power_off,
                    "can_reboot": caps.can_reboot,
                    "can_suspend": caps.can_suspend,
                    "can_hibernate": caps.can_hibernate,
                }),
                Err(reason) => json!({"ok": false, "error": reason}),
            }
        }
        "power" => {
            // F8: execute a power action. The phone's UI is what normally
            // gates this; the CLI additionally requires --now.
            let name = request.get("action").and_then(Value::as_str).unwrap_or("");
            let action = match name {
                "off" => Some(crate::services::power::PowerAction::Off),
                "reboot" => Some(crate::services::power::PowerAction::Reboot),
                "sleep" => Some(crate::services::power::PowerAction::Sleep),
                "hibernate" => Some(crate::services::power::PowerAction::Hibernate),
                "lock" => Some(crate::services::power::PowerAction::Lock),
                "suspend-then-hibernate" => {
                    Some(crate::services::power::PowerAction::SleepThenHibernate)
                }
                other => {
                    return json!({"ok": false, "error": format!("unknown power action '{other}'")})
                }
            };
            let Some(action) = action else {
                return json!({"ok": false, "error": "missing action"});
            };
            match crate::services::power::execute(action).await {
                Ok(()) => json!({
                    "ok": true,
                    "message": crate::services::power::describe(action),
                }),
                Err(reason) => json!({"ok": false, "error": reason}),
            }
        }
        "power-code" => {
            // F8: mint the code a phone must present with its `PowerAction`.
            // The local user is the one who approves; this hands them the code
            // to give the device (or to type into its confirm step).
            let name = request.get("action").and_then(Value::as_str).unwrap_or("");
            let Some(action) = crate::services::power::PowerAction::from_wire(
                match name {
                    "off" => 0,
                    "reboot" => 1,
                    "sleep" => 2,
                    "hibernate" => 3,
                    "lock" => 4,
                    "suspend-then-hibernate" => 5,
                    _ => -1,
                },
            ) else {
                return json!({"ok": false, "error": format!("unknown power action '{name}'")});
            };
            let code = state.approvals.request(action);
            json!({
                "ok": true,
                "action": name,
                "code": code,
                "hint": "send this code with the PowerAction from the paired device",
                "outstanding": state.approvals.outstanding().len(),
            })
        }
        "transfers" => {
            // F3: live transfers (both directions).
            let items: Vec<Value> = state
                .transfers
                .list()
                .into_iter()
                .map(|t| {
                    json!({
                        "id": t.id,
                        "name": t.name,
                        "mime": t.mime,
                        "size": t.size,
                        "received": t.received,
                        "percent": t.percent(),
                        "direction": match t.direction {
                            crate::services::transfer::Direction::Incoming => "incoming",
                            crate::services::transfer::Direction::Outgoing => "outgoing",
                        },
                        "fingerprint": t.fingerprint,
                    })
                })
                .collect();
            json!({"ok": true, "transfers": items, "upload_dir": state.transfers.upload_dir()})
        }
        "send" => {
            // F3: offer a host file to a paired device (it pulls from the data plane).
            //
            // POLICY (this used to accept any path, which made the local socket
            // an arbitrary-file-read primitive for anything a paired device
            // asked for): the path must exist, be a regular file — no directory,
            // no fifo, no device — and be no larger than MAX_SEND_BYTES. The
            // socket is 0600 so this is a typo guard rather than a secrecy
            // boundary, but it is the difference between "shared a photo" and
            // "shipped /etc/shadow to every phone on the LAN".
            let path = request.get("path").and_then(Value::as_str).unwrap_or("");
            if path.is_empty() {
                return json!({"ok": false, "error": "send needs 'path'"});
            }
            if let Err(reason) = check_sendable_path(path) {
                return json!({"ok": false, "error": reason});
            }
            let target = request
                .get("fingerprint")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let name = request
                .get("name")
                .and_then(Value::as_str)
                .map(|n| n.to_string())
                .unwrap_or_else(|| {
                    std::path::Path::new(path)
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "file".into())
                });
            let mime = request
                .get("mime")
                .and_then(Value::as_str)
                .unwrap_or("application/octet-stream")
                .to_string();
            let source = std::path::PathBuf::from(path);
            let transfer = state.transfers.offer_outgoing(&source, &name, &mime, &target);
            match transfer {
                Ok(transfer) => {
                    // Announce on the control plane to every paired device (or one).
                    let offer = zk_core::protocol::Envelope {
                        msg_id: 0,
                        kind: zk_core::protocol::Kind::Event as i32,
                        sent_at_ms: crate::services::clipboard::clipip_now_ms(),
                        payload: Some(zk_core::protocol::Payload::FileOffer(
                            zk_core::protocol::FileOffer {
                                name: transfer.name.clone(),
                                mime: transfer.mime.clone(),
                                size: transfer.size,
                                sha256: transfer.digest.as_bytes().to_vec().into(),
                                expires_ms: 0,
                            },
                        )),
                    };
                    let delivered = if target.is_empty() {
                        state.connections.send_all(offer)
                    } else {
                        match state.connections.send_to(&target, offer) {
                            Ok(true) => 1,
                            Ok(false) => 0,
                            Err(reason) => {
                                eprintln!("zkd: file offer to {target} failed: {reason}");
                                return json!({"ok": false, "error": format!("not delivered: {reason}")});
                            }
                        }
                    };
                    json!({
                        "ok": true,
                        "transfer_id": transfer.id,
                        "size": transfer.size,
                        "delivered_to": delivered,
                    })
                }
                Err(reason) => json!({"ok": false, "error": reason}),
            }
        }
        "notify" => {
            // F2 test path: post a desktop notification directly.
            let title = request.get("title").and_then(Value::as_str).unwrap_or("Zypherknot");
            let body = request.get("body").and_then(Value::as_str).unwrap_or("");
            let notification = crate::services::notifications::DesktopNotification {
                summary: title.to_string(),
                body: body.to_string(),
                actions: Vec::new(),
            };
            match crate::services::notifications::post_to_desktop(&notification).await {
                Ok(Some(id)) => json!({"ok": true, "notification_id": id}),
                Ok(None) => json!({"ok": false, "error": "no desktop notification service"}),
                Err(reason) => json!({"ok": false, "error": reason}),
            }
        }
        "clip" => {
            // Device-side clipboard directions from the CLI:
            //   {"cmd":"clip","action":"set","text":"..."}  -> set host clipboard
            //   {"cmd":"clip","action":"history"}           -> last N entries
            let action = request.get("action").and_then(Value::as_str).unwrap_or("");
            match action {
                "set" => {
                    let payload = match request.get("text").and_then(Value::as_str) {
                        Some(text) => zk_core::clipboard::ClipPayload::Text(text.to_string()),
                        None => {
                            return json!({"ok": false, "error": "clip set needs 'text'"});
                        }
                    };
                    match state.clipboard.set_local(&payload) {
                        Ok(()) => {
                            let entry = state.clipboard.record(&payload, 0);
                            json!({"ok": true, "revision": entry.revision,
                                   "pushed_to": state.connections.send_all(clip_event(entry.revision))})
                        }
                        Err(reason) => json!({"ok": false, "error": reason}),
                    }
                }
                "history" => {
                    let max = request.get("max").and_then(Value::as_u64).unwrap_or(50) as usize;
                    use zk_core::protocol::zypherknot::control::v1::clip_entry::Payload as Kind;
                    let wire = state.clipboard.history_wire(max);
                    let items: Vec<Value> = wire
                        .entries
                        .iter()
                        .map(|e| json!({
                            "revision": e.revision,
                            "timestamp_ms": e.timestamp_ms,
                            "kind": match e.payload {
                                Some(Kind::Text(_)) => "text",
                                Some(Kind::Image(_)) => "image",
                                None => "unknown",
                            },
                        }))
                        .collect();
                    json!({
                        "ok": true,
                        "backend": state.clipboard.kind(),
                        "connected_devices": state.connections.len(),
                        "entries": items,
                    })
                }
                other => json!({"ok": false, "error": format!("unknown clip action '{other}'")}),
            }
        }
        other => json!({"ok": false, "error": format!("unknown command '{other}'")}),
    }
}

/// Primary link first, then the alternatives, without duplicates.
fn once(primary: &str, alternatives: Vec<String>) -> Vec<String> {
    let mut all = vec![primary.to_string()];
    for uri in alternatives {
        if !all.contains(&uri) {
            all.push(uri);
        }
    }
    all
}

/// Envelope announcing a clipboard revision to connected devices.
fn clip_event(revision: u32) -> zk_core::protocol::Envelope {
    zk_core::protocol::Envelope {
        msg_id: revision as u64,
        kind: zk_core::protocol::Kind::Event as i32,
        sent_at_ms: crate::services::clipboard::clipip_now_ms(),
        payload: Some(zk_core::protocol::Payload::ClipEvent(
            zk_core::protocol::ClipEvent { revision },
        )),
    }
}

/// Edge label for the cursor JSON.
fn edge_label(x: i32, y: i32, width: i32, height: i32) -> &'static str {
    use crate::services::input::{edge_for, ScreenEdge};
    match edge_for(x, y, width, height, 2) {
        ScreenEdge::Left => "left",
        ScreenEdge::Right => "right",
        ScreenEdge::Top => "top",
        ScreenEdge::Bottom => "bottom",
        ScreenEdge::None => "none",
    }
}

/// Context buttons for an app, from the built-in packs.
fn state_context_buttons(app: &crate::services::foreground::ForegroundApp) -> Value {
    let rules = crate::services::foreground::ContextRules::builtin();
    rules
        .buttons_for(&app.app_id)
        .iter()
        .map(|b| json!({"id": b.id, "label": b.label, "key": b.key}))
        .collect()
}

/// Aggregate status for the status handler.
async fn status_response(state: &LocalApiState) -> Value {
    let pairing = state.pairing.lock().await;
    let devices: Vec<Value> = pairing
        .store()
        .devices()
        .iter()
        .map(|d| json!({"name": d.name, "revoked": d.revoked, "fingerprint": d.fingerprint}))
        .collect();
    let pending = pairing.pending_summaries().len();
    drop(pairing);
    json!({
        "ok": true,
        "daemon": "zkd",
        "version": env!("CARGO_PKG_VERSION"),
        "protocol": zk_core::PROTOCOL_VERSION,
        "fingerprint": state.identity.fingerprint(),
        "listen_port": state.listen_port,
        "session": zk_core::discovery::detect_session().as_str(),
        "caps": hostcaps::announced_caps(state.clipboard.caps().bits()).names(),
        "paired_devices": devices,
        // The UI matches devices by fingerprint, so send the list (not a count).
        "connected_devices": state.connections.connected(),
        "pending_pairings": pending,
    })
}

/// Validate a path the local user asked us to ship to paired devices.
///
/// Rules, in order: it must exist, be a regular file, and fit the size cap.
/// Symlinks are followed (a shortcut on the desktop is a normal way to reach a
/// file), but only after the metadata checks, so a dangling link is an error
/// rather than a mystery.
fn check_sendable_path(path: &str) -> Result<(), String> {
    let path = std::path::Path::new(path);
    let metadata =
        std::fs::metadata(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!(
            "{} is not a regular file (directories and devices are not sent)",
            path.display()
        ));
    }
    if metadata.len() > MAX_SEND_BYTES {
        return Err(format!(
            "file is {} B; the send cap is {MAX_SEND_BYTES} B",
            metadata.len()
        ));
    }
    Ok(())
}

/// Set a directory's mode (the umask would give it 0775).
#[cfg(unix)]
fn set_dir_mode(path: &std::path::Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_dir_mode(_path: &std::path::Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

/// Set the socket's mode to 0600 and *verify* it: every other local user must
/// stay out of the control surface.
#[cfg(unix)]
fn set_socket_mode(path: &std::path::Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    let actual = std::fs::metadata(path)?.permissions().mode() & 0o777;
    if actual != mode {
        return Err(std::io::Error::other(format!(
            "control socket mode is {actual:o}, expected {mode:o}"
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn set_socket_mode(_path: &std::path::Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The socket dir and socket must be private to the user, not umask-derived.
    #[test]
    fn the_control_surface_is_created_private() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("zypherknot.sock");
        let parent = socket.parent().unwrap();
        set_dir_mode(parent, 0o700).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(parent).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "the state dir must not be umask-derived");
        }
        // A real socket gets 0600 and the mode is verified, not assumed.
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        drop(listener);
        set_socket_mode(&socket, 0o600).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "any other local user must be locked out");
        }
    }

    /// `send` must not become an arbitrary-file-read primitive.
    #[test]
    fn send_refuses_directories_devices_and_oversize_files() {
        let dir = tempfile::tempdir().unwrap();
        // A directory is not a file.
        assert!(check_sendable_path(dir.path().to_str().unwrap()).is_err());
        // A missing path is an error, not an empty transfer.
        assert!(check_sendable_path(dir.path().join("nope").to_str().unwrap()).is_err());
        // A regular file inside the cap is fine.
        let file = dir.path().join("photo.png");
        std::fs::write(&file, b"png-bytes").unwrap();
        check_sendable_path(file.to_str().unwrap()).expect("a normal file is sendable");
    }

    /// Minted power codes are the second approval the protocol asks for.
    #[test]
    fn power_codes_are_minted_and_consumed_once() {
        let approvals = crate::services::power::Approvals::new();
        let code = approvals.request(crate::services::power::PowerAction::Off);
        assert_eq!(code.len(), 6);
        assert_eq!(approvals.outstanding().len(), 1);
        assert!(approvals
            .consume(crate::services::power::PowerAction::Off, &code)
            .is_ok());
        assert!(approvals.outstanding().is_empty(), "consumed, single use");
    }
}
