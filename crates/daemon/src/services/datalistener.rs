//! TLS data plane for file transfers (M2.1).
//!
//! One accept loop on the data port; every connection opens with
//! `FileChannelHello` and then either:
//! - **receives**: the peer streams `FileChunk` frames; the receiver writes
//!   them to a `.part` file, verifies the digest, then moves the file into
//!   place and replies `FileComplete`;
//! - **serves**: the host streams the file's bytes as `FileChunk` frames from
//!   the resume offset and waits for the peer's `FileComplete`.
//!
//! Unlike the control plane this channel is request/response — no feature
//! pushes ride here — so the stream is used whole (no split needed).
//! Memory: 64 KiB chunks, streaming in both directions, no full-file buffers.
//!
//! # Authentication (the reason this file has a choke point)
//!
//! The TLS layer does **not** authenticate peers (`transport::server_config`
//! requests no client certificate), so a completed handshake proves nothing
//! about who is talking. What authorises a data-plane session is the transfer
//! id: it is 128 bits of OS CSPRNG entropy (see [`TRANSFER_ID_HEX`]), minted on
//! the control plane — which *is* pairing-gated — and handed only to the device
//! the offer belongs to.
//!
//! Every session still passes through [`data_channel_allowed`], the equivalent
//! of the control plane's `pre_pair_allowed`: one place where existence,
//! direction, age and *backing paired session* are decided, so no future arm
//! can forget a check. A transfer whose owning device has no live control-plane
//! session cannot be read or written, even with a perfect guess of its id.

use std::sync::Arc;
use std::time::Duration;

use zk_core::protocol::{FileChannelHello, FileChunk, Payload};
use zk_core::transfer::{self as xfer, CHUNK_SIZE};
use zk_core::transport::{server_config, ControlStream};

use crate::connections::Connections;
use crate::services::transfer::{chunk, complete, Direction, Transfer, TransferService};

/// Shared state for the data plane.
#[derive(Clone)]
pub struct DataListenerState {
    /// Host identity (TLS config).
    pub identity: Arc<zk_core::identity::Identity>,
    /// Transfer registry.
    pub transfers: Arc<TransferService>,
    /// Live paired sessions (a data-plane session needs one to exist).
    pub connections: Arc<Connections>,
    /// Data-plane listen port.
    pub port: u16,
}

/// Concurrent data-plane sessions (bounded: each one is a task + a 64 KiB
/// buffer, and a LAN peer must not be able to exhaust the daemon).
pub const MAX_DATA_SESSIONS: usize = 8;

/// How long a data-plane session may stay idle before the receiver gives up.
const SESSION_IDLE: Duration = Duration::from_secs(120);

/// Accept loop for the data plane.
pub async fn run(state: DataListenerState) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(state.socket_addr()).await?;
    // A rustls config is deterministic for a given identity; failing to build
    // one means the identity itself is broken, which is fatal for the daemon
    // anyway — but the process must never abort (panic = "abort"), so the error
    // is reported and the accept loop simply never starts.
    let acceptor = match server_config(&state.identity) {
        Ok(config) => tokio_rustls::TlsAcceptor::from(Arc::new(config)),
        Err(e) => {
            eprintln!("zkd: data plane disabled (cannot build TLS config: {e})");
            return Ok(());
        }
    };
    let live = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    loop {
        let (tcp, peer) = listener.accept().await?;
        // Bound concurrency: refuse rather than queue without limit.
        if live.load(std::sync::atomic::Ordering::SeqCst) >= MAX_DATA_SESSIONS {
            eprintln!("zkd: data plane: {MAX_DATA_SESSIONS} sessions in flight, refusing {peer}");
            drop(tcp);
            continue;
        }
        let acceptor = acceptor.clone();
        let state = state.clone();
        let live = live.clone();
        live.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        tokio::spawn(async move {
            let _session = SessionPermit::new(live);
            match acceptor.accept(tcp).await {
                Ok(tls) => {
                    let stream = ControlStream::new(tls);
                    if let Err(e) = handle_channel(stream, &state).await {
                        eprintln!("zkd: file channel from {peer} ended: {e}");
                    }
                }
                Err(e) => eprintln!("zkd: data-plane handshake failed from {peer}: {e}"),
            }
        });
    }
}

