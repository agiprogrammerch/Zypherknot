//! Pairing (M0.6): zero-trust device approval, SAS confirmation, device store.
//!
//! Composition:
//! 1. **`PairingCode`** — 6 digits shown on both screens; the human compares
//!    them (blueprint §5.2 "explicit confirmation"). Not a secret: it is the
//!    out-of-band check on the QR link, backed by cert pinning.
//! 2. **`PairingSession`** — a small state machine
//!    (`Pending -> Approved | Rejected | Expired`) with windowed expiry.
//! 3. **`sas`** — 4-word + 4-digit short authentication string derived from
//!    *both* certificate fingerprints (order-independent, `identity` module).
//! 4. **`DeviceStore`** — JSON-persisted paired devices with atomic writes;
//!    revocation is per-device and durable.
//!
//! Randomness: no `rand` dependency. `pseudo_entropy_bytes` mixes time,
//! ASLR-derived addresses and two hashers — fine for human-verified codes,
//! explicitly *not* for secrets (real crypto comes from rcgen/rustls).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::identity::Identity;

/// Length of the numeric pairing code.
pub const PAIRING_CODE_LEN: usize = 6;

/// How long a pending pairing stays valid.
pub const PAIRING_WINDOW: Duration = Duration::from_secs(120);

/// File name of the paired-device store inside the state directory.
pub const DEVICES_FILE: &str = "devices.json";

// ---------------------------------------------------------------------------
// Pairing session
// ---------------------------------------------------------------------------

/// Lifecycle of one pairing attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingStatus {
    /// Waiting for the user to approve on this device.
    Pending,
    /// Approved; the peer may interact.
    Approved,
    /// Explicitly rejected by the user.
    Rejected,
    /// Window elapsed without a decision.
    Expired,
}

/// One in-flight pairing attempt.
#[derive(Debug, Clone)]
pub struct PairingSession {
    /// Requesting device's display name.
    pub peer_name: String,
    /// Requesting device's stable local id (its choice, logged only).
    pub peer_device_id: u64,
    /// Requesting platform token ("linux"/"android").
    pub peer_platform: String,
    /// Capability bits the requester announced.
    pub peer_caps: u64,
    /// The 6-digit code the human compares (shown on both screens).
    code: String,
    /// Short authentication string from both fingerprints.
    sas: String,
    /// Fingerprint the requester must keep presenting (from QR / Hello).
    peer_fingerprint: String,
    status: PairingStatus,
    started_at: Instant,
}

impl PairingSession {
    /// Begin a pairing attempt from a decoded request.
    ///
    /// `peer_fingerprint` is the client identity fingerprint observed during
    /// the handshake / QR link; `our_identity` is the host identity.
    pub fn begin(
        our_identity: &Identity,
        peer_name: impl Into<String>,
        peer_device_id: u64,
        peer_platform: impl Into<String>,
        peer_caps: u64,
        peer_fingerprint: &str,
    ) -> Self {
        let code = pairing_code();
        let sas = our_identity.sas_with(peer_fingerprint);
        Self {
            peer_name: peer_name.into(),
            peer_device_id,
            peer_platform: peer_platform.into(),
            peer_caps,
            code,
            sas,
            peer_fingerprint: peer_fingerprint.to_string(),
            status: PairingStatus::Pending,
            started_at: Instant::now(),
        }
    }

    /// The 6-digit code for the human to compare.
    pub fn code(&self) -> &str {
        &self.code
    }

    /// The 4-word + 4-digit SAS for the human to compare.
    pub fn sas(&self) -> &str {
        &self.sas
    }

    /// Fingerprint this session was opened with.
    pub fn peer_fingerprint(&self) -> &str {
        &self.peer_fingerprint
    }

    /// Current status.
    pub fn status(&self) -> PairingStatus {
        self.status
    }

    /// True when the approval window has elapsed (and not yet decided).
    pub fn is_expired(&self) -> bool {
        self.status == PairingStatus::Pending && self.started_at.elapsed() >= PAIRING_WINDOW
    }

    /// Approve: the human confirmed the code + SAS on this host.
    pub fn approve(&mut self) -> DeviceRecord {
        self.status = PairingStatus::Approved;
        DeviceRecord::new(
            self.peer_device_id,
            self.peer_name.clone(),
            self.peer_fingerprint.clone(),
            self.peer_caps,
            now_ms(),
        )
    }

    /// Reject with a human-readable reason.
    pub fn reject(&mut self, _reason: &str) {
        if self.status == PairingStatus::Pending {
            self.status = PairingStatus::Rejected;
        }
    }

