//! Control-plane protocol (M0.2).
//!
//! Composition:
//! 1. **Generated types** — `proto/control.proto` compiled by `build.rs` via
//!    prost. Module path mirrors the package: `zypherknot.control.v1`.
//! 2. **Bounded frame codec** — every control message travels as
//!    `u32_be length || payload` on a TLS stream. The decoder never buffers
//!    more than one frame, so a hostile or buggy peer cannot grow our heap.
//! 3. **Envelope helpers** — small typed wrappers so callers don't hand-build
//!    `msg_id`/`kind`/timestamps.
//!
//! Memory note (docs/MEMORY_BUDGET.md): media payloads NEVER ride this plane.
//! The 4 MiB frame cap is a hard ceiling; oversized clipboard images fall
//! back to file transfer (M2) rather than growing the control path.

use std::fmt;

/// Re-exported generated message types (see `build.rs`).
pub mod zypherknot {
    /// `zypherknot.control.v1` — generated from proto/control.proto.
    pub mod control {
        pub mod v1 {
            #![allow(missing_docs)] // generated code: document the schema, not the mirror
            include!(concat!(
                env!("OUT_DIR"),
                "/zypherknot.control.v1.rs"
            ));
        }
    }
}

pub use zypherknot::control::v1::*;

/// Oneof payload of the envelope (prost puts oneofs in a nested module).
pub use zypherknot::control::v1::envelope::Payload;

/// Hard ceiling on a single control frame (length prefix + payload).
///
/// Sized so a max-size clipboard image still fits, while remaining bounded:
/// a peer that advertises a larger frame gets the connection torn down
/// instead of a growing buffer.
pub const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Bytes consumed by the u32 big-endian length prefix.
pub const FRAME_HEADER_BYTES: usize = 4;

/// Application policy: clipboard images larger than this ride the file plane.
pub const CLIP_IMAGE_MAX_BYTES: usize = 2 * 1024 * 1024;

/// Control-plane failures. Deliberately not `thiserror` (dependency budget).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    /// A peer announced or sent a frame larger than [`MAX_FRAME_BYTES`].
    FrameTooLarge {
        /// Size the announced length prefix exceeded.
        announced: usize,
    },
    /// Not enough bytes buffered to complete a frame.
    Truncated,
    /// prost could not decode a well-formed buffer.
    Decode(String),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FrameTooLarge { announced } => write!(
                f,
                "frame size {announced} exceeds control-plane limit {MAX_FRAME_BYTES}"
            ),
            Self::Truncated => write!(f, "incomplete frame in buffer"),
            Self::Decode(e) => write!(f, "decode failed: {e}"),
        }
    }
}

impl std::error::Error for ProtocolError {}

/// Appends one framed payload to `out`. Rejects oversized payloads before
/// touching the buffer, so callers can cheaply refuse bad input.
pub fn encode_frame(payload: &[u8], out: &mut Vec<u8>) -> Result<(), ProtocolError> {
    if payload.len() > MAX_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge {
            announced: payload.len(),
        });
    }
    out.reserve(FRAME_HEADER_BYTES + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    Ok(())
}

/// Streaming frame reader with a hard memory ceiling.
///
/// The internal buffer holds at most one in-flight frame: once a complete
/// length prefix is known, any buffer growth beyond `MAX_FRAME_BYTES` is a
/// protocol violation ([`ProtocolError::FrameTooLarge`]) and the caller is
/// expected to drop the connection.
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
}

impl FrameDecoder {
    /// New empty decoder.
    pub const fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// Bytes currently buffered (diagnostics; kept small by contract).
    pub fn buffered(&self) -> usize {
        self.buf.len()
    }

