//! Clipboard core logic (M1.1): payload model, bounded history, wire mapping.
//!
//! Pure logic only — the host-side backends (X11 selection ownership, Wayland
//! degraded modes) live in the daemon. Everything here is bounded and tested,
//! mirroring the memory posture of `docs/MEMORY_BUDGET.md`.

use std::collections::VecDeque;

use crate::protocol::zypherknot::control::v1::clip_push::Payload as WirePayload;
use crate::protocol::zypherknot::control::v1::{
    ClipEntry as WireEntry, ClipHistory as WireHistory, ClipImage as WireImage, ClipPush as WirePush,
};

/// Hard cap on clipboard images (matches `protocol::CLIP_IMAGE_MAX_BYTES`).
/// Larger payloads must ride the file plane (F3) instead of the control plane.
pub const MAX_IMAGE_BYTES: usize = crate::protocol::CLIP_IMAGE_MAX_BYTES;

/// History depth (Vishwa parity: last 50 items).
pub const HISTORY_DEPTH: usize = 50;

/// A clipboard payload, host or device side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipPayload {
    /// Plain text (UTF-8).
    Text(String),
    /// Raster image with its mime type.
    Image {
        /// Mime type ("image/png" | "image/jpeg" | "image/gif").
        mime: String,
        /// Raw image bytes (bounded by [`MAX_IMAGE_BYTES`]).
        data: Vec<u8>,
    },
}

/// Why a clipboard change was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipReject {
    /// Image above the control-plane cap; use file transfer.
    ImageTooLarge {
        /// Actual byte count that exceeded the cap.
        bytes: usize,
    },
    /// Not valid UTF-8 text / unsupported image type.
    Unsupported,
}

impl ClipPayload {
    /// Wire size estimate (for logs and budget checks).
    pub fn approx_bytes(&self) -> usize {
        match self {
            Self::Text(t) => t.len(),
            Self::Image { data, .. } => data.len(),
        }
    }

    /// True when the image mime is one we forward (PNG/JPEG/GIF).
    pub fn is_forwardable(&self) -> bool {
        match self {
            Self::Text(_) => true,
            Self::Image { mime, data } => {
                data.len() <= MAX_IMAGE_BYTES
                    && matches!(mime.as_str(), "image/png" | "image/jpeg" | "image/gif")
            }
        }
    }

    /// Validate a payload for the control plane (size + type).
    pub fn check(&self) -> Result<(), ClipReject> {
        match self {
            Self::Text(_) => Ok(()),
            Self::Image { data, mime } => {
                if data.len() > MAX_IMAGE_BYTES {
                    return Err(ClipReject::ImageTooLarge { bytes: data.len() });
                }
                if !matches!(mime.as_str(), "image/png" | "image/jpeg" | "image/gif") {
                    return Err(ClipReject::Unsupported);
                }
                Ok(())
            }
        }
    }

    /// Build a wire `ClipPush` at the given revision.
    pub fn to_wire(&self, revision: u32) -> WirePush {
        let payload = match self {
            Self::Text(text) => WirePayload::Text(text.clone()),
            Self::Image { mime, data } => WirePayload::Image(WireImage {
                mime: mime.clone(),
                data: data.clone().into(),
            }),
        };
        WirePush {
            payload: Some(payload),
            revision,
            ttl_ms: 0,
        }
    }

    /// Rebuild a payload from a wire `ClipPush`.
    pub fn from_wire(wire: &WirePush) -> Result<Self, ClipReject> {
        match wire.payload.as_ref() {
            Some(WirePayload::Text(text)) => Ok(Self::Text(text.clone())),
            Some(WirePayload::Image(img)) => {
                let data = img.data.as_ref().to_vec();
                if data.len() > MAX_IMAGE_BYTES {
                    return Err(ClipReject::ImageTooLarge { bytes: data.len() });
                }
                Ok(Self::Image {
                    mime: img.mime.clone(),
                    data,
                })
            }
            None => Err(ClipReject::Unsupported),
        }
    }
}