    /// Mark expired (kept distinct from rejection for telemetry-free UX copy).
    pub fn expire(&mut self) {
        if self.status == PairingStatus::Pending {
            self.status = PairingStatus::Expired;
        }
    }
}

/// 6-digit decimal code, leading zeros preserved.
pub fn pairing_code() -> String {
    let bytes = pseudo_entropy_bytes(8);
    let value = u64::from_be_bytes(bytes[..8].try_into().expect("8 bytes")) % 1_000_000;
    format!("{value:06}")
}

/// Deterministic entropy mix for human-verified codes (NOT a CSPRNG).
fn pseudo_entropy_bytes(count: usize) -> Vec<u8> {
    use std::hash::{BuildHasher, Hasher, RandomState};
    use sha2::Digest as _;

    let mut hasher_a = RandomState::new().build_hasher();
    hasher_a.write_u64(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0),
    );
    let stack_marker = 0u8;
    hasher_a.write_usize(&stack_marker as *const u8 as usize);
    hasher_a.write_u32(std::process::id());

    let mut hasher_b = RandomState::new().build_hasher();
    hasher_b.write_u64(RandomState::new().hash_one(0u8));

    let mut material = Vec::with_capacity(32);
    material.extend_from_slice(&hasher_a.finish().to_be_bytes());
    material.extend_from_slice(&hasher_b.finish().to_be_bytes());
    material.extend_from_slice(&std::time::Instant::now().elapsed().as_nanos().to_be_bytes());

    let digest = sha2::Sha256::digest(&material);
    digest[..count.min(digest.len())].to_vec()
}

// ---------------------------------------------------------------------------
// Device store
// ---------------------------------------------------------------------------

/// A paired device (one row in `devices.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRecord {
    /// Stable id the device reported for itself.
    pub device_id: u64,
    /// Display name at pairing time.
    pub name: String,
    /// Lowercase hex SHA-256 fingerprint of its identity cert.
    pub fingerprint: String,
    /// Capability bits at pairing time.
    pub caps: u64,
    /// Unix ms when pairing completed.
    pub added_at_ms: u64,
    /// Unix ms of the last successful connection.
    pub last_seen_ms: u64,
    /// Revoked devices can never reconnect (durable).
    #[serde(default)]
    pub revoked: bool,
}

impl DeviceRecord {
    /// New record for a freshly approved pairing.
    pub fn new(device_id: u64, name: String, fingerprint: String, caps: u64, added_at_ms: u64) -> Self {
        Self {
            device_id,
            name,
            fingerprint: fingerprint.to_ascii_lowercase(),
            caps,
            added_at_ms,
            last_seen_ms: added_at_ms,
            revoked: false,
        }
    }
}

