//! File-transfer service (M2.1): transfer registry + data-plane server.
//!
//! Two planes, kept separate on purpose:
//! - **control plane** (`listen`) negotiates: `FileOffer` (metadata + digest),
//!   `FileResponse` (accept/reject), `FileComplete` (verification result).
//! - **data plane** (`datalistener`) streams: a TLS connection announces
//!   `FileChannelHello`, then either receives chunks (peer → host) or serves
//!   them (host → peer). Reusing the envelope framing keeps one codec.
//!
//! Bounded memory (docs/MEMORY_BUDGET.md): 64 KiB chunks, streaming reads and
//! writes — a multi-gigabyte transfer never materialises in RAM.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use zk_core::protocol::{Envelope, FileChannelHello, FileChunk, FileComplete, Kind, Payload};
use zk_core::transfer::{self, ReceiveAccounting};

/// Transfer offers expire after this long.
const OFFER_TTL: Duration = Duration::from_secs(120);

/// How long a *partially received* transfer may sit unfinished.
///
/// Strictly larger than [`OFFER_TTL`]: a real transfer of a large file can idle
/// for a while (a phone that lost Wi-Fi and came back), but "forever" is what
/// leaked the registry entry and its `.part` file.
const PARTIAL_TTL: Duration = Duration::from_secs(30 * 60);

/// Direction of a transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// A device is sending to this host (host receives).
    Incoming,
    /// The host is sending to a device (host serves).
    Outgoing,
}

/// One transfer in the registry (metadata only; bytes stay on disk/socket).
#[derive(Debug, Clone)]
pub struct Transfer {
    /// Transfer id (hex, shared on both planes).
    pub id: String,
    /// Original file name (sanitized on the receive side).
    pub name: String,
    /// Mime type.
    pub mime: String,
    /// Declared total size.
    pub size: u64,
    /// Expected SHA-256 (hex).
    pub digest: String,
    /// Direction.
    pub direction: Direction,
    /// Device this transfer belongs to (fingerprint), when paired.
    pub fingerprint: String,
    /// Local file being written (incoming) or served (outgoing).
    pub path: PathBuf,
    /// Where a verified incoming file lands (uploaded dir + safe name).
    pub final_path: Option<PathBuf>,
    /// Bytes accounted so far.
    pub received: u64,
    /// When the transfer was created (for offer expiry).
    pub created: Instant,
}

impl Transfer {
    /// Progress as a percentage (0..=100).
    ///
    /// A transfer that declares no size (0 bytes) is *complete* by definition:
    /// `0 of 0` is 100 %, not a division by zero.
    pub fn percent(&self) -> u8 {
        if self.size == 0 {
            return 100;
        }
        ((self.received.min(self.size).saturating_mul(100)) / self.size) as u8
    }
}

/// Registry of in-flight transfers plus the upload directory.
pub struct TransferService {
    transfers: Mutex<HashMap<String, Transfer>>,
    /// Where verified incoming files land.
    upload_dir: PathBuf,
}

impl Default for TransferService {
    fn default() -> Self {
        Self::new()
    }
}

impl TransferService {
    /// Empty service with a default upload directory.
    pub fn new() -> Self {
        Self::with_upload_dir(default_upload_dir())
    }

