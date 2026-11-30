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
use crate::hostcaps;
use crate::pairing_manager::PairingManager;
use crate::services::announce;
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

        // --- services -------------------------------------------------------
        let announce_packet = announce::announce_packet(
            &self.config.device_name,
            &self.config.device_name,
            port,
            hostcaps::announced_caps().bits(),
            zk_core::discovery::detect_session().as_str(),
            local_ip(),
        );
        let mdns_announce = tokio::spawn({
            let mdns = self.config.mdns;
            let interval = self.config.announce_interval;
            async move {
                if let Err(e) = announce::run(mdns, announce_packet, interval).await {
                    eprintln!("zkd: mdns announce stopped: {e}");
                }
            }
        });

        let listener = tokio::spawn({
            let state = ListenerState {
                listen_port: port,
                identity: self.identity.clone(),
                pairing: pairing.clone(),
            };
            async move {
                if let Err(e) = listen::run(state).await {
                    eprintln!("zkd: listener stopped: {e}");
                }
            }
        });

        let local_api = tokio::spawn({
            let state = LocalApiState {
                listen_port: port,
                identity: self.identity.clone(),
                pairing: pairing.clone(),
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
            async move {
                loop {
                    tokio::time::sleep(TICK).await;
                    let expired = pairing.lock().await.expire_stale();
                    if expired > 0 {
                        eprintln!("zkd: expired {expired} stale pairing(s)");
                    }
                }
            }
        });

        // --- first-run guidance --------------------------------------------
        let paired = pairing.lock().await.store().devices().iter().filter(|d| !d.revoked).count();
        if paired == 0 {
            eprintln!(
                "zkd: no devices paired. Run `zypherknot pair offer` and scan the URI on your phone."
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
        let _ = std::fs::remove_file(self.config.socket_path());
        Ok(())
    }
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

/// Best-effort primary IPv4 (for the A record in announcements).
fn local_ip() -> Option<[u8; 4]> {
    // Connect a UDP socket to a public address to learn the chosen source IP.
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("198.51.100.1:9").ok()?;
    match socket.local_addr().ok()? {
        std::net::SocketAddr::V4(v4) => Some(v4.ip().octets()),
        _ => None,
    }
}