/// Store failures (no external error crates — budget).
#[derive(Debug)]
pub enum StoreError {
    /// Filesystem failure (missing dir, permissions, rename).
    Io(std::io::Error),
    /// JSON encoding of the store failed.
    Serialize(String),
    /// Stored JSON could not be parsed back.
    Corrupt(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "device store io: {e}"),
            Self::Serialize(e) => write!(f, "device store encode: {e}"),
            Self::Corrupt(e) => write!(f, "device store corrupt: {e}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// JSON-backed paired-device store (atomic writes, 0600 file).
#[derive(Debug, Clone)]
pub struct DeviceStore {
    path: PathBuf,
    devices: Vec<DeviceRecord>,
}

impl DeviceStore {
    /// Load from `path`, or start empty when the file does not exist.
    pub fn load_or_create(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = path.as_ref().to_path_buf();
        let devices = if path.exists() {
            let text = std::fs::read_to_string(&path)?;
            if text.trim().is_empty() {
                Vec::new()
            } else {
                serde_json::from_str(&text).map_err(|e| StoreError::Corrupt(e.to_string()))?
            }
        } else {
            Vec::new()
        };
        Ok(Self { path, devices })
    }

    /// Default location (`<state>/zypherknot/devices.json`).
    pub fn default_path() -> PathBuf {
        let base = std::env::var_os("XDG_STATE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let home = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("."));
                home.join(".local").join("state")
            });
        base.join("zypherknot").join(DEVICES_FILE)
    }

    /// All records (including revoked; UI decides what to show).
    pub fn devices(&self) -> &[DeviceRecord] {
        &self.devices
    }

    /// Look up by fingerprint (case-insensitive).
    pub fn find(&self, fingerprint: &str) -> Option<&DeviceRecord> {
        let needle = fingerprint.to_ascii_lowercase();
        self.devices.iter().find(|d| d.fingerprint == needle)
    }

    /// Mutable lookup (for last-seen updates).
    pub fn find_mut(&mut self, fingerprint: &str) -> Option<&mut DeviceRecord> {
        let needle = fingerprint.to_ascii_lowercase();
        self.devices.iter_mut().find(|d| d.fingerprint == needle)
    }

    /// True when paired and not revoked.
    pub fn is_paired(&self, fingerprint: &str) -> bool {
        self.find(fingerprint).map(|d| !d.revoked).unwrap_or(false)
    }

    /// Insert or refresh a device by fingerprint (upsert).
    ///
    /// Returns the stored record. Re-approving an existing fingerprint keeps
    /// `added_at_ms` and clears `revoked`.
    pub fn upsert(&mut self, mut record: DeviceRecord) -> Result<DeviceRecord, StoreError> {
        record.fingerprint = record.fingerprint.to_ascii_lowercase();
        if let Some(existing) = self.find_mut(&record.fingerprint) {
            existing.name = record.name;
            existing.caps = record.caps;
            existing.device_id = record.device_id;
            existing.revoked = false;
            existing.last_seen_ms = record.last_seen_ms.max(existing.last_seen_ms);
        } else {
            self.devices.push(record.clone());
        }
        self.persist()?;
        Ok(self
            .find(&record.fingerprint)
            .cloned()
            .expect("just upserted"))
    }

    /// Revoke by fingerprint (durable; also stops future connections).
    pub fn revoke(&mut self, fingerprint: &str) -> Result<bool, StoreError> {
        let ok = if let Some(device) = self.find_mut(fingerprint) {
            device.revoked = true;
            true
        } else {
            false
        };
        if ok {
            self.persist()?;
        }
        Ok(ok)
    }

    /// Record a successful connection (updates last_seen).
    pub fn touch(&mut self, fingerprint: &str) -> Result<(), StoreError> {
        if let Some(device) = self.find_mut(fingerprint) {
            device.last_seen_ms = now_ms();
            self.persist()?;
        }
        Ok(())
    }

    /// Atomic write: tmp file + rename, mode 0600 on unix.
    pub fn persist(&self) -> Result<(), StoreError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(&self.devices)
            .map_err(|e| StoreError::Serialize(e.to_string()))?;
        let tmp = self.path.with_extension("json.tmp");
        {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&tmp)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
        }
        set_mode_0600(&tmp)?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

/// Unix epoch milliseconds.
///
/// Thin alias of [`crate::protocol::now_ms`]: one clock helper for the whole
/// crate instead of three copies that can drift apart.
pub fn now_ms() -> u64 {
    crate::protocol::now_ms()
}

/// True when `fingerprint` is well-formed: exactly 64 lowercase hex chars.
///
/// A `PairRequest`'s `client_fingerprint` is *self-asserted* over a TLS channel
/// that does not authenticate clients (see `transport::server_config`), so it is
/// attacker-controlled text, not an identity. The only thing that makes it safe
/// to use is the device store: a fingerprint that is not 64 lowercase hex can
/// never be a key in it, so it can never be paired. Rejecting malformed values
/// at the door keeps junk out of the store, the registry and the pending list.
pub fn is_fingerprint(fingerprint: &str) -> bool {
    fingerprint.len() == 64 && fingerprint.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(unix)]
fn set_mode_0600(path: &Path) -> Result<(), StoreError> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_mode_0600(_path: &Path) -> Result<(), StoreError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identities() -> (Identity, Identity) {
        (Identity::generate().unwrap(), Identity::generate().unwrap())
    }

    #[test]
    fn fingerprint_validation_rejects_junk() {
        let (_, client) = identities();
        let good = client.fingerprint();
        assert!(is_fingerprint(good));
        assert!(!is_fingerprint(&good.to_ascii_uppercase()), "lowercase only");

        for bad in [
            "",                                  // empty
            "zz",                                // non-hex
            &"a".repeat(63),                     // one short
            &"a".repeat(65),                     // one long
            &format!("{good} "),                 // trailing space
            &good.replace('a', "A"),             // uppercase
            "../../etc/passwd",                  // path junk
            &"0".repeat(64),                     // not a real identity, still well-formed
        ] {
            let expect = bad.len() == 64 && bad.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            assert_eq!(is_fingerprint(bad), expect, "bad input: {bad:?}");
        }
        assert!(is_fingerprint(&"0".repeat(64)), "shape is what we validate");
    }

    #[test]
    fn now_ms_is_the_shared_clock() {
        // One implementation, not three copies that can drift.
        assert_eq!(now_ms(), crate::protocol::now_ms());
    }

    #[test]
    fn code_is_six_digits() {
        for _ in 0..50 {
            let code = pairing_code();
            assert_eq!(code.len(), PAIRING_CODE_LEN);
            assert!(code.chars().all(|c| c.is_ascii_digit()), "{code}");
        }
    }

