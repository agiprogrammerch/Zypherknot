//! End-to-end M0.7 smoke test: boot a real `zkd` against a temp state dir,
//! talk to its local UDS API, pull a pairing offer, and complete a full TLS
//! pairing exchange as a client would.
//!
//! One test function on purpose: `XDG_STATE_HOME` is process-global, so the
//! cases must not race. (Cargo runs integration tests in-process; a future
//! refactor moves state-dir selection into an explicit parameter.)

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use zk_core::identity::Identity;
use zk_core::protocol::{PairRequest, Payload, PairResult};
use zk_core::transport::{client_config, server_name, ControlStream};

/// Boot the daemon on a free port with a temp state dir; return handles.
async fn boot() -> (u16, tempfile::TempDir, tokio::task::JoinHandle<()>) {
    let dir = tempfile::tempdir().unwrap();
    // Point state at the temp dir (safe in edition 2021; single test fn below).
    std::env::set_var("XDG_STATE_HOME", dir.path());

    // Reserve-then-release to find a free port (tiny race window is fine).
    let port = {
        let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        port
    };

    let config = zkd::config::Config::resolve(Some(port));
    let supervisor = zkd::supervisor::Supervisor::bootstrap(config).unwrap();
    let handle = tokio::spawn(async move {
        let _ = supervisor.run().await;
    });

    // Wait for the UDS socket to appear (daemon startup bound).
    let socket = dir.path().join("zypherknot/zypherknot.sock");
    for _ in 0..50 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(socket.exists(), "daemon did not create its socket");
    (port, dir, handle)
}

/// One JSON round-trip over the local API.
async fn api(socket: &std::path::Path, request: Value) -> Value {
    let conn = tokio::net::UnixStream::connect(socket).await.unwrap();
    let (reader, mut writer) = conn.into_split();
    let mut reader = tokio::io::BufReader::new(reader);
    let mut hello = String::new();
    reader.read_line(&mut hello).await.unwrap();
    let hello: Value = serde_json::from_str(hello.trim()).unwrap();
    assert_eq!(hello["ok"], Value::Bool(true));

    writer
        .write_all(request.to_string().as_bytes())
        .await
        .unwrap();
    writer.write_all(b"\n").await.unwrap();
    writer.flush().await.unwrap();

    let mut line = String::new();
    let read = tokio::time::timeout(Duration::from_secs(3), reader.read_line(&mut line))
        .await
        .expect("api timeout")
        .unwrap();
    assert!(read > 0, "api closed without answering");
    serde_json::from_str(line.trim()).unwrap()
}