    /// Service rooted at a specific upload directory (tests).
    pub fn with_upload_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            transfers: Mutex::new(HashMap::new()),
            upload_dir: dir.into(),
        }
    }

    /// Upload directory for verified files.
    pub fn upload_dir(&self) -> &Path {
        &self.upload_dir
    }

    /// Register an outgoing transfer: hash the file and reserve the id.
    pub fn offer_outgoing(
        &self,
        path: &Path,
        name: &str,
        mime: &str,
        fingerprint: &str,
    ) -> Result<Transfer, String> {
        let metadata = std::fs::metadata(path).map_err(|e| e.to_string())?;
        if metadata.len() > transfer::MAX_TRANSFER_BYTES {
            return Err(format!(
                "file is {} B; the transfer cap is {} B",
                metadata.len(),
                transfer::MAX_TRANSFER_BYTES
            ));
        }
        // Stream-hash: a multi-gigabyte offer must not allocate the file
        // (docs/MEMORY_BUDGET.md — the old code read it all into RAM).
        let digest = hash_file(path)?;
        self.register(Transfer {
            id: new_transfer_id(),
            name: name.to_string(),
            mime: mime.to_string(),
            size: metadata.len(),
            digest,
            direction: Direction::Outgoing,
            fingerprint: fingerprint.to_string(),
            path: path.to_path_buf(),
            final_path: None,
            received: 0,
            created: Instant::now(),
        })
    }

    /// Register an incoming transfer announced by a device.
    pub fn offer_incoming(
        &self,
        name: &str,
        mime: &str,
        size: u64,
        digest: &str,
        fingerprint: &str,
    ) -> Result<Transfer, String> {
        // Reject absurd declared sizes at offer time (disk-fill guard).
        if size > transfer::MAX_TRANSFER_BYTES {
            return Err(format!(
                "file is {size} B; the transfer cap is {} B",
                transfer::MAX_TRANSFER_BYTES
            ));
        }
        // The upload directory may not exist yet on a fresh install.
        if let Err(e) = std::fs::create_dir_all(&self.upload_dir) {
            return Err(format!("cannot create upload dir: {e}"));
        }
        let safe = transfer::safe_filename(name);
        let final_path = transfer::unique_path(&self.upload_dir, &safe);
        self.register(Transfer {
            id: new_transfer_id(),
            name: safe,
            mime: mime.to_string(),
            size,
            digest: digest.trim().to_ascii_lowercase(),
            direction: Direction::Incoming,
            fingerprint: fingerprint.to_string(),
            path: part_path(&final_path),
            final_path: Some(final_path),
            received: 0,
            created: Instant::now(),
        })
    }

    /// Insert a transfer, consuming ownership of the id.
    fn register(&self, transfer: Transfer) -> Result<Transfer, String> {
        let mut transfers = self.transfers.lock().unwrap_or_else(|e| e.into_inner());
        transfers.insert(transfer.id.clone(), transfer.clone());
        Ok(transfer)
    }

    /// Look up a transfer by id.
    pub fn get(&self, id: &str) -> Option<Transfer> {
        self.transfers.lock().unwrap_or_else(|e| e.into_inner()).get(id).cloned()
    }

    /// All live transfers (for the CLI).
    pub fn list(&self) -> Vec<Transfer> {
        let mut all: Vec<Transfer> = self
            .transfers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        all.sort_by_key(|t| t.created);
        all
    }

    /// Forget a transfer (after completion or failure).
    pub fn remove(&self, id: &str) {
        self.transfers.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
    }

    /// Drop expired offers that never started *and* abandoned partials.
    ///
    /// `received > 0` used to make a transfer immortal: a peer that streamed one
    /// chunk and vanished kept its registry entry **and** its `.part` file
    /// forever (a slow disk-fill leak). Now an unfinished transfer has a second,
    /// larger deadline, and the partial file is deleted with the entry.
    pub fn expire_stale(&self) -> usize {
        let mut transfers = self.transfers.lock().unwrap_or_else(|e| e.into_inner());
        let before = transfers.len();
        let mut expired: Vec<Transfer> = Vec::new();
        transfers.retain(|_, t| {
            let alive = !Self::transfer_is_expired(t.created.elapsed(), t.received);
            if !alive {
                expired.push(t.clone());
            }
            alive
        });
        for transfer in &expired {
            // Only partial *files* are ours to clean: an outgoing transfer
            // points at a host file the user still owns.
            if transfer.direction == Direction::Incoming {
                let _ = std::fs::remove_file(&transfer.path);
            }
        }
        let dropped = before - transfers.len();
        for transfer in &expired {
            eprintln!(
                "zkd: expired transfer {} ({} B of {} received)",
                transfer.name, transfer.received, transfer.size
            );
        }
        dropped
    }

    /// Is a transfer that has been idle for `idle` and received `received`
    /// bytes abandoned? Pure, so the two deadlines can be tested directly.
    pub(crate) fn transfer_is_expired(idle: Duration, received: u64) -> bool {
        let limit = if received == 0 { OFFER_TTL } else { PARTIAL_TTL };
        idle >= limit
    }

    /// Record received bytes (progress reporting).
    ///
    /// Saturating: `received` is a progress counter, and a peer that somehow
    /// reports more bytes than `u64` can hold must not wrap the counter (an
    /// overflowing `+=` panics in a debug build and aborts a release one —
    /// `panic = "abort"` in the release profile makes that fatal).
    pub fn add_received(&self, id: &str, bytes: u64) {
        if let Some(transfer) = self.transfers.lock().unwrap_or_else(|e| e.into_inner()).get_mut(id) {
            transfer.received = transfer.received.saturating_add(bytes).min(transfer.size.max(transfer.received));
        }
    }

    /// Create accounting for a receive, resuming from what is on disk.
    pub fn accounting(&self, transfer: &Transfer) -> Result<ReceiveAccounting, String> {
        let resume = existing_part_len(&transfer.path);
        ReceiveAccounting::new(transfer.size, &transfer.digest, resume).map_err(|e| e.to_string())
    }

    /// Finish an incoming transfer: verify the digest and move it into place.
    ///
    /// Returns the destination path **and the digest that was verified** while
    /// streaming the file once. Returning the digest matters: the data plane
    /// used to hash the promoted file a second time with
    /// `std::fs::read`, which pulled the whole transfer into RAM (an 8 GiB offer
    /// OOMs the always-on daemon).
    pub fn finish_incoming(&self, id: &str) -> Result<(PathBuf, String), String> {
        let transfer = self
            .get(id)
            .ok_or_else(|| format!("transfer {id} is gone"))?;
        let final_path = transfer
            .final_path
            .clone()
            .ok_or_else(|| "incoming transfer has no destination".to_string())?;

        // Stream the file once: size check + digest without buffering it.
        let mut reader = std::io::BufReader::new(
            std::fs::File::open(&transfer.path).map_err(|e| e.to_string())?,
        );
        let mut seen: u64 = 0;
        let mut hasher = sha2::Sha256::new();
        let mut buffer = vec![0u8; transfer::CHUNK_SIZE];
        use std::io::Read as _;
        use sha2::Digest as _;
        loop {
            let read = reader.read(&mut buffer).map_err(|e| e.to_string())?;
            if read == 0 {
                break;
            }
            seen += read as u64;
            hasher.update(&buffer[..read]);
        }
        if seen != transfer.size {
            let _ = std::fs::remove_file(&transfer.path);
            return Err(format!(
                "size mismatch: {seen} on disk, {} declared",
                transfer.size
            ));
        }
        let digest: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if digest != transfer.digest {
            let _ = std::fs::remove_file(&transfer.path);
            return Err("digest mismatch; discarded partial file".into());
        }
        if final_path.exists() {
            let _ = std::fs::remove_file(&final_path);
        }
        std::fs::rename(&transfer.path, &final_path).map_err(|e| e.to_string())?;
        self.remove(id);
        Ok((final_path, digest))
    }
}