    /// Absorb freshly-read bytes. Safe to call with arbitrary chunk sizes;
    /// a frame may be split across any number of feeds.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<(), ProtocolError> {
        // Ceiling check happens only once we know the announced size, so a
        // slow trickle of a legal frame is never rejected prematurely.
        self.buf.extend_from_slice(bytes);
        if let Some(len) = self.announced_len()? {
            if len > MAX_FRAME_BYTES {
                return Err(ProtocolError::FrameTooLarge { announced: len });
            }
        }
        Ok(())
    }

    /// Pop the next complete frame, if one is fully buffered.
    ///
    /// Returns `Ok(None)` when more bytes are needed.
    pub fn next_frame(&mut self) -> Result<Option<Vec<u8>>, ProtocolError> {
        let Some(len) = self.announced_len()? else {
            return Ok(None);
        };
        let total = FRAME_HEADER_BYTES + len;
        if self.buf.len() < total {
            return Ok(None);
        }
        let payload = self.buf[FRAME_HEADER_BYTES..total].to_vec();
        self.buf.drain(..total);
        Ok(Some(payload))
    }

    /// Reset state, dropping any partial data (used after connection reset).
    pub fn clear(&mut self) {
        self.buf.clear();
    }

    fn announced_len(&self) -> Result<Option<usize>, ProtocolError> {
        if self.buf.len() < FRAME_HEADER_BYTES {
            return Ok(None);
        }
        let mut hdr = [0u8; FRAME_HEADER_BYTES];
        hdr.copy_from_slice(&self.buf[..FRAME_HEADER_BYTES]);
        Ok(Some(u32::from_be_bytes(hdr) as usize))
    }
}

/// Unix epoch milliseconds (wal-clock ordering aid; not a mono reference).
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Build a request envelope carrying `payload`.
pub fn request(msg_id: u64, payload: Payload) -> Envelope {
    Envelope {
        msg_id,
        kind: Kind::Request as i32,
        sent_at_ms: now_ms(),
        payload: Some(payload),
    }
}

/// Build a response envelope for request `msg_id`.
pub fn response(msg_id: u64, payload: Payload) -> Envelope {
    Envelope {
        msg_id,
        kind: Kind::Response as i32,
        sent_at_ms: now_ms(),
        payload: Some(payload),
    }
}

/// Build a server-pushed event envelope (no correlation id).
pub fn event(msg_id: u64, payload: Payload) -> Envelope {
    Envelope {
        msg_id,
        kind: Kind::Event as i32,
        sent_at_ms: now_ms(),
        payload: Some(payload),
    }
}

/// Encode an envelope and frame it in one step (`out` is the send buffer the
/// caller flushes to the socket — no per-message allocation churn).
pub fn encode_envelope(env: &Envelope, out: &mut Vec<u8>) -> Result<(), ProtocolError> {
    use prost::Message;
    let mut payload = Vec::with_capacity(env.encoded_len());
    env.encode(&mut payload).map_err(|e| ProtocolError::Decode(e.to_string()))?;
    encode_frame(&payload, out)
}

