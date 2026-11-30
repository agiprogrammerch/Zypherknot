//! Local API: the `zypherknot` CLI talks to `zkd` over a Unix domain socket
//! (`<state>/zypherknot.sock`), one JSON object per line.
//!
//! The socket is never exposed over TCP and carries no secrets: it is a
//! local control surface guarded by filesystem permissions (0700 dir).
//!
//! Requests:  {"cmd":"status"|"offer"|"devices"|"pending"|"approve"|"reject"|"revoke"|"caps"}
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
}

/// Serve the local API until cancelled.
pub async fn run(state: LocalApiState, socket_path: std::path::PathBuf) -> std::io::Result<()> {
    // Stale socket from a crashed run: remove and rebind.
    let _ = std::fs::remove_file(&socket_path);
    if let Some(parent) = socket_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let listener = tokio::net::UnixListener::bind(&socket_path)?;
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
            "connected_devices": state.connections.len(),
        }),
        "offer" => {
            let mut pairing = state.pairing.lock().await;
            let offer: Offer = pairing.start_offer(state.listen_port);
            json!({
                "ok": true,
                "code": offer.code,
                "uri": offer.uri,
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
            let host = crate::services::battery::read_host_battery();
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
            match pairing.store_revoke(fp) {
                Ok(true) => json!({"ok": true, "revoked": fp}),
                Ok(false) => json!({"ok": false, "error": "no such device"}),
                Err(e) => json!({"ok": false, "error": e.to_string()}),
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

/// Aggregate status for the CLI banner.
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
        "pending_pairings": pending,
    })
}