/// One bounded history slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipEntry {
    /// The copied payload.
    pub payload: ClipPayload,
    /// Monotonic per-device revision.
    pub revision: u32,
    /// Unix epoch milliseconds.
    pub timestamp_ms: u64,
}

/// Ring buffer of recent clipboard items (newest last).
///
/// Bounded two ways: entry count ([`HISTORY_DEPTH`]) and image size
/// ([`MAX_IMAGE_BYTES`] per payload) — memory stays flat no matter how much
/// the user copies.
#[derive(Debug)]
pub struct History {
    entries: VecDeque<ClipEntry>,
    next_revision: u32,
}

impl Default for History {
    fn default() -> Self {
        Self::new()
    }
}

impl History {
    /// Empty history.
    pub fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            next_revision: 1,
        }
    }

    /// Number of stored entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when nothing is stored.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Newest entry, if any.
    pub fn last(&self) -> Option<&ClipEntry> {
        self.entries.back()
    }

    /// Entries in push order (oldest first), capped by `max`.
    pub fn tail(&self, max: usize) -> impl Iterator<Item = &ClipEntry> {
        let skip = self.entries.len().saturating_sub(max);
        self.entries.iter().skip(skip)
    }

    /// Record a payload, skipping exact duplicates of the newest entry.
    ///
    /// Returns `Some(entry)` when stored (with its revision), or `None` when
    /// the payload duplicates the current clipboard — dedup keeps echo loops
    /// between host and device from multiplying.
    pub fn push(&mut self, payload: ClipPayload, now_ms: u64) -> Option<ClipEntry> {
        if let Some(last) = self.entries.back() {
            if last.payload == payload {
                return None;
            }
        }
        let revision = self.next_revision;
        self.next_revision = self.next_revision.wrapping_add(1);
        let entry = ClipEntry {
            payload,
            revision,
            timestamp_ms: now_ms,
        };
        self.entries.push_back(entry.clone());
        while self.entries.len() > HISTORY_DEPTH {
            self.entries.pop_front();
        }
        Some(entry)
    }

    /// Merge a payload recorded with a *remote* revision, keeping revision
    /// ordering sane (remote revisions only move our counter forward).
    pub fn push_remote(&mut self, payload: ClipPayload, revision: u32, now_ms: u64) -> ClipEntry {
        if let Some(last) = self.entries.back() {
            if last.payload == payload {
                return last.clone();
            }
        }
        let entry = ClipEntry {
            payload,
            revision,
            timestamp_ms: now_ms,
        };
        self.entries.push_back(entry.clone());
        while self.entries.len() > HISTORY_DEPTH {
            self.entries.pop_front();
        }
        if revision >= self.next_revision {
            self.next_revision = revision.wrapping_add(1);
        }
        entry
    }

    /// Convert to the wire history message.
    pub fn to_wire(&self, max: usize) -> WireHistory {
        WireHistory {
            entries: self
                .tail(max)
                .map(|e| WireEntry {
                    payload: Some(match e.payload.clone() {
                        ClipPayload::Text(t) => {
                            crate::protocol::zypherknot::control::v1::clip_entry::Payload::Text(t)
                        }
                        ClipPayload::Image { mime, data } => {
                            crate::protocol::zypherknot::control::v1::clip_entry::Payload::Image(
                                WireImage {
                                    mime,
                                    data: data.into(),
                                },
                            )
                        }
                    }),
                    revision: e.revision,
                    timestamp_ms: e.timestamp_ms,
                })
                .collect(),
        }
    }
}