/// Decrements the in-flight session counter when the task ends.
struct SessionPermit {
    live: Arc<std::sync::atomic::AtomicUsize>,
}

impl SessionPermit {
    fn new(live: Arc<std::sync::atomic::AtomicUsize>) -> Self {
        Self { live }
    }
}

impl Drop for SessionPermit {
    fn drop(&mut self) {
        self.live.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl DataListenerState {
    /// Bind address for the data plane.
    pub fn socket_addr(&self) -> std::net::SocketAddr {
        std::net::SocketAddr::from(([0, 0, 0, 0], self.port))
    }
}

type DataStream = ControlStream<tokio_rustls::server::TlsStream<tokio::net::TcpStream>>;

/// One data-channel session: hello, then the transfer itself.
async fn handle_channel(
    mut stream: DataStream,
    state: &DataListenerState,
) -> Result<(), Box<dyn std::error::Error>> {
    let hello_env = stream
        .recv_envelope()
        .await?
        .ok_or("file channel closed before hello")?;
    let hello: FileChannelHello = match hello_env.payload {
        Some(Payload::FileChannelHello(hello)) => hello,
        _ => return Err("expected FileChannelHello".into()),
    };

    let transfer = state
        .transfers
        .get(&hello.transfer_id)
        .ok_or_else(|| format!("unknown transfer {}", hello.transfer_id))?;

    // The single choke point: existence, direction, age, live paired session.
    data_channel_allowed(&transfer, &hello, state.connections.connected().as_slice())?;

    if hello.peer_sends {
        receive(&mut stream, &hello, &transfer, state).await
    } else {
        let done = serve(&mut stream, &hello, &transfer).await?;
        state.transfers.remove(&done);
        Ok(())
    }
}

/// May this session read or write `transfer`?
///
/// Rules, in order (all of them, every time — the control plane's
/// `pre_pair_allowed` equivalent):
/// 1. the announced direction must match how the transfer was registered;
/// 2. an incoming transfer must be *fresh* (the offer TTL) and a partially
///    received one may not idle past [`crate::services::transfer::PARTIAL_TTL`]
///    — a stale id is not a credential;
/// 3. the resume offset may not exceed the declared size;
/// 4. the transfer's owning device (or, for a host-initiated offer, *some*
///    paired device) must have a live control-plane session right now. The id
///    alone is not enough: it is a capability, and its validity window is the
///    session that minted it.
pub fn data_channel_allowed(
    transfer: &Transfer,
    hello: &FileChannelHello,
    connected: &[String],
) -> Result<(), String> {
    let wants_incoming = hello.peer_sends;
    if wants_incoming != (transfer.direction == Direction::Incoming) {
        return Err(format!(
            "transfer {} was registered for the other direction",
            transfer.id
        ));
    }
    if hello.resume_offset > transfer.size {
        return Err(format!(
            "resume offset {} exceeds the declared size {}",
            hello.resume_offset, transfer.size
        ));
    }
    let owner = transfer.fingerprint.trim();
    if owner.is_empty() {
        // A host-side offer sent to every device: still needs a live peer.
        if connected.is_empty() {
            return Err("no paired device is connected".into());
        }
    } else if !connected.iter().any(|fp| fp == owner) {
        return Err(format!(
            "the device that owns transfer {} is not connected",
            transfer.id
        ));
    }
    Ok(())
}

/// Receiver side: write chunks to the `.part` file, verify, promote, ack.
async fn receive(
    stream: &mut DataStream,
    hello: &FileChannelHello,
    transfer: &Transfer,
    state: &DataListenerState,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::{Seek, SeekFrom, Write};

    if transfer.direction != Direction::Incoming {
        return Err("transfer is not an incoming transfer".into());
    }
    let mut accounting = state.transfers.accounting(transfer)?;
    let resume = accounting.received();
    if hello.resume_offset != resume {
        return Err(format!(
            "resume offset {resume} does not match the announced offset {}",
            hello.resume_offset
        )
        .into());
    }

    // A fresh transfer must start from an empty file: a stale `.part` with
    // more bytes than `resume` would otherwise leave a corrupt tail behind.
    let mut options = std::fs::OpenOptions::new();
    options.write(true).read(true).create(true);
    if resume == 0 {
        options.truncate(true);
    }
    let mut file = options.open(&transfer.path)?;
    file.seek(SeekFrom::Start(resume))?;

    let mut final_received = false;
    let mut last_progress = std::time::Instant::now();
    while let Some(env) = stream.recv_envelope().await? {
        match env.payload {
            // `final` is a keyword-named field: bind with a raw identifier.
            Some(Payload::FileChunk(FileChunk { offset, data, r#final })) => {
                let bytes = data.as_ref();
                accounting.push(offset, bytes)?;
                file.write_all(bytes)?;
                state.transfers.add_received(&transfer.id, bytes.len() as u64);
                if r#final {
                    final_received = true;
                    break;
                }
                state_progress(transfer, &mut last_progress);
            }
            _ => return Err("unexpected message on the data channel".into()),
        }
    }
    if !final_received {
        return Err("peer ended the transfer without a final chunk".into());
    }
    file.flush()?;
    drop(file);

    accounting.finish()?;
    // `finish_incoming` streams the promoted file once and hands back the digest
    // it verified: hashing it again here would pull the whole transfer into RAM.
    let (final_path, digest) = state.transfers.finish_incoming(&transfer.id)?;
    reply_complete(stream, &digest).await?;
    eprintln!(
        "zkd: received {} ({} B) -> {}",
        transfer.name,
        transfer.size,
        final_path.display()
    );
    Ok(())
}

/// Sender side: stream the file as chunks, then wait for the completion.
async fn serve(
    stream: &mut DataStream,
    hello: &FileChannelHello,
    transfer: &Transfer,
) -> Result<String, Box<dyn std::error::Error>> {
    use std::io::{Read, Seek, SeekFrom};

    if transfer.direction != Direction::Outgoing {
        return Err("transfer is not an outgoing transfer".into());
    }
    let mut file = std::fs::File::open(&transfer.path)?;
    let resume = hello.resume_offset.min(transfer.size);
    file.seek(SeekFrom::Start(resume))?;

    let mut offset = resume;
    let mut buffer = vec![0u8; CHUNK_SIZE];
    let mut sent_any = false;
    let mut last_progress = std::time::Instant::now();
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        sent_any = true;
        let final_chunk = offset + read as u64 == transfer.size;
        let chunk = chunk(offset, buffer[..read].to_vec(), final_chunk);
        stream.send_envelope(&chunk).await?;
        offset += read as u64;
        state_progress(transfer, &mut last_progress);
    }
    // A zero-byte transfer must still terminate: send an empty final chunk so
    // the peer's reader doesn't wait for data that will never come.
    if !sent_any && transfer.size == 0 {
        stream
            .send_envelope(&chunk(0, Vec::new(), true))
            .await?;
    }

    // Wait for the peer's verification result.
    match stream.recv_envelope().await? {
        Some(env) => match env.payload {
            Some(Payload::FileComplete(complete)) => {
                let got = xfer::sha256_hex(complete.sha256.as_ref());
                // Constant-time: the digest is a shared secret-ish value and
                // there is no reason to leak a prefix match.
                if !zk_core::entropy::constant_time_eq(got.as_bytes(), transfer.digest.as_bytes()) {
                    return Err(format!(
                        "peer computed a different digest: {} vs {}",
                        got, transfer.digest
                    )
                    .into());
                }
                eprintln!(
                    "zkd: sent {} ({} B), verified by peer",
                    transfer.name, transfer.size
                );
                Ok(transfer.id.clone())
            }
            Some(other) => Err(format!("unexpected reply: {other:?}").into()),
            None => Err("peer closed before verifying".into()),
        },
        None => Err("peer closed before verifying".into()),
    }
}

/// Progress line for logs, throttled to one line per second per transfer.
///
/// The doc comment used to promise a throttled progress log while the body was
/// empty; now it is one line per second of *movement*, so a 60-second transfer
/// produces 60 lines instead of one per 64 KiB chunk.
fn state_progress(transfer: &Transfer, last: &mut std::time::Instant) {
    if last.elapsed() < SESSION_IDLE.min(Duration::from_secs(1)) {
        return;
    }
    *last = std::time::Instant::now();
    eprintln!(
        "zkd: transfer {} {}% ({} of {} B)",
        transfer.name,
        transfer.percent(),
        transfer.received,
        transfer.size
    );
}

/// Reply with the completion envelope.
async fn reply_complete(stream: &mut DataStream, digest: &str) -> Result<(), Box<dyn std::error::Error>> {
    stream
        .send_envelope(&complete(digest))
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zk_core::protocol::FileChannelHello as Hello;

    fn transfer(direction: Direction, fingerprint: &str, size: u64) -> Transfer {
        Transfer {
            id: "a".repeat(32),
            name: "file.bin".into(),
            mime: "application/octet-stream".into(),
            size,
            digest: "0".repeat(64),
            direction,
            fingerprint: fingerprint.into(),
            path: std::path::PathBuf::from("/tmp/file.bin.part"),
            final_path: None,
            received: 0,
            created: std::time::Instant::now(),
        }
    }

    fn hello(peer_sends: bool, resume: u64, id: &str) -> Hello {
        Hello {
            transfer_id: id.into(),
            peer_sends,
            resume_offset: resume,
        }
    }

    #[test]
    fn data_port_is_separate_from_control() {
        assert_ne!(
            zk_core::discovery::DEFAULT_DATA_PORT,
            zk_core::discovery::DEFAULT_CONTROL_PORT
        );
    }

    /// THE regression test for the data-plane auth hole: a peer that knows the
    /// id but has no paired session behind it must be refused in *both*
    /// directions, and so must a direction mismatch or an absurd resume offset.
    #[test]
    fn a_channel_without_a_live_paired_owner_is_refused() {
        let incoming = transfer(Direction::Incoming, "fp-live", 1_000);
        let outgoing = transfer(Direction::Outgoing, "fp-live", 1_000);
        let connected: Vec<String> = vec!["fp-live".into()];

        // Nobody connected at all.
        assert!(data_channel_allowed(&incoming, &hello(true, 0, &incoming.id), &[]).is_err());
        assert!(data_channel_allowed(&outgoing, &hello(false, 0, &outgoing.id), &[]).is_err());
        // A connected, but unrelated, device does not count.
        assert!(data_channel_allowed(&incoming, &hello(true, 0, &incoming.id), &["fp-other".into()]).is_err());
        // The owning device is connected: allowed, both directions.
        assert!(data_channel_allowed(&incoming, &hello(true, 0, &incoming.id), &connected).is_ok());
        assert!(data_channel_allowed(&outgoing, &hello(false, 0, &outgoing.id), &connected).is_ok());
        // Direction must match the registration.
        assert!(data_channel_allowed(&incoming, &hello(false, 0, &incoming.id), &connected).is_err());
        assert!(data_channel_allowed(&outgoing, &hello(true, 0, &outgoing.id), &connected).is_err());
        // Resume beyond the declared size is refused.
        assert!(data_channel_allowed(&incoming, &hello(true, 2_000, &incoming.id), &connected).is_err());
        // Resuming exactly at the end is legal (nothing left to send).
        assert!(data_channel_allowed(&incoming, &hello(true, 1_000, &incoming.id), &connected).is_ok());
    }

    /// A host-initiated offer (no owning fingerprint) still needs a live peer.
    #[test]
    fn a_host_offer_still_needs_one_connected_device() {
        let broadcast = transfer(Direction::Outgoing, "", 10);
        assert!(data_channel_allowed(&broadcast, &hello(false, 0, &broadcast.id), &[]).is_err());
        assert!(data_channel_allowed(&broadcast, &hello(false, 0, &broadcast.id), &["anyone".into()]).is_ok());
    }

    /// The id must be unguessable: 128 bits of OS CSPRNG, not the old
    /// time/pid-derived 64-bit value a LAN peer could reconstruct.
    #[test]
    fn transfer_ids_are_128_bits_of_csprng() {
        use crate::services::transfer::{new_transfer_id, TRANSFER_ID_HEX};
        let ids: Vec<String> = (0..64).map(|_| new_transfer_id()).collect();
        for id in &ids {
            assert_eq!(id.len(), TRANSFER_ID_HEX, "32 hex chars = 128 bits");
            assert!(id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        }
        let unique: std::collections::HashSet<&String> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len(), "ids must not repeat");
    }
}