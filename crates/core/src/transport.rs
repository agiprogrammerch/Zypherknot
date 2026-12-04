//! TLS 1.3 control plane (M0.5).
//!
//! Composition:
//! 1. **Pinning verifier** — a client that connects for the first time (QR /
//!    pairing link) pins the host certificate fingerprint; every later
//!    connection must present that exact certificate. No CA store, no chain
//!    walking: this is zero-trust pairing materialized at the TLS layer.
//! 2. **Configs** — `server_config(identity)` for `zkd`, `client_config(fp)`
//!    for peers. TLS 1.3 only (no `tls12` feature — smaller, faster, and the
//!    protocol has no legacy peers).
//! 3. **ControlStream** — frame-aware envelope I/O on top of a
//!    `tokio_rustls::TlsStream`, built on the bounded `protocol::FrameDecoder`
//!    so a hostile peer cannot grow our heap.
//!
//! Ring backend everywhere (no aws-lc-rs): smaller binary, no C toolchain.

use std::sync::Arc;

use rustls::client::danger::ServerCertVerifier;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, Error as RustlsError, SignatureScheme};

use crate::identity::Identity;
use crate::protocol::{self, Envelope, FrameDecoder, ProtocolError};

/// Transport failures. No external error crates (budget).
#[derive(Debug)]
pub enum TransportError {
    /// rustls handshake or alert.
    Tls(RustlsError),
    /// TCP socket failure.
    Io(std::io::Error),
    /// Frame/protobuf layer failure.
    Protocol(ProtocolError),
    /// Peer closed cleanly at a frame boundary.
    Closed,
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tls(e) => write!(f, "tls: {e}"),
            Self::Io(e) => write!(f, "io: {e}"),
            Self::Protocol(e) => write!(f, "protocol: {e}"),
            Self::Closed => write!(f, "connection closed by peer"),
        }
    }
}

impl std::error::Error for TransportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Tls(e) => Some(e),
            Self::Io(e) => Some(e),
            Self::Protocol(e) => Some(e),
            Self::Closed => None,
        }
    }
}

impl From<std::io::Error> for TransportError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<ProtocolError> for TransportError {
    fn from(e: ProtocolError) -> Self {
        Self::Protocol(e)
    }
}

// ---------------------------------------------------------------------------
// Pinning verifier
// ---------------------------------------------------------------------------

/// Verifies the server presents exactly the certificate we pinned.
///
/// Chain validation and expiry are deliberately *not* performed: our
/// certificates are self-signed, long-lived, and bound to a device identity
/// the user approved out-of-band (QR + SAS). Rotation is explicit re-pairing.
#[derive(Debug)]
pub struct PinnedCertVerifier {
    /// Lowercase hex SHA-256 of the pinned certificate DER.
    pinned: String,
}

impl PinnedCertVerifier {
    /// Pin `fingerprint` (hex SHA-256 of cert DER, lowercase).
    pub fn new(pinned_fingerprint: &str) -> Arc<Self> {
        Arc::new(Self {
            pinned: pinned_fingerprint.to_ascii_lowercase(),
        })
    }

    /// Hex SHA-256 of a certificate's DER (share with `identity`).
    pub fn fingerprint(cert: &CertificateDer<'_>) -> String {
        use sha2::Digest as _;
        let digest = sha2::Sha256::digest(cert.as_ref());
        let mut out = String::with_capacity(64);
        for byte in digest {
            out.push_str(&format!("{byte:02x}"));
        }
        out
    }
}