/// Sniff an image mime from magic bytes (PNG/JPEG/GIF); None for anything else.
pub fn sniff_image_mime(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some("image/gif")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str) -> ClipPayload {
        ClipPayload::Text(t.to_string())
    }

    fn png() -> ClipPayload {
        ClipPayload::Image {
            mime: "image/png".into(),
            data: vec![0x89, b'P', b'N', b'G'],
        }
    }

    #[test]
    fn push_dedups_consecutive_duplicates() {
        let mut history = History::new();
        let first = history.push(text("hello"), 1_000);
        assert_eq!(first.map(|e| e.revision), Some(1));
        assert!(history.push(text("hello"), 2_000).is_none(), "dup skipped");
        assert_eq!(history.len(), 1);
        assert_eq!(history.push(text("world"), 3_000).unwrap().revision, 2);
        assert_eq!(history.len(), 2);
    }

    #[test]
    fn history_is_bounded_at_fifty() {
        let mut history = History::new();
        for i in 0..120 {
            history.push(text(&format!("item {i}")), i as u64);
        }
        assert_eq!(history.len(), HISTORY_DEPTH);
        // Oldest 70 evicted; retained window is items 70..=119.
        let oldest_kept = history.tail(HISTORY_DEPTH).next().unwrap();
        assert_eq!(oldest_kept.payload, text("item 70"));
        let newest = history.tail(1).next().unwrap();
        assert_eq!(newest.payload, text("item 119"));
    }

    #[test]
    fn oversized_images_are_rejected() {
        let big = ClipPayload::Image {
            mime: "image/png".into(),
            data: vec![0u8; MAX_IMAGE_BYTES + 1],
        };
        assert_eq!(
            big.check(),
            Err(ClipReject::ImageTooLarge {
                bytes: MAX_IMAGE_BYTES + 1
            })
        );
        assert!(!big.is_forwardable());
        assert!(png().is_forwardable());
        assert!(text("ok").is_forwardable());
    }

    #[test]
    fn unsupported_image_types_rejected() {
        let bmp = ClipPayload::Image {
            mime: "image/bmp".into(),
            data: vec![0u8; 8],
        };
        assert_eq!(bmp.check(), Err(ClipReject::Unsupported));
    }

    #[test]
    fn wire_roundtrip_text() {
        let wire = text("hello world").to_wire(7);
        let back = ClipPayload::from_wire(&wire).unwrap();
        assert_eq!(back, text("hello world"));
        assert_eq!(wire.revision, 7);
        assert_eq!(wire.ttl_ms, 0);
    }

    #[test]
    fn wire_roundtrip_image() {
        let wire = png().to_wire(3);
        let back = ClipPayload::from_wire(&wire).unwrap();
        match back {
            ClipPayload::Image { mime, data } => {
                assert_eq!(mime, "image/png");
                assert_eq!(data, vec![0x89, b'P', b'N', b'G']);
            }
            other => panic!("expected image, got {other:?}"),
        }
    }

    #[test]
    fn wire_history_roundtrip() {
        let mut history = History::new();
        history.push(text("a"), 1);
        history.push(png(), 2);
        let wire = history.to_wire(10);
        assert_eq!(wire.entries.len(), 2);
        assert_eq!(wire.entries[1].revision, 2);
        // Text entry decodes back cleanly.
        let payload = wire.entries[0].payload.as_ref().unwrap();
        match payload {
            crate::protocol::zypherknot::control::v1::clip_entry::Payload::Text(t) => {
                assert_eq!(t, "a")
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn remote_revisions_move_the_counter() {
        let mut history = History::new();
        let entry = history.push_remote(text("from phone"), 500, 10);
        assert_eq!(entry.revision, 500);
        // Next local push must not collide with the remote revision.
        assert_eq!(history.push(text("local"), 20).unwrap().revision, 501);
    }

    #[test]
    fn remote_push_dedups_same_content() {
        let mut history = History::new();
        history.push_remote(text("same"), 5, 1);
        let again = history.push_remote(text("same"), 5, 2);
        assert_eq!(history.len(), 1);
        assert_eq!(again.revision, 5);
    }

    #[test]
    fn sniff_identifies_known_types() {
        assert_eq!(
            sniff_image_mime(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0]),
            Some("image/png")
        );
        assert_eq!(sniff_image_mime(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(sniff_image_mime(b"GIF89a..."), Some("image/gif"));
        assert_eq!(sniff_image_mime(b"BM...."), None);
    }

    #[test]
    fn pull_request_caps_clamp_to_history() {
        let mut history = History::new();
        for i in 0..10 {
            history.push(text(&i.to_string()), i as u64);
        }
        let wire = history.to_wire(3);
        assert_eq!(wire.entries.len(), 3, "pull respects max_items");
    }
}
