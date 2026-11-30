//! TLS listener + pairing endpoint.
//!
//! One accept loop; each connection runs a small bounded dialog:
//!
//! 1. client sends `PairRequest` (name, platform, caps, code, fingerprint);
//! 2. protocol mismatch → `PairResult{paired: false, reason}`;
//! 3. fingerprint already paired (or its code matches our open QR offer) →
//!    `PairResult{paired: true, sas}`, and `Ping` gets a `Pong`;
//! 4. otherwise a pending session opens and the client gets `PairChallenge`
//!    (host fingerprint + name). The human approves/rejects from the CLI;
//!    the client re-sends `PairRequest` and gets the same answer as (3).
//!
//! No client auth at the TLS layer (by design — see `zk_core::transport`);
//! identity is established by pinning on the client side plus this exchange.

use std::sync::Arc;

use zk_core::identity::sas_token;
use zk_core::protocol::{
    Envelope, ErrorInfo, Kind, PairChallenge, PairRequest, PairResult, Payload, Pong,
};
use zk_core::transport::{server_config, ControlStream};

use crate::hostcaps::announced_caps;
use crate::pairing_manager::{PairOutcome, PairingManager};

/// Shared daemon state for the listener.
#[derive(Clone)]
pub struct ListenerState {
    /// TCP port of the control plane.
    pub listen_port: u16,
    /// Host identity (TLS config + fingerprints).
    pub identity: Arc<zk_core::identity::Identity>,
    /// Pairing state (offer + pending sessions + durable store).
    pub pairing: Arc<tokio::sync::Mutex<PairingManager>>,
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
                    let mut stream = ControlStream::new(tls);
                    if let Err(e) = handle_peer(&mut stream, &state).await {
                        eprintln!("zkd: session with {peer} ended: {e}");
                    }
                    let _ = stream.close().await;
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

type PeerStream = ControlStream<tokio_rustls::server::TlsStream<tokio::net::TcpStream>>;

/// One peer's dialog. Loops until the peer closes.
async fn handle_peer(
    stream: &mut PeerStream,
    state: &ListenerState,
) -> Result<(), Box<dyn std::error::Error>> {
    loop {
        let env = match stream.recv_envelope().await? {
            Some(env) => env,
            None => return Ok(()), // clean close
        };
        let Some(payload) = env.payload else {
            reply_error(stream, env.msg_id, 1, "empty envelope").await?;
            continue;
        };
        match payload {
            Payload::PairRequest(request) => {
                handle_pair_request(stream, env.msg_id, request, state).await?;
            }
            Payload::Ping(ping) => {
                // Liveness probe: answer before and after pairing.
                send(
                    stream,
                    env.msg_id,
                    Payload::Pong(Pong {
                        nonce: ping.nonce,
                    }),
                )
                .await?;
            }
            other => {
                let _ = other;
                reply_error(stream, env.msg_id, 2, "unsupported message").await?;
            }
        }
    }
}

/// Handle (or re-handle) a pair request.
async fn handle_pair_request(
    stream: &mut PeerStream,
    msg_id: u64,
    request: PairRequest,
    state: &ListenerState,
) -> Result<(), Box<dyn std::error::Error>> {
    let client_fp = request.client_fingerprint.trim().to_string();
    if client_fp.is_empty() {
        send(
            stream,
            msg_id,
            Payload::PairResult(PairResult {
                paired: false,
                device_id: 0,
                peer_caps: 0,
                peer_name: String::new(),
                reason: "pair request missing client fingerprint".into(),
                sas: String::new(),
            }),
        )
        .await?;
        return Ok(());
    }

    if request.protocol_version as u16 != zk_core::PROTOCOL_VERSION {
        send(
            stream,
            msg_id,
            Payload::PairResult(PairResult {
                paired: false,
                device_id: 0,
                peer_caps: 0,
                peer_name: String::new(),
                reason: format!(
                    "protocol mismatch: host speaks {}, client {}",
                    zk_core::PROTOCOL_VERSION, request.protocol_version
                ),
                sas: String::new(),
            }),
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
            let sas = sas_token(&state.identity.fingerprint(), &client_fp);
            if matches!(outcome, PairOutcome::ApprovedViaCode) {
                let _ = state.pairing.lock().await.store_touch(&client_fp);
            }
            send(
                stream,
                msg_id,
                Payload::PairResult(PairResult {
                    paired: true,
                    device_id: request.device_id,
                    peer_caps: announced_caps().bits(),
                    peer_name: request.device_name.clone(),
                    reason: String::new(),
                    sas,
                }),
            )
            .await?;
        }
        PairOutcome::NeedsApproval => {
            let host_fingerprint = state.pairing.lock().await.fingerprint().to_string();
            let host_name = state.pairing.lock().await.host_name().to_string();
            send(
                stream,
                msg_id,
                Payload::PairChallenge(PairChallenge {
                    host_fingerprint,
                    host_name,
                    host_caps: announced_caps().bits(),
                }),
            )
            .await?;
        }
    }
    Ok(())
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

/// Send one envelope.
async fn send(
    stream: &mut PeerStream,
    in_response_to: u64,
    payload: Payload,
) -> Result<(), Box<dyn std::error::Error>> {
    let env = Envelope {
        msg_id: in_response_to,
        kind: Kind::Response as i32,
        sent_at_ms: zk_core::protocol::now_ms(),
        payload: Some(payload),
    };
    stream.send_envelope(&env).await?;
    Ok(())
}

/// Send an error envelope (codes are stable strings for clients to switch on).
async fn reply_error(
    stream: &mut PeerStream,
    in_response_to: u64,
    code: u32,
    message: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    send(
        stream,
        in_response_to,
        Payload::Error(ErrorInfo {
            code,
            message: message.to_string(),
        }),
    )
    .await
}