//! Pairing orchestration in the daemon.
//!
//! Two entry paths, one approval core:
//! - **QR path** — the host publishes an offer (code + `zypherknot://pair`
//!   URI). A client whose `PairRequest` carries the matching code is approved
//!   automatically: the code is the out-of-band check (blueprint §5.2).
//! - **Manual path** — a client connects without a code; the human approves
//!   or rejects via the local CLI after comparing code + SAS.
//!
//! Approval always lands in the durable `DeviceStore`.

use std::sync::Mutex;
use std::time::Duration;

use zk_core::pairing::{DeviceStore, PairingSession, PairingStatus};

/// A published QR offer.
#[derive(Debug, Clone)]
pub struct Offer {
    /// 6-digit human code.
    pub code: String,
    /// URI to render as QR.
    pub uri: String,
}

/// Outcome of handling a `PairRequest`.
#[derive(Debug)]
pub enum PairOutcome {
    /// Device was already paired: respond with success.
    AlreadyPaired,
    /// Approved right away via the QR code match.
    ApprovedViaCode,
    /// Waiting for the human: show code + SAS, then CLI approve/reject.
    NeedsApproval,
}

/// Best-effort LAN IPv4 of this host (routing-table probe, no traffic sent).
pub fn lan_ip() -> Option<[u8; 4]> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("198.51.100.1:9").ok()?;
    match socket.local_addr().ok()? {
        std::net::SocketAddr::V4(v4) => Some(v4.ip().octets()),
        _ => None,
    }
}

pub struct PairingManager {
    identity: zk_core::identity::Identity,
    store: DeviceStore,
    /// Current QR offer (code + URI), at most one at a time.
    offer: Option<(String, String, std::time::Instant)>,
    /// Pending sessions awaiting human decision, keyed by fingerprint.
    pending: Mutex<Vec<PairingSession>>,
    /// Host display name (for PairChallenge copy).
    host_name: String,
    /// Offer lifetime.
    offer_ttl: Duration,
}

impl PairingManager {
    /// Wrap an identity + device store.
    pub fn new(
        identity: zk_core::identity::Identity,
        store: DeviceStore,
        host_name: String,
    ) -> Self {
        Self {
            identity,
            store,
            offer: None,
            pending: Mutex::new(Vec::new()),
            host_name,
            offer_ttl: Duration::from_secs(120),
        }
    }

    /// Access the device store.
    pub fn store(&self) -> &DeviceStore {
        &self.store
    }

    /// Host fingerprint hex (sent in PairChallenge).
    pub fn fingerprint(&self) -> &str {
        self.identity.fingerprint()
    }

    /// Publish (or refresh) a QR offer.
    pub fn start_offer(&mut self, listen_port: u16) -> Offer {
        let code = zk_core::pairing::pairing_code();
        // The phone must be able to reach us: prefer the routable LAN IP over
        // the hostname (Android cannot resolve `hostname.local` without an
        // mDNS resolver, and most do not have one).
        let host = lan_ip()
            .map(|[a, b, c, d]| format!("{a}.{b}.{c}.{d}"))
            .unwrap_or_else(|| self.host_name.clone());
        let uri = zk_core::discovery::PairingLink {
            host,
            port: listen_port,
            fingerprint: self.identity.fingerprint().to_string(),
            code: code.clone(),
        }
        .to_uri();
        self.offer = Some((code.clone(), uri.clone(), std::time::Instant::now()));
        Offer { code, uri }
    }

    /// Handle an incoming pair request; returns how to proceed.
    pub fn handle_request(
        &mut self,
        name: &str,
        device_id: u64,
        platform: &str,
        caps: u64,
        client_fingerprint: &str,
        presented_code: Option<&str>,
    ) -> PairOutcome {
        if self.store.is_paired(client_fingerprint) {
            let _ = self.store.touch(client_fingerprint);
            return PairOutcome::AlreadyPaired;
        }

        let offer_matches = self
            .offer
            .as_ref()
            .filter(|(_, _, born)| born.elapsed() < self.offer_ttl)
            .map(|(code, _, _)| code.as_str())
            .zip(presented_code)
            .is_some_and(|(expected, presented)| expected == presented);

        let mut session = PairingSession::begin(
            &self.identity,
            name,
            device_id,
            platform,
            caps,
            client_fingerprint,
        );

        if offer_matches {
            // QR is the out-of-band check: code match == human verified it.
            self.commit(session.approve());
            return PairOutcome::ApprovedViaCode;
        }

        self.pending
            .lock()
            .expect("pairing mutex")
            .push(session.clone());
        drop(session);
        PairOutcome::NeedsApproval
    }

    /// Approve a pending pairing by client fingerprint (CLI action).
    pub fn approve_pending(&mut self, fingerprint: &str) -> Result<String, String> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let Some(index) = pending
            .iter()
            .position(|s| s.peer_fingerprint() == fingerprint)
        else {
            return Err(format!("no pending pairing for {fingerprint}"));
        };
        let mut session = pending.remove(index);
        if session.is_expired() {
            session.expire();
            return Err("pairing expired".into());
        }
        let record = session.approve();
        let sas = session.sas().to_string();
        drop(pending);
        self.commit(record);
        Ok(sas)
    }

    /// Reject a pending pairing by fingerprint.
    pub fn reject_pending(&mut self, fingerprint: &str) -> Result<(), String> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let Some(index) = pending
            .iter()
            .position(|s| s.peer_fingerprint() == fingerprint)
        else {
            return Err(format!("no pending pairing for {fingerprint}"));
        };
        pending.remove(index);
        Ok(())
    }

    /// Pending session summaries for the CLI.
    pub fn pending_summaries(&self) -> Vec<(String, String, String, String, PairingStatus)> {
        // (fingerprint, name, code, sas, status)
        self.pending
            .lock()
            .expect("pairing mutex")
            .iter()
            .map(|s| {
                (
                    s.peer_fingerprint().to_string(),
                    s.peer_name.clone(),
                    s.code().to_string(),
                    s.sas().to_string(),
                    s.status(),
                )
            })
            .collect()
    }

    /// Expire stale pending sessions (called by the supervisor tick).
    pub fn expire_stale(&mut self) -> usize {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let mut expired = 0;
        for session in pending.iter_mut() {
            if session.is_expired() {
                session.expire();
                expired += 1;
            }
        }
        pending.retain(|s| s.status() == PairingStatus::Pending);
        expired
    }

    /// Persist an approved device.
    fn commit(&mut self, record: zk_core::pairing::DeviceRecord) {
        if let Err(e) = self.store.upsert(record) {
            eprintln!("zkd: failed to persist paired device: {e}");
        }
    }

    /// Best-effort LAN IPv4 of this host (routing-table probe, no traffic sent).
pub fn lan_ip() -> Option<[u8; 4]> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("198.51.100.1:9").ok()?;
    match socket.local_addr().ok()? {
        std::net::SocketAddr::V4(v4) => Some(v4.ip().octets()),
        _ => None,
    }
}

/// Host display name (for PairChallenge copy).
    pub fn host_name(&self) -> &str {
        &self.host_name
    }

    /// Revoke a paired device (durable; used by the CLI).
    pub fn store_revoke(
        &mut self,
        fingerprint: &str,
    ) -> Result<bool, zk_core::pairing::StoreError> {
        self.store.revoke(fingerprint)
    }

    /// Record a successful connection (updates last_seen; used by the listener).
    pub fn store_touch(&mut self, fingerprint: &str) -> Result<(), zk_core::pairing::StoreError> {
        self.store.touch(fingerprint)
    }
}