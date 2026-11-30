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

use std::sync::Arc;

use zk_core::protocol::{FileChannelHello, FileChunk, Payload};
use zk_core::transfer::{self as xfer, CHUNK_SIZE};
use zk_core::transport::{server_config, ControlStream};

use crate::services::transfer::{chunk, complete, Direction, Transfer, TransferService};

/// Shared state for the data plane.
#[derive(Clone)]
pub struct DataListenerState {
    /// Host identity (TLS config).
    pub identity: Arc<zk_core::identity::Identity>,
    /// Transfer registry.
    pub transfers: Arc<TransferService>,
    /// Data-plane listen port.
    pub port: u16,
}

/// Accept loop for the data plane.
pub async fn run(state: DataListenerState) -> std::io::Result<()> {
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

    if hello.peer_sends {
        receive(&mut stream, &hello, &transfer, state).await
    } else {
        let done = serve(&mut stream, &hello, &transfer).await?;
        state.transfers.remove(&done);
        Ok(())
    }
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
    let final_path = state.transfers.finish_incoming(&transfer.id)?;
    let digest = xfer::sha256_hex(&std::fs::read(&final_path)?);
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
        state_progress(transfer);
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
                if got != transfer.digest {
                    return Err(format!(
                        "peer computed a different digest: {} vs {}",
                        got, transfer.digest
                    )
                    .into());
                }
                eprintln!("zkd: sent {} ({} B), verified by peer", transfer.name, transfer.size);
                Ok(transfer.id.clone())
            }
            Some(other) => Err(format!("unexpected reply: {other:?}").into()),
            None => Err("peer closed before verifying".into()),
        },
        None => Err("peer closed before verifying".into()),
    }
}

/// Progress line for logs (throttled by the caller's chunk cadence).
fn state_progress(_transfer: &Transfer) {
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
    #[test]
    fn data_port_is_separate_from_control() {
        assert_ne!(
            zk_core::discovery::DEFAULT_DATA_PORT,
            zk_core::discovery::DEFAULT_CONTROL_PORT
        );
    }
}