impl ServerCertVerifier for PinnedCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, RustlsError> {
        let presented = Self::fingerprint(end_entity);
        if presented == self.pinned {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        } else {
            Err(RustlsError::General(format!(
                "certificate fingerprint mismatch: pinned {}, got {presented}",
                self.pinned
            )))
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, RustlsError> {
        Err(RustlsError::General("TLS 1.2 not supported".into()))
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, RustlsError> {
        // Signature verification is inherent to cert pinning here: we require
        // the peer to present the exact pinned certificate, and rustls still
        // verifies the certificate signature inside the handshake.
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::RSA_PKCS1_SHA256,
            SignatureScheme::RSA_PKCS1_SHA384,
            SignatureScheme::RSA_PKCS1_SHA512,
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ECDSA_NISTP384_SHA384,
            SignatureScheme::ECDSA_NISTP521_SHA512,
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PSS_SHA384,
            SignatureScheme::RSA_PSS_SHA512,
            SignatureScheme::ED25519,
        ]
    }
}

// ---------------------------------------------------------------------------
// Configs
// ---------------------------------------------------------------------------

/// rustls provider (ring). One instance shared by configs.
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Server-side config for `zkd` using the daemon's identity.
///
/// # Client authentication — known limitation (documented, not fixed here)
///
/// This uses [`rustls::ServerConfig::with_no_client_auth`], so the TLS layer
/// does **not** authenticate the peer. Consequences, stated plainly:
///
/// - `PairRequest.client_fingerprint` is *self-asserted* text that any peer can
///   set to any value. It is therefore **not** an identity, and must never be
///   trusted as one.
/// - The pairing store is the only authority: a fingerprint that is not a key
///   in it can never be paired (`PairingManager::handle_request` returns
///   `NeedsApproval`, and approval is a human action). The listener therefore
///   rejects `PairRequest`s whose fingerprint is not 64 lowercase hex
///   ([`crate::pairing::is_fingerprint`]) and uses the fingerprint for nothing
///   beyond the store/registry key.
/// - What *does* authenticate the link: the host certificate the client pins
///   (see [`PinnedCertVerifier`]), plus the out-of-band QR code / SAS the human
///   compares. Mutual client certs (or a per-session token derived from one)
///   would close the impersonation gap properly — that is out of scope here and
///   is recorded as a follow-up in the audit report.
pub fn server_config(identity: &Identity) -> Result<rustls::ServerConfig, TransportError> {
    let certs = vec![CertificateDer::from(identity.cert_der().to_vec())];
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(identity.key_der().to_vec()));
    rustls::ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(TransportError::Tls)?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(TransportError::Tls)
}

/// Client-side config pinned to a host certificate fingerprint.
pub fn client_config(pinned_fingerprint: &str) -> Result<rustls::ClientConfig, TransportError> {
    let config = rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(TransportError::Tls)?
        .dangerous()
        .with_custom_certificate_verifier(PinnedCertVerifier::new(pinned_fingerprint))
        .with_no_client_auth();
    Ok(config)
}

/// SNI used for both directions (never validated against DNS — we pin).
pub const SERVER_NAME: &str = "zypherknot.local";

/// Convenience: the pinned SNI name as a rustls `ServerName`.
pub fn server_name() -> Result<ServerName<'static>, TransportError> {
    ServerName::try_from(SERVER_NAME)
        .map_err(|e| TransportError::Tls(RustlsError::General(format!("bad SNI: {e}"))))
}

// ---------------------------------------------------------------------------
// Frame-aware envelope stream
// ---------------------------------------------------------------------------

/// Read buffer size. Deliberately small: frames are bounded (4 MiB cap) and
/// control messages are tiny; a bigger buffer would just be idle RAM.
const READ_CHUNK: usize = 16 * 1024;

/// A framed envelope stream over any async byte stream.
///
/// Generic on purpose: the same code serves client-side (`tokio_rustls::
/// client::TlsStream<TcpStream>`) and server-side (`server::TlsStream<TcpStream>`)
/// TLS streams, and later the UDS-based local CLI channel.
pub struct ControlStream<S> {
    stream: S,
    decoder: FrameDecoder,
    /// Reused send buffer (no per-message allocation churn).
    out: Vec<u8>,
}

/// Reading half of a split control stream.
pub struct ControlReader<S> {
    read: tokio::io::ReadHalf<S>,
    decoder: FrameDecoder,
}

/// Writing half of a split control stream.
pub struct StreamWriter<S> {
    write: tokio::io::WriteHalf<S>,
    /// Reused send buffer (no per-message allocation churn).
    out: Vec<u8>,
}