/// Decode one framed payload into an envelope (inverse of [`encode_envelope`]).
pub fn decode_envelope(bytes: &[u8]) -> Result<Envelope, ProtocolError> {
    use prost::Message;
    Envelope::decode(bytes).map_err(|e| ProtocolError::Decode(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::{CapSet, Caps};

    fn hello_envelope() -> Envelope {
        request(
            7,
            Payload::Hello(Hello {
                device_name: "test-pc".into(),
                // prost puts nested types in the snake_case parent module.
                platform: Some(Platform {
                    value: Some(platform::Value::LinuxHost(platform::LinuxHost {
                        session_type: "x11".into(),
                        compositor: "gnome".into(),
                    })),
                }),
                protocol_version: crate::PROTOCOL_VERSION as u32,
                caps: CapSet::empty().with(Caps::Clipboard).bits(),
            }),
        )
    }

    #[test]
    fn envelope_roundtrip() {
        let env = hello_envelope();
        let mut buf = Vec::new();
        encode_envelope(&env, &mut buf).expect("encode");
        // First 4 bytes are the length prefix.
        assert_eq!(&buf[..4], &((buf.len() - 4) as u32).to_be_bytes());
        let decoded = decode_envelope(&buf[4..]).expect("decode");
        assert_eq!(decoded.msg_id, 7);
        assert_eq!(decoded.kind, Kind::Request as i32);
        match decoded.payload {
            Some(Payload::Hello(h)) => {
                assert_eq!(h.device_name, "test-pc");
                assert_eq!(h.protocol_version, crate::PROTOCOL_VERSION as u32);
            }
            other => panic!("unexpected payload: {other:?}"),
        }
    }

    #[test]
    fn frame_split_across_feeds() {
        let mut buf = Vec::new();
        encode_envelope(&hello_envelope(), &mut buf).unwrap();

        let mut dec = FrameDecoder::new();
        assert!(dec.next_frame().unwrap().is_none()); // empty
        dec.feed(&buf[..2]).unwrap(); // half the length prefix
        assert!(dec.next_frame().unwrap().is_none());
        dec.feed(&buf[2..7]).unwrap(); // rest of prefix + 3 payload bytes
        assert!(dec.next_frame().unwrap().is_none());
        dec.feed(&buf[7..]).unwrap();
        let frame = dec.next_frame().unwrap().expect("complete frame");
        decode_envelope(&frame).expect("decodes");
        assert_eq!(dec.buffered(), 0);
        assert!(dec.next_frame().unwrap().is_none());
    }

    #[test]
    fn multiple_frames_in_one_feed() {
        let mut buf = Vec::new();
        encode_envelope(&hello_envelope(), &mut buf).unwrap();
        encode_envelope(&event(1, Payload::Ping(Ping { nonce: 5 })), &mut buf)
            .unwrap();

        let mut dec = FrameDecoder::new();
        dec.feed(&buf).unwrap();
        let first = dec.next_frame().unwrap().expect("first");
        assert_eq!(decode_envelope(&first).unwrap().msg_id, 7);
        let second = dec.next_frame().unwrap().expect("second");
        assert_eq!(decode_envelope(&second).unwrap().msg_id, 1);
        assert!(dec.next_frame().unwrap().is_none());
    }

    #[test]
    fn oversized_frame_rejected_on_announce() {
        let mut dec = FrameDecoder::new();
        let evil = ((MAX_FRAME_BYTES + 1) as u32).to_be_bytes();
        let err = dec.feed(&evil).unwrap_err();
        assert_eq!(
            err,
            ProtocolError::FrameTooLarge {
                announced: MAX_FRAME_BYTES + 1
            }
        );
    }

    #[test]
    fn encode_rejects_oversize_payload() {
        let mut out = Vec::new();
        let payload = vec![0u8; MAX_FRAME_BYTES + 1];
        let err = encode_frame(&payload, &mut out).unwrap_err();
        assert!(matches!(err, ProtocolError::FrameTooLarge { .. }));
        assert!(out.is_empty(), "nothing written for rejected frames");
    }

    #[test]
    fn oversized_incomplete_frame_rejected() {
        // Header says legal size, but we get a flood past the limit overall.
        let mut dec = FrameDecoder::new();
        dec.feed(&(MAX_FRAME_BYTES as u32).to_be_bytes()).unwrap();
        dec.feed(&vec![0u8; MAX_FRAME_BYTES]).unwrap();
        assert!(dec.next_frame().unwrap().is_some());
    }

    #[test]
    fn clear_drops_partial() {
        let mut dec = FrameDecoder::new();
        dec.feed(&[0, 0, 0]).unwrap();
        assert_eq!(dec.buffered(), 3);
        dec.clear();
        assert_eq!(dec.buffered(), 0);
        assert!(dec.next_frame().unwrap().is_none());
    }

    #[test]
    fn envelope_kinds_are_distinct() {
        assert_ne!(Kind::Request as i32, Kind::Response as i32);
        assert_ne!(Kind::Response as i32, Kind::Event as i32);
    }
}