/// Default upload directory: `$XDG_DOWNLOAD_DIR` or `~/Downloads/zypherknot`.
pub fn default_upload_dir() -> PathBuf {
    if let Some(download) = std::env::var_os("XDG_DOWNLOAD_DIR") {
        if !download.is_empty() {
            return PathBuf::from(download).join("zypherknot");
        }
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("Downloads").join("zypherknot")
}

/// SHA-256 of a file, streamed in 64 KiB chunks (never whole-file in RAM).
pub fn hash_file(path: &Path) -> Result<String, String> {
    use std::io::Read as _;
    use sha2::Digest as _;
    let mut reader = std::io::BufReader::new(
        std::fs::File::open(path).map_err(|e| e.to_string())?,
    );
    let mut hasher = sha2::Sha256::new();
    let mut buffer = vec![0u8; transfer::CHUNK_SIZE];
    loop {
        let read = reader.read(&mut buffer).map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Sidecar path for a partially received transfer (`name.ext.part`).
fn part_path(final_path: &Path) -> PathBuf {
    let mut part = final_path.to_path_buf().into_os_string();
    part.push(".part");
    PathBuf::from(part)
}

/// Bytes already present in a `.part` file (resume support).
fn existing_part_len(part: &Path) -> u64 {
    std::fs::metadata(part).map(|m| m.len()).unwrap_or(0)
}

/// Length (hex chars) of a transfer id: 128 bits of entropy.
///
/// The transfer id is the data plane's only credential — the TLS layer does not
/// authenticate peers (`transport::server_config` uses no client auth), so
/// *knowing the id* is what authorises a file channel. 128 bits makes it an
/// unguessable capability handle instead of the old time/pid-derived 64-bit
/// value, which a LAN peer could reconstruct.
pub const TRANSFER_ID_HEX: usize = 32;

/// Fresh transfer id from the OS CSPRNG (see `zk_core::entropy`).
///
/// A collision is astronomically unlikely; `register` still keys by id, and a
/// repeat would simply replace the earlier entry (which the data plane then
/// refuses, because its owner is gone).
pub(crate) fn new_transfer_id() -> String {
    zk_core::entropy::random_hex(TRANSFER_ID_HEX / 2)
}

/// The envelope that opens a data-plane session.
pub fn channel_hello(transfer_id: &str, peer_sends: bool, resume_offset: u64) -> Envelope {
    Envelope {
        msg_id: 0,
        kind: Kind::Request as i32,
        sent_at_ms: crate::services::clipboard::clipip_now_ms(),
        payload: Some(Payload::FileChannelHello(FileChannelHello {
            transfer_id: transfer_id.to_string(),
            peer_sends,
            resume_offset,
        })),
    }
}

/// A chunk envelope.
pub fn chunk(offset: u64, data: Vec<u8>, final_chunk: bool) -> Envelope {
    Envelope {
        msg_id: offset,
        kind: Kind::Event as i32,
        sent_at_ms: crate::services::clipboard::clipip_now_ms(),
        payload: Some(Payload::FileChunk(FileChunk {
            offset,
            data: data.into(),
            r#final: final_chunk,
        })),
    }
}

/// Completion envelope (digest of the whole transfer).
pub fn complete(digest: &str) -> Envelope {
    Envelope {
        msg_id: 0,
        kind: Kind::Response as i32,
        sent_at_ms: crate::services::clipboard::clipip_now_ms(),
        payload: Some(Payload::FileComplete(FileComplete {
            sha256: digest.as_bytes().to_vec().into(),
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_file_matches_one_shot_and_streams() {
        use zk_core::transfer::sha256_hex;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("big.bin");
        // 3.5 x CHUNK_SIZE so the loop must iterate multiple times.
        let data: Vec<u8> = (0..(transfer::CHUNK_SIZE * 3 + 123)).map(|i| (i % 251) as u8).collect();
        std::fs::write(&file, &data).unwrap();
        assert_eq!(hash_file(&file).unwrap(), sha256_hex(&data));
    }

    #[test]
    fn hash_file_reports_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        assert!(hash_file(&dir.path().join("nope")).is_err());
    }

    #[test]
    fn outgoing_offer_hashes_and_reserves() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("photo.png");
        std::fs::write(&file, b"png-bytes").unwrap();
        let service = TransferService::with_upload_dir(dir.path().join("uploads"));
        let transfer = service
            .offer_outgoing(&file, "photo.png", "image/png", "fp")
            .unwrap();
        assert_eq!(transfer.size, 9);
        assert_eq!(transfer.digest, transfer::sha256_hex(b"png-bytes"));
        assert_eq!(transfer.direction, Direction::Outgoing);
        assert_eq!(service.get(&transfer.id).unwrap().name, "photo.png");
        assert_eq!(service.list().len(), 1);
    }

    #[test]
    fn incoming_offer_rejects_oversize_declarations() {
        let dir = tempfile::tempdir().unwrap();
        let service = TransferService::with_upload_dir(dir.path().join("uploads"));
        let err = service
            .offer_incoming(
                "huge.bin",
                "application/octet-stream",
                transfer::MAX_TRANSFER_BYTES + 1,
                &transfer::sha256_hex(&[0u8; 8]),
                "fp",
            )
            .unwrap_err();
        assert!(err.contains("transfer cap"), "got: {err}");
    }

    #[test]
    fn incoming_offer_sanitizes_and_targets_upload_dir() {
        let dir = tempfile::tempdir().unwrap();
        let service = TransferService::with_upload_dir(dir.path().join("uploads"));
        let transfer = service
            .offer_incoming("../../evil.png", "image/png", 4, &transfer::sha256_hex(b"abcd"), "fp")
            .unwrap();
        assert_eq!(transfer.name, "evil.png");
        assert_eq!(
            transfer.final_path,
            Some(dir.path().join("uploads/evil.png"))
        );
        assert!(transfer.path.ends_with("evil.png.part"));
    }

    #[test]
    fn incoming_offer_avoids_collisions() {
        let dir = tempfile::tempdir().unwrap();
        let uploads = dir.path().join("uploads");
        std::fs::create_dir_all(&uploads).unwrap();
        std::fs::write(uploads.join("a.txt"), b"1").unwrap();
        let service = TransferService::with_upload_dir(&uploads);
        let transfer = service
            .offer_incoming("a.txt", "text/plain", 1, &transfer::sha256_hex(b"1"), "fp")
            .unwrap();
        assert_eq!(transfer.final_path, Some(uploads.join("a (2).txt")));
    }

    #[test]
    fn finish_incoming_verifies_and_moves() {
        let dir = tempfile::tempdir().unwrap();
        let service = TransferService::with_upload_dir(dir.path().join("uploads"));
        let data = b"transfer-me".to_vec();
        let digest = transfer::sha256_hex(&data);
        let transfer = service
            .offer_incoming("result.bin", "application/octet-stream", data.len() as u64, &digest, "fp")
            .unwrap();
        std::fs::write(&transfer.path, &data).unwrap();
        let (final_path, verified) = service.finish_incoming(&transfer.id).unwrap();
        assert_eq!(std::fs::read(&final_path).unwrap(), data);
        // The digest comes back with the path, so the caller never has to read
        // the whole file a second time (the old `std::fs::read(&final_path)`).
        assert_eq!(verified, digest);
        assert!(!transfer.path.exists(), "the .part sidecar is consumed");
        assert!(service.get(&transfer.id).is_none(), "transfer is retired");
    }

    #[test]
    fn finish_incoming_rejects_a_corrupt_transfer() {
        let dir = tempfile::tempdir().unwrap();
        let service = TransferService::with_upload_dir(dir.path().join("uploads"));
        let digest = transfer::sha256_hex(b"expected");
        let transfer = service
            .offer_incoming("bad.bin", "application/octet-stream", 8, &digest, "fp")
            .unwrap();
        std::fs::write(&transfer.path, b"corrupt!").unwrap();
        let err = service.finish_incoming(&transfer.id).unwrap_err();
        assert!(err.contains("digest mismatch"), "got: {err}");
        assert!(!transfer.path.exists(), "partial file discarded");
    }

    #[test]
    fn resume_uses_the_part_file() {
        let dir = tempfile::tempdir().unwrap();
        let service = TransferService::with_upload_dir(dir.path().join("uploads"));
        let data = vec![1u8; 100];
        let digest = transfer::sha256_hex(&data);
        let transfer = service
            .offer_incoming("resume.bin", "application/octet-stream", 100, &digest, "fp")
            .unwrap();
        // 40 bytes already on disk from an interrupted attempt.
        std::fs::write(&transfer.path, &data[..40]).unwrap();
        let mut accounting = service.accounting(&transfer).unwrap();
        assert_eq!(accounting.received(), 40, "resume starts from the .part file");
        // The remainder then completes it.
        accounting.push(40, &data[40..]).unwrap();
        assert!(accounting.is_complete());
    }

    /// The pure rule behind `expire_stale` (no sleeping in tests).
    #[test]
    fn the_two_deadlines_are_distinct() {
        let twenty_minutes = Duration::from_secs(20 * 60);
        // Nothing received yet: the short offer deadline.
        assert!(!TransferService::transfer_is_expired(Duration::ZERO, 0));
        assert!(!TransferService::transfer_is_expired(OFFER_TTL - Duration::from_secs(1), 0));
        assert!(TransferService::transfer_is_expired(OFFER_TTL, 0));
        // Something received: the longer partial deadline (resume is legit).
        assert!(!TransferService::transfer_is_expired(twenty_minutes, 64));
        assert!(TransferService::transfer_is_expired(PARTIAL_TTL, 64));
        assert!(PARTIAL_TTL > OFFER_TTL, "a stalled upload gets more rope");
    }

    /// The leak this fixes: a partial transfer used to be immortal, so its
    /// registry entry and its `.part` file were never reclaimed.
    #[test]
    fn abandoned_partials_are_expired_with_their_part_file() {
        let dir = tempfile::tempdir().unwrap();
        let service = TransferService::with_upload_dir(dir.path().join("uploads"));
        let data = vec![0u8; 64];
        let digest = transfer::sha256_hex(&data);
        let transfer = service
            .offer_incoming("stalled.bin", "application/octet-stream", data.len() as u64, &digest, "fp")
            .unwrap();
        std::fs::write(&transfer.path, &data).unwrap();
        service.add_received(&transfer.id, 64);
        assert_eq!(service.list().len(), 1);

        // Inside the partial window nothing is dropped (resume is legitimate).
        assert_eq!(service.expire_stale(), 0, "a fresh partial must survive");
        assert!(service.get(&transfer.id).is_some());
        assert!(transfer.path.exists(), "the .part file is kept for resume");

        // Age the entry past PARTIAL_TTL (the registry is private to this
        // module, so no sleep is needed).
        {
            let mut transfers = service.transfers.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = transfers.get_mut(&transfer.id) {
                entry.created = Instant::now() - PARTIAL_TTL - Duration::from_secs(1);
            }
        }
        assert_eq!(service.expire_stale(), 1, "an abandoned partial is reclaimed");
        assert!(service.get(&transfer.id).is_none());
        assert!(!transfer.path.exists(), "the .part file is deleted too");
    }

    /// An outgoing transfer points at a *host* file: expiring it must never
    /// delete the user's file.
    #[test]
    fn expiring_an_outgoing_offer_keeps_the_host_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("photo.png");
        std::fs::write(&file, b"png").unwrap();
        let service = TransferService::with_upload_dir(dir.path().join("uploads"));
        let transfer = service
            .offer_outgoing(&file, "photo.png", "image/png", "fp")
            .unwrap();
        {
            let mut transfers = service.transfers.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = transfers.get_mut(&transfer.id) {
                entry.created = Instant::now() - OFFER_TTL - Duration::from_secs(1);
            }
        }
        assert_eq!(service.expire_stale(), 1);
        assert!(file.exists(), "the user's file is not ours to delete");
        assert!(service.get(&transfer.id).is_none());
    }

    #[test]
    fn add_received_saturates_instead_of_overflowing() {
        let dir = tempfile::tempdir().unwrap();
        let service = TransferService::with_upload_dir(dir.path().join("uploads"));
        let mut transfer = service
            .offer_incoming("p.bin", "application/octet-stream", 100, &transfer::sha256_hex(&[0u8; 100]), "fp")
            .unwrap();
        service.add_received(&transfer.id, u64::MAX);
        service.add_received(&transfer.id, u64::MAX);
        transfer = service.get(&transfer.id).unwrap();
        // Saturated (and clamped to the declared size), not wrapped.
        assert_eq!(transfer.received, 100, "a saturating counter stays in range");
        assert_eq!(transfer.percent(), 100, "progress stays inside 0..=100");
    }

    #[test]
    fn percent_treats_a_zero_size_transfer_as_done() {
        let dir = tempfile::tempdir().unwrap();
        let service = TransferService::with_upload_dir(dir.path().join("uploads"));
        let transfer = service
            .offer_incoming("empty.bin", "application/octet-stream", 0, &transfer::sha256_hex(b""), "fp")
            .unwrap();
        assert_eq!(transfer.percent(), 100, "0 of 0 bytes is complete, not a panic");
    }

    #[test]
    fn transfer_ids_are_long_and_random() {
        let ids: Vec<String> = (0..32).map(|_| new_transfer_id()).collect();
        for id in &ids {
            assert_eq!(id.len(), TRANSFER_ID_HEX);
        }
        let unique: std::collections::HashSet<&String> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len());
    }

    #[test]
    fn transfers_report_progress() {
        let dir = tempfile::tempdir().unwrap();
        let service = TransferService::with_upload_dir(dir.path().join("uploads"));
        let mut transfer = service
            .offer_incoming("p.bin", "application/octet-stream", 100, &transfer::sha256_hex(&[0u8; 100]), "fp")
            .unwrap();
        service.add_received(&transfer.id, 25);
        transfer = service.get(&transfer.id).unwrap();
        assert_eq!(transfer.percent(), 25);
    }
}