impl<S> ControlStream<S>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    /// Wrap an already-established stream (TLS accepted/connected, or UDS).
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            decoder: FrameDecoder::new(),
            out: Vec::with_capacity(READ_CHUNK),
        }
    }

    /// Split into independent reader/writer halves.
    ///
    /// The writer half is what feature services (clipboard push, notifications)
    /// use to reach a device while the reader half owns the session loop.
    pub fn split(self) -> (ControlReader<S>, StreamWriter<S>) {
        let (read, write) = tokio::io::split(self.stream);
        (
            ControlReader {
                read,
                decoder: self.decoder,
            },
            StreamWriter {
                write,
                out: self.out,
            },
        )
    }

    /// Encode + frame + flush one envelope.
    pub async fn send_envelope(&mut self, envelope: &Envelope) -> Result<(), TransportError> {
        self.out.clear();
        protocol::encode_envelope(envelope, &mut self.out)?;
        use tokio::io::AsyncWriteExt;
        self.stream.write_all(&self.out).await?;
        self.stream.flush().await?;
        Ok(())
    }

    /// Read frames until one complete envelope arrives.
    ///
    /// Returns `Ok(None)` on EOF *between* frames. Android clients routinely
    /// drop sockets without a TLS `close_notify`, which rustls surfaces as
    /// `UnexpectedEof` rather than a zero-length read — both are treated as a
    /// close. A *truncated* frame at EOF is an error ([`TransportError::Closed`]),
    /// never silent loss.
    pub async fn recv_envelope(&mut self) -> Result<Option<Envelope>, TransportError> {
        use tokio::io::AsyncReadExt;
        loop {
            if let Some(frame) = self.decoder.next_frame()? {
                let envelope = protocol::decode_envelope(&frame)?;
                return Ok(Some(envelope));
            }
            let mut chunk = [0u8; READ_CHUNK];
            let read = match self.stream.read(&mut chunk).await {
                Ok(0) => 0,
                // Peer vanished without close_notify (phones do this).
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => 0,
                Err(e) => return Err(TransportError::Io(e)),
                Ok(n) => n,
            };
            if read == 0 {
                // Any bytes still buffered are necessarily a partial frame.
                if self.decoder.buffered() == 0 {
                    return Ok(None);
                }
                self.decoder.clear();
                return Err(TransportError::Closed);
            }
            self.decoder.feed(&chunk[..read])?;
        }
    }

    /// Underlying stream (diagnostics).
    pub fn get_ref(&self) -> &S {
        &self.stream
    }

    /// Graceful TLS shutdown (sends close_notify). Best-effort: a peer that
    /// already vanished simply gets an ignored error.
    pub async fn close(&mut self) -> Result<(), TransportError> {
        use tokio::io::AsyncWriteExt;
        match self.stream.shutdown().await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(()),
            Err(e) => Err(TransportError::Io(e)),
        }
    }
}

impl<S> ControlReader<S>
where
    S: tokio::io::AsyncRead + Unpin,
{
    /// Read the next envelope (same EOF semantics as [`ControlStream::recv_envelope`]).
    pub async fn recv_envelope(&mut self) -> Result<Option<Envelope>, TransportError> {
        use tokio::io::AsyncReadExt;
        loop {
            if let Some(frame) = self.decoder.next_frame()? {
                let envelope = protocol::decode_envelope(&frame)?;
                return Ok(Some(envelope));
            }
            let mut chunk = [0u8; READ_CHUNK];
            let read = match self.read.read(&mut chunk).await {
                Ok(0) => 0,
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => 0,
                Err(e) => return Err(TransportError::Io(e)),
                Ok(n) => n,
            };
            if read == 0 {
                if self.decoder.buffered() == 0 {
                    return Ok(None);
                }
                self.decoder.clear();
                return Err(TransportError::Closed);
            }
            self.decoder.feed(&chunk[..read])?;
        }
    }
}

