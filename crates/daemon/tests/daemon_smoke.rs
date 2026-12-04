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
async fn boot() -> (u16, u16, tempfile::TempDir, tokio::task::JoinHandle<()>) {
    let dir = tempfile::tempdir().unwrap();
    // Point state (and uploads) at the temp dir; single test fn on purpose.
    std::env::set_var("XDG_STATE_HOME", dir.path());
    std::env::set_var("XDG_DOWNLOAD_DIR", dir.path());

    // Reserve-then-release to find free ports (tiny race window is fine).
    let free_port = async || {
        let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        port
    };
    let port = free_port().await;
    let data_port = free_port().await;

    let config = zkd::config::Config::resolve(Some(port), Some(data_port));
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
    (port, data_port, dir, handle)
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
    let (port, data_port, _dir, handle) = boot().await;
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
                client_fingerprint: "ef".repeat(32),
            }),
        ))
        .await
        .unwrap();
    let refused = stream3.recv_envelope().await.unwrap().unwrap();
    match refused.payload {
        Some(Payload::PairResult(r)) => {
            assert!(!r.paired);
            assert!(r.reason.contains("protocol mismatch"), "got {}", r.reason);
        }
        other => panic!("expected refusal, got {other:?}"),
    }

    // --- SECURITY: a malformed self-asserted fingerprint is refused ---------
    // (The TLS layer does not authenticate clients, so this string is
    // attacker-controlled text; only 64 lowercase hex can ever be a store key.)
    let tcp5 = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let tls5 = connector
        .connect(server_name().unwrap(), tcp5)
        .await
        .unwrap();
    let mut stream5 = ControlStream::new(tls5);
    stream5
        .send_envelope(&zk_core::protocol::request(
            60,
            Payload::PairRequest(PairRequest {
                device_name: "junk-fingerprint".into(),
                platform: None,
                protocol_version: 1,
                caps: 0,
                pairing_code: String::new(),
                device_id: 1,
                client_fingerprint: "../../etc/passwd".into(),
            }),
        ))
        .await
        .unwrap();
    let refused_fp = stream5.recv_envelope().await.unwrap().unwrap();
    match refused_fp.payload {
        Some(Payload::PairResult(r)) => {
            assert!(!r.paired);
            assert!(
                r.reason.contains("malformed client fingerprint"),
                "got {}",
                r.reason
            );
        }
        other => panic!("expected a refusal, got {other:?}"),
    }

    // A truncated protocol version must not pass: 65537 truncated to u16 is 1.
    let tcp6 = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let tls6 = connector
        .connect(server_name().unwrap(), tcp6)
        .await
        .unwrap();
    let mut stream6 = ControlStream::new(tls6);
    stream6
        .send_envelope(&zk_core::protocol::request(
            61,
            Payload::PairRequest(PairRequest {
                device_name: "future".into(),
                platform: None,
                protocol_version: 65_537, // == 1 when truncated to u16
                caps: 0,
                pairing_code: String::new(),
                device_id: 1,
                client_fingerprint: "ab".repeat(32),
            }),
        ))
        .await
        .unwrap();
    let refused_ver = stream6.recv_envelope().await.unwrap().unwrap();
    match refused_ver.payload {
        Some(Payload::PairResult(r)) => {
            assert!(!r.paired, "a truncated version must not pair");
            assert!(r.reason.contains("protocol mismatch"), "got {}", r.reason);
        }
        other => panic!("expected a refusal, got {other:?}"),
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

    // --- M2: file transfer over both planes ---------------------------------
    // A "device" offers a file on the control plane, gets a transfer id, then
    // streams it on the data plane; the host verifies the digest and files it.
    let file_bytes = b"Zypherknot file transfer payload, all 38 bytes!".to_vec();
    let digest = {
        use sha2::{Digest as _, Sha256};
        let hex: String = Sha256::digest(&file_bytes).iter().map(|b| format!("{b:02x}")).collect();
        hex
    };
    let tcp_file = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let tls_file = connector
        .connect(server_name().unwrap(), tcp_file)
        .await
        .unwrap();
    let mut file_stream = ControlStream::new(tls_file);
    // Pair first (a fresh session must be paired before feature traffic).
    file_stream
        .send_envelope(&zk_core::protocol::request(
            30,
            Payload::PairRequest(PairRequest {
                device_name: "file-phone".into(),
                platform: None,
                protocol_version: 1,
                caps: 0,
                pairing_code: code.to_string(),
                device_id: 91,
                client_fingerprint: Identity::generate().unwrap().fingerprint().to_string(),
            }),
        ))
        .await
        .unwrap();
    match file_stream.recv_envelope().await.unwrap().unwrap().payload {
        Some(Payload::PairResult(r)) => assert!(r.paired, "{r:?}"),
        other => panic!("expected pairing, got {other:?}"),
    }

    // Offer the file on the control plane.
    file_stream
        .send_envelope(&zk_core::protocol::request(
            31,
            Payload::FileOffer(zk_core::protocol::FileOffer {
                name: "hello.txt".into(),
                mime: "text/plain".into(),
                size: file_bytes.len() as u64,
                sha256: digest.as_bytes().to_vec().into(),
                expires_ms: 0,
            }),
        ))
        .await
        .unwrap();
    let accepted = file_stream.recv_envelope().await.unwrap().unwrap();
    let transfer_id = match accepted.payload {
        Some(Payload::FileResponse(r)) => {
            assert!(r.accepted, "offer refused: {}", r.reason);
            r.transfer_id
        }
        other => panic!("expected FileResponse, got {other:?}"),
    };

    // Stream it on the data plane (a second TLS connection).
    let data_tcp = tokio::net::TcpStream::connect(("127.0.0.1", data_port)).await.unwrap();
    let data_tls = connector
        .connect(server_name().unwrap(), data_tcp)
        .await
        .unwrap();
    let mut data_stream = ControlStream::new(data_tls);
    data_stream
        .send_envelope(&zk_core::protocol::Envelope {
            msg_id: 0,
            kind: zk_core::protocol::Kind::Request as i32,
            sent_at_ms: 0,
            payload: Some(zk_core::protocol::Payload::FileChannelHello(
                zk_core::protocol::FileChannelHello {
                    transfer_id: transfer_id.clone(),
                    peer_sends: true,
                    resume_offset: 0,
                },
            )),
        })
        .await
        .unwrap();
    let chunk_len = file_bytes.len() as u64;
    data_stream
        .send_envelope(&zk_core::protocol::Envelope {
            msg_id: chunk_len,
            kind: zk_core::protocol::Kind::Event as i32,
            sent_at_ms: 0,
            payload: Some(zk_core::protocol::Payload::FileChunk(
                zk_core::protocol::FileChunk {
                    offset: 0,
                    data: file_bytes.clone().into(),
                    r#final: true,
                },
            )),
        })
        .await
        .unwrap();
    let completion = data_stream.recv_envelope().await.unwrap().unwrap();
    match completion.payload {
        Some(Payload::FileComplete(done)) => {
            assert_eq!(done.sha256.as_ref(), digest.as_bytes());
        }
        other => panic!("expected FileComplete, got {other:?}"),
    }

    // The file must exist in the upload dir, verified and moved off .part.
    let uploaded = std::path::Path::new(&std::env::var("XDG_DOWNLOAD_DIR").unwrap())
        .join("zypherknot")
        .join("hello.txt");
    assert_eq!(std::fs::read(&uploaded).unwrap(), file_bytes);
    assert!(!uploaded.with_extension("txt.part").exists());

    // --- M2: browser handoff over the paired session ----------------------
    // The host must accept (reply code 0) and never die on xdg-open being
    // unavailable; in CI there is no display, and that stays fine.
    file_stream
        .send_envelope(&zk_core::protocol::request(
            40,
            Payload::BrowserHandoff(zk_core::protocol::BrowserHandoff {
                url: "https://example.com/handoff".into(),
                title: "Example".into(),
                scroll_y: 120,
                dataset_position: "p-3".into(),
            }),
        ))
        .await
        .unwrap();
    let handed = file_stream.recv_envelope().await.unwrap().unwrap();
    match handed.payload {
        Some(Payload::Error(info)) => assert_eq!(info.code, 0, "{}", info.message),
        other => panic!("expected handoff ack, got {other:?}"),
    }

    // Unsupported schemes are refused (a LAN peer must not open local files).
    file_stream
        .send_envelope(&zk_core::protocol::request(
            41,
            Payload::BrowserHandoff(zk_core::protocol::BrowserHandoff {
                url: "file:///etc/passwd".into(),
                title: String::new(),
                scroll_y: 0,
                dataset_position: String::new(),
            }),
        ))
        .await
        .unwrap();
    let refused_url = file_stream.recv_envelope().await.unwrap().unwrap();
    match refused_url.payload {
        Some(Payload::Error(info)) => assert_eq!(info.code, 9, "refusal carries code 9"),
        other => panic!("expected refusal ack, got {other:?}"),
    }

    // --- SECURITY: unpaired peers must not read clipboard history ---------
    // (Regression test: ClipPullRequest used to be served before pairing.)
    let tcp_guest = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let tls_guest = connector
        .connect(server_name().unwrap(), tcp_guest)
        .await
        .unwrap();
    let mut guest = ControlStream::new(tls_guest);
    guest
        .send_envelope(&zk_core::protocol::request(
            50,
            Payload::ClipPullRequest(zk_core::protocol::ClipPullRequest {
                max_items: 50,
                since_revision: 0,
            }),
        ))
        .await
        .unwrap();
    let refused_guest = guest.recv_envelope().await.unwrap().unwrap();
    match refused_guest.payload {
        Some(Payload::Error(info)) => assert_eq!(info.code, 3, "must be 'not paired'"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    // A battery report must not be accepted before pairing either.
    guest
        .send_envelope(&zk_core::protocol::request(
            51,
            Payload::Battery(zk_core::protocol::Battery {
                level_percent: 100,
                charging: false,
                temperature_c: 0,
                low: false,
            }),
        ))
        .await
        .unwrap();
    let refused_battery = guest.recv_envelope().await.unwrap().unwrap();
    match refused_battery.payload {
        Some(Payload::Error(info)) => assert_eq!(info.code, 3),
        other => panic!("expected a refusal, got {other:?}"),
    }
    // Ping stays allowed pre-pair (liveness).
    guest
        .send_envelope(&zk_core::protocol::request(52, Payload::Ping(zk_core::protocol::Ping { nonce: 5 })))
        .await
        .unwrap();
    match guest.recv_envelope().await.unwrap().unwrap().payload {
        Some(Payload::Pong(p)) => assert_eq!(p.nonce, 5),
        other => panic!("expected a pong, got {other:?}"),
    }

    // --- M2: host -> device pull path (the serve direction, previously
    // untested) including the zero-byte edge case -------------------------
    let downloads = std::env::var("XDG_DOWNLOAD_DIR").unwrap();
    let uploads = std::path::Path::new(&downloads);
    let pull_file = uploads.join("pull-me.txt");
    let pull_bytes = b"served by the host, 26 bytes..".to_vec();
    std::fs::write(&pull_file, &pull_bytes).unwrap();

    let offer = api(&socket, serde_json::json!({"cmd": "send", "path": pull_file.to_string_lossy()})).await;
    assert_eq!(offer["ok"], Value::Bool(true));
    let pull_id = offer["transfer_id"].as_str().unwrap().to_string();

    let pull_tcp = tokio::net::TcpStream::connect(("127.0.0.1", data_port)).await.unwrap();
    let pull_tls = connector
        .connect(server_name().unwrap(), pull_tcp)
        .await
        .unwrap();
    let mut pull_stream = ControlStream::new(pull_tls);
    pull_stream
        .send_envelope(&zk_core::protocol::Envelope {
            msg_id: 0,
            kind: zk_core::protocol::Kind::Request as i32,
            sent_at_ms: 0,
            payload: Some(zk_core::protocol::Payload::FileChannelHello(
                zk_core::protocol::FileChannelHello {
                    transfer_id: pull_id,
                    peer_sends: false,
                    resume_offset: 0,
                },
            )),
        })
        .await
        .unwrap();
    let mut received: Vec<u8> = Vec::new();
    loop {
        let Some(env) = pull_stream.recv_envelope().await.unwrap() else {
            break;
        };
        match env.payload {
            Some(zk_core::protocol::Payload::FileChunk(c)) => {
                received.extend_from_slice(c.data.as_ref());
                if c.r#final {
                    break;
                }
            }
            other => panic!("expected chunks, got {other:?}"),
        }
    }
    assert_eq!(received, pull_bytes, "the pulled file must match byte-for-byte");

    // A zero-byte file must still terminate the stream (empty final chunk).
    let empty_file = uploads.join("empty.txt");
    std::fs::write(&empty_file, b"").unwrap();
    let offer_empty = api(&socket, serde_json::json!({"cmd": "send", "path": empty_file.to_string_lossy()})).await;
    let empty_id = offer_empty["transfer_id"].as_str().unwrap().to_string();
    let empty_tcp = tokio::net::TcpStream::connect(("127.0.0.1", data_port)).await.unwrap();
    let empty_tls = connector
        .connect(server_name().unwrap(), empty_tcp)
        .await
        .unwrap();
    let mut empty_stream = ControlStream::new(empty_tls);
    empty_stream
        .send_envelope(&zk_core::protocol::Envelope {
            msg_id: 0,
            kind: zk_core::protocol::Kind::Request as i32,
            sent_at_ms: 0,
            payload: Some(zk_core::protocol::Payload::FileChannelHello(
                zk_core::protocol::FileChannelHello {
                    transfer_id: empty_id,
                    peer_sends: false,
                    resume_offset: 0,
                },
            )),
        })
        .await
        .unwrap();
    let empty_env = empty_stream.recv_envelope().await.unwrap().unwrap();
    match empty_env.payload {
        Some(zk_core::protocol::Payload::FileChunk(c)) => {
            assert!(c.r#final, "empty file must send a final chunk");
            assert!(c.data.is_empty());
        }
        other => panic!("expected final chunk, got {other:?}"),
    }

    handle.abort();
    let _ = std::fs::remove_file(&socket);
}