#[tokio::test]
async fn daemon_boot_pair_and_status() {
    let (port, _dir, handle) = boot().await;
    let socket = std::path::Path::new(&std::env::var("XDG_STATE_HOME").unwrap())
        .join("zypherknot")
        .join("zypherknot.sock");

    // --- local API: status -------------------------------------------------
    let status = api(&socket, serde_json::json!({"cmd": "status"})).await;
    assert_eq!(status["ok"], Value::Bool(true));
    assert_eq!(status["protocol"], Value::Number(1.into()));
    let fingerprint = status["fingerprint"].as_str().unwrap();
    assert_eq!(fingerprint.len(), 64, "host fingerprint must be hex sha256");

    // --- local API: pairing offer ------------------------------------------
    let offer = api(&socket, serde_json::json!({"cmd": "offer"})).await;
    assert_eq!(offer["ok"], Value::Bool(true));
    let code = offer["code"].as_str().unwrap();
    assert_eq!(code.len(), 6);
    assert!(code.chars().all(|c| c.is_ascii_digit()));
    let uri = offer["uri"].as_str().unwrap();
    assert!(uri.starts_with("zypherknot://pair?"));

    // --- TLS pairing exchange (the QR path: code match => auto-approve) ----
    let client_identity = Identity::generate().unwrap();
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(
        client_config(fingerprint).expect("client config with pin"),
    ));
    let tls = connector
        .connect(server_name().unwrap(), tcp)
        .await
        .expect("pinned tls handshake");
    let mut stream = ControlStream::new(tls);

    let request = PairRequest {
        device_name: "test-phone".into(),
        platform: None,
        protocol_version: 1,
        caps: 0,
        pairing_code: code.to_string(),
        device_id: 77,
        client_fingerprint: client_identity.fingerprint().to_string(),
    };
    stream
        .send_envelope(&zk_core::protocol::request(
            1,
            Payload::PairRequest(request),
        ))
        .await
        .unwrap();

    let response = stream
        .recv_envelope()
        .await
        .unwrap()
        .expect("pair result envelope");
    assert_eq!(response.msg_id, 1);
    let result: PairResult = match response.payload {
        Some(Payload::PairResult(r)) => r,
        other => panic!("expected PairResult, got {other:?}"),
    };
    assert!(result.paired, "code-matched offer must pair: {:?}", result);
    assert_eq!(result.peer_name, "test-phone");
    assert!(!result.sas.is_empty(), "paired result carries the SAS");
    assert_eq!(
        result.sas,
        zk_core::identity::sas_token(fingerprint, client_identity.fingerprint()),
        "SAS must be derived from both fingerprints"
    );

    // --- device is now durable + advertised ---------------------------------
    let status_after = api(&socket, serde_json::json!({"cmd": "status"})).await;
    let devices = status_after["paired_devices"].as_array().unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0]["name"], "test-phone");
    assert_eq!(devices[0]["revoked"], Value::Bool(false));

    // --- revoke through the API ---------------------------------------------
    let revoked = api(
        &socket,
        serde_json::json!({"cmd": "revoke", "fp": client_identity.fingerprint()}),
    )
    .await;
    assert_eq!(revoked["ok"], Value::Bool(true));
    let after_revoke = api(&socket, serde_json::json!({"cmd": "devices"})).await;
    let rev = after_revoke["devices"][0]["revoked"].as_bool().unwrap();
    assert!(rev, "revocation must persist");

    // --- a second (unmatched) connect lands in pending, then manual approve -
    let tcp2 = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let tls2 = connector
        .connect(server_name().unwrap(), tcp2)
        .await
        .expect("handshake");
    let mut stream2 = ControlStream::new(tls2);
    let other = Identity::generate().unwrap();
    stream2
        .send_envelope(&zk_core::protocol::request(
            2,
            Payload::PairRequest(PairRequest {
                device_name: "manual-phone".into(),
                platform: None,
                protocol_version: 1,
                caps: 0,
                pairing_code: "000000".into(), // no offer match
                device_id: 5,
                client_fingerprint: other.fingerprint().to_string(),
            }),
        ))
        .await
        .unwrap();
    let challenge = stream2.recv_envelope().await.unwrap().unwrap();
    assert!(
        matches!(challenge.payload, Some(Payload::PairChallenge(_))),
        "unmatched request must get a PairChallenge, got {:?}",
        challenge.payload
    );

    let pending = api(&socket, serde_json::json!({"cmd": "pending"})).await;
    let items = pending["pending"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["name"], "manual-phone");

    let approved = api(
        &socket,
        serde_json::json!({"cmd": "approve", "fp": other.fingerprint()}),
    )
    .await;
    assert_eq!(approved["ok"], Value::Bool(true));
    assert!(!approved["sas"].as_str().unwrap().is_empty());

    // --- protocol mismatch is refused ---------------------------------------
    let tcp3 = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let tls3 = connector
        .connect(server_name().unwrap(), tcp3)
        .await
        .unwrap();
    let mut stream3 = ControlStream::new(tls3);
    stream3
        .send_envelope(&zk_core::protocol::request(
            3,
            Payload::PairRequest(PairRequest {
                device_name: "future".into(),
                platform: None,
                protocol_version: 99,
                caps: 0,
                pairing_code: String::new(),
                device_id: 1,
                client_fingerprint: "ff".into(),
            }),
        ))
        .await
        .unwrap();
    let refused = stream3.recv_envelope().await.unwrap().unwrap();
    match refused.payload {
        Some(Payload::PairResult(r)) => {
            assert!(!r.paired);
            assert!(r.reason.contains("protocol mismatch"));
        }
        other => panic!("expected refusal, got {other:?}"),
    }

    // --- M1: clipboard push over the paired session ----------------------
    let tcp2 = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let tls2 = connector
        .connect(server_name().unwrap(), tcp2)
        .await
        .unwrap();
    let mut clip_stream = ControlStream::new(tls2);
    clip_stream
        .send_envelope(&zk_core::protocol::request(
            4,
            Payload::PairRequest(PairRequest {
                device_name: "clip-phone".into(),
                platform: None,
                protocol_version: 1,
                caps: 0,
                pairing_code: code.to_string(),
                device_id: 88,
                client_fingerprint: Identity::generate().unwrap().fingerprint().to_string(),
            }),
        ))
        .await
        .unwrap();
    let paired2 = clip_stream.recv_envelope().await.unwrap().unwrap();
    match paired2.payload {
        Some(Payload::PairResult(r)) => assert!(r.paired, "{r:?}"),
        other => panic!("expected pair result, got {other:?}"),
    }

    // Unpaired feature traffic is refused (fresh connection, no pairing yet).
    let tcp4 = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let tls4 = connector
        .connect(server_name().unwrap(), tcp4)
        .await
        .unwrap();
    let mut stranger = ControlStream::new(tls4);
    stranger
        .send_envelope(&zk_core::protocol::request(
            5,
            Payload::ClipPush(zk_core::protocol::ClipPush {
                payload: Some(zk_core::protocol::clip_push::Payload::Text(
                    "sneaky".into(),
                )),
                revision: 1,
                ttl_ms: 0,
            }),
        ))
        .await
        .unwrap();
    let refused2 = stranger.recv_envelope().await.unwrap().unwrap();
    match refused2.payload {
        Some(Payload::Error(info)) => assert_eq!(info.code, 3, "must be 'not paired'"),
        other => panic!("expected not-paired refusal, got {other:?}"),
    }

    // Paired clipboard push: with an X backend the host accepts + acks with the
    // revision; without one the host answers with error code 6 (both honest).
    clip_stream
        .send_envelope(&zk_core::protocol::request(
            6,
            Payload::ClipPush(zk_core::protocol::ClipPush {
                payload: Some(zk_core::protocol::clip_push::Payload::Text(
                    "clipboard from device".into(),
                )),
                revision: 41,
                ttl_ms: 0,
            }),
        ))
        .await
        .unwrap();
    let caps_response = api(&socket, serde_json::json!({"cmd": "caps"})).await;
    let has_backend = caps_response["announced"]
        .as_array()
        .is_some_and(|a| a.iter().any(|v| v == "clipboard"));
    let ack = clip_stream.recv_envelope().await.unwrap().unwrap();
    match ack.payload {
        Some(Payload::ClipEvent(e)) => {
            assert!(has_backend, "a clip ack implies a clipboard backend");
            assert_eq!(e.revision, 41);
        }
        Some(Payload::Error(info)) => {
            assert_eq!(info.code, 6, "no-backend path must report code 6");
            assert!(!has_backend, "backend should have accepted the push");
        }
        other => panic!("expected clip ack, got {other:?}"),
    }

    // Host-side history saw the payload when the backend worked.
    let history = api(
        &socket,
        serde_json::json!({"cmd": "clip", "action": "history"}),
    )
    .await;
    if has_backend {
        assert!(
            history["entries"]
                .as_array()
                .is_some_and(|e| !e.is_empty()),
            "host history should record the pushed clipboard"
        );
    }

    handle.abort();
    let _ = std::fs::remove_file(&socket);
}