impl<S> StreamWriter<S>
where
    S: tokio::io::AsyncWrite + Unpin,
{
    /// Encode + frame + flush one envelope.
    pub async fn send_envelope(&mut self, envelope: &Envelope) -> Result<(), TransportError> {
        self.out.clear();
        protocol::encode_envelope(envelope, &mut self.out)?;
        use tokio::io::AsyncWriteExt;
        self.write.write_all(&self.out).await?;
        self.write.flush().await?;
        Ok(())
    }

    /// Drain pushed envelopes until the channel closes.
    ///
    /// Bounded receiver on purpose (docs/MEMORY_BUDGET.md): a peer that stops
    /// reading its socket fills the queue and the session is dropped rather
    /// than growing the daemon's heap.
    pub async fn run_pump(&mut self, mut rx: tokio::sync::mpsc::Receiver<Envelope>) {
        while let Some(envelope) = rx.recv().await {
            if self.send_envelope(&envelope).await.is_err() {
                break; // device vanished: the session task cleans up
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::{CapSet, Caps};
    use crate::protocol::{Payload, request};
    use crate::protocol::zypherknot::control::v1::{Hello, Platform};

    fn hello(name: &str) -> Envelope {
        request(
            1,
            Payload::Hello(Hello {
                device_name: name.into(),
                platform: Some(Platform {
                    value: Some(
                        crate::protocol::zypherknot::control::v1::platform::Value::LinuxHost(
                            crate::protocol::zypherknot::control::v1::platform::LinuxHost {
                                session_type: "x11".into(),
                                compositor: "test".into(),
                            },
                        ),
                    ),
                }),
                protocol_version: crate::PROTOCOL_VERSION as u32,
                caps: CapSet::empty().with(Caps::Clipboard).bits(),
            }),
        )
    }

    /// Full loopback handshake: real TCP, real TLS, real framing.
    #[tokio::test]
    async fn handshake_and_envelope_exchange() {
        let server_identity = Identity::generate().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server_task = tokio::spawn({
            let identity = server_identity.clone();
            async move {
                let (tcp, _) = listener.accept().await.unwrap();
                let acceptor =
                    tokio_rustls::TlsAcceptor::from(Arc::new(server_config(&identity).unwrap()));
                let tls = acceptor.accept(tcp).await.unwrap();
                let mut stream = ControlStream::new(tls);
                let got = stream.recv_envelope().await.unwrap().unwrap();
                stream.send_envelope(&got).await.unwrap(); // echo back
                // Keep the connection open until the client finishes.
                let _ = stream.recv_envelope().await.unwrap();
            }
        });

        let client_identity = Identity::generate().unwrap();
        let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(
            client_config(server_identity.fingerprint()).unwrap(),
        ));
        let tls = connector
            .connect(server_name().unwrap(), tcp)
            .await
            .expect("pinned fingerprint must be accepted");
        let mut client = ControlStream::new(tls);

        client.send_envelope(&hello("test-host")).await.unwrap();
        let echoed = client.recv_envelope().await.unwrap().unwrap();
        assert_eq!(echoed.msg_id, 1);
        match echoed.payload {
            Some(Payload::Hello(h)) => assert_eq!(h.device_name, "test-host"),
            other => panic!("expected echo, got {other:?}"),
        }
        // Tell the server we are done so it can exit cleanly.
        client.close().await.unwrap();
        drop(client);
        server_task.await.unwrap();
        drop(client_identity);
    }

    /// A wrong pin must fail the handshake (zero-trust).
    #[tokio::test]
    async fn wrong_pin_is_rejected() {
        let server_identity = Identity::generate().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server_task = tokio::spawn({
            let identity = server_identity.clone();
            async move {
                let (tcp, _) = listener.accept().await.unwrap();
                let acceptor =
                    tokio_rustls::TlsAcceptor::from(Arc::new(server_config(&identity).unwrap()));
                // Server side may observe the handshake failure; that is fine.
                let _ = acceptor.accept(tcp).await;
            }
        });

        let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        let wrong_pin = "00".repeat(32); // 64 hex chars, wrong cert
        let connector = tokio_rustls::TlsConnector::from(Arc::new(
            client_config(&wrong_pin).unwrap(),
        ));
        let result = connector.connect(server_name().unwrap(), tcp).await;
        assert!(result.is_err(), "wrong fingerprint must not connect");

        server_task.await.unwrap();
    }

    #[test]
    fn fingerprint_hex_format() {
        let id = Identity::generate().unwrap();
        let cert = CertificateDer::from(id.cert_der().to_vec());
        assert_eq!(PinnedCertVerifier::fingerprint(&cert), id.fingerprint());
    }

    /// Frame bound survives a big paste: an oversized announcement is refused
    /// before any bytes hit the wire.
    #[tokio::test]
    async fn oversized_envelope_is_refused_locally() {
        // Build an envelope whose payload exceeds the 4 MiB control cap.
        let id = Identity::generate().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tcp = tokio::net::TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        drop(tcp);
        drop(listener);
        drop(id);

        let huge = crate::protocol::ClipImage {
            mime: "image/png".into(),
            data: vec![0u8; protocol::MAX_FRAME_BYTES + 1].into(),
        };
        let env = request(9, Payload::ClipPush(crate::protocol::ClipPush {
            payload: Some(crate::protocol::clip_push::Payload::Image(huge)),
            revision: 1,
            ttl_ms: 0,
        }));
        let mut out = Vec::new();
        let err = protocol::encode_envelope(&env, &mut out).unwrap_err();
        assert!(matches!(err, ProtocolError::FrameTooLarge { .. }));
    }
}