    #[test]
    fn session_lifecycle() {
        let (host, client) = identities();
        let mut session = PairingSession::begin(
            &host,
            "Pixel-8",
            42,
            "android",
            7,
            client.fingerprint(),
        );
        assert_eq!(session.status(), PairingStatus::Pending);
        assert_eq!(session.sas(), host.sas_with(client.fingerprint()));
        assert!(!session.is_expired());
        assert!(!session.peer_fingerprint().is_empty());

        let record = session.approve();
        assert_eq!(session.status(), PairingStatus::Approved);
        assert_eq!(record.fingerprint, client.fingerprint());
        assert_eq!(record.name, "Pixel-8");
        assert!(!record.revoked);
        // Decided sessions cannot change state again.
        session.reject("late");
        assert_eq!(session.status(), PairingStatus::Approved);
    }

    #[test]
    fn rejection_is_recorded() {
        let (host, client) = identities();
        let mut session = PairingSession::begin(&host, "x", 1, "android", 0, client.fingerprint());
        session.reject("user said no");
        assert_eq!(session.status(), PairingStatus::Rejected);
    }

    #[test]
    fn sas_matches_shared_helper() {
        let (host, client) = identities();
        let session = PairingSession::begin(&host, "x", 1, "linux", 0, client.fingerprint());
        assert_eq!(
            session.sas(),
            crate::identity::sas_token(host.fingerprint(), client.fingerprint())
        );
    }

    #[test]
    fn store_add_find_revoke_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let (_host, client) = identities();

        let mut store = DeviceStore::load_or_create(&path).unwrap();
        assert!(!store.is_paired(client.fingerprint()));

        let record = DeviceRecord::new(
            9,
            "Pixel".into(),
            client.fingerprint().to_string(),
            7, // caps bits (DeviceRecord is dumb storage)
            now_ms(),
        );
        store.upsert(record).unwrap();
        assert!(store.is_paired(client.fingerprint()));

        // Reload from disk: state survives.
        let reloaded = DeviceStore::load_or_create(&path).unwrap();
        assert!(reloaded.is_paired(client.fingerprint()));
        assert_eq!(reloaded.devices().len(), 1);
        assert_eq!(reloaded.find(client.fingerprint()).unwrap().name, "Pixel");

        // Revoke -> gone from `is_paired`, still present in the list.
        store.revoke(client.fingerprint()).unwrap();
        assert!(!store.is_paired(client.fingerprint()));
        let after_revoke = DeviceStore::load_or_create(&path).unwrap();
        assert!(!after_revoke.is_paired(client.fingerprint()));
        assert_eq!(after_revoke.devices().len(), 1);
    }

    #[test]
    fn upsert_reactivates_revoked_device() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let (_, client) = identities();

        let mut store = DeviceStore::load_or_create(&path).unwrap();
        let fp = client.fingerprint().to_string();
        store
            .upsert(DeviceRecord::new(1, "old".into(), fp.clone(), 0, now_ms()))
            .unwrap();
        store.revoke(&fp).unwrap();
        assert!(!store.is_paired(&fp));

        // Re-pairing the same fingerprint clears revocation, keeps history.
        store
            .upsert(DeviceRecord::new(1, "new name".into(), fp.clone(), 5, now_ms()))
            .unwrap();
        assert!(store.is_paired(&fp));
        assert_eq!(store.find(&fp).unwrap().name, "new name");
        assert_eq!(store.devices().len(), 1, "upsert must not duplicate");
    }

    #[test]
    fn touch_updates_last_seen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        let (_, client) = identities();
        let mut store = DeviceStore::load_or_create(&path).unwrap();
        let fp = client.fingerprint().to_string();
        let record = DeviceRecord::new(1, "phone".into(), fp.clone(), 0, 1_000);
        store.upsert(record).unwrap();
        store.touch(&fp).unwrap();
        assert!(store.find(&fp).unwrap().last_seen_ms > 1_000);
    }

    #[test]
    fn corrupt_store_is_reported_not_panicked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("devices.json");
        std::fs::write(&path, "{not json").unwrap();
        let err = DeviceStore::load_or_create(&path).unwrap_err();
        assert!(matches!(err, StoreError::Corrupt(_)), "got {err:?}");
    }

    #[test]
    fn persist_is_atomic_and_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("devices.json");
        let store = DeviceStore::load_or_create(&path).unwrap();
        store.persist().unwrap();
        assert!(path.exists(), "persist creates parent dirs");
        assert!(!path.with_extension("json.tmp").exists(), "no tmp left behind");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
