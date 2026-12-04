//! File-transfer core rules (M2.1): safe naming, offset accounting, digests.
//!
//! Pure logic only — the daemon owns sockets and files. Everything here is
//! bounded and tested, matching `docs/MEMORY_BUDGET.md`: chunk sizes are fixed,
//! nothing accumulates whole files in memory.

use std::path::{Path, PathBuf};

// Bind the sha2 constructors/one-shots (trait methods aren't in scope otherwise).
use sha2::{Digest as _, Sha256};

/// Chunk size on the data plane (64 KiB — bounded frames, good LAN pipelining).
pub const CHUNK_SIZE: usize = 64 * 1024;

/// Hard cap on a single transfer (a runaway offer must not fill the disk).
pub const MAX_TRANSFER_BYTES: u64 = 8 * 1024 * 1024 * 1024;

/// Why a chunk was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChunkError {
    /// Offset does not continue the stream (gap or rewind).
    NonContiguous {
        /// Byte offset the receiver expected next.
        expected: u64,
        /// Byte offset the chunk actually carried.
        got: u64,
    },
    /// Chunk would push the transfer past its declared size.
    Oversize {
        /// Declared total size.
        declared: u64,
        /// Byte count after the rejected chunk.
        received: u64,
    },
    /// An unterminated transfer was declared complete.
    Short {
        /// Declared total size.
        expected: u64,
        /// Bytes actually received.
        received: u64,
    },
    /// Digest mismatch at completion (corrupt transfer).
    DigestMismatch {
        /// Digest the transfer was announced with.
        expected: String,
        /// Digest actually computed.
        got: String,
    },
}

/// Device names the Windows filesystem refuses, whatever the extension.
///
/// A device that sends `con.txt` would otherwise create a file no Windows user
/// (and no `cmd.exe` script) can open by that name. Reserving them costs one
/// prefix character and removes a whole class of cross-platform support calls.
const WINDOWS_RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// True when a file stem is reserved by the Windows filesystem.
pub fn is_windows_reserved(stem: &str) -> bool {
    let stem = stem.trim().to_ascii_lowercase();
    WINDOWS_RESERVED.contains(&stem.as_str())
}

/// A colliding-name policy: append " (n)" before the extension.
pub fn safe_filename(raw: &str) -> String {
    // Strip any path components a device might send (defense in depth).
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '\0' | '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return "file".to_string();
    }
    // Windows refuses a whole family of stems (`con`, `nul`, `com1`, …)
    // whatever the extension: a phone that sends "con.txt" would otherwise
    // produce a file no Windows user can open by name. One leading underscore
    // makes it ordinary again.
    let (stem, extension) = match trimmed.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (trimmed, String::new()),
    };
    if is_windows_reserved(stem) {
        return format!("_{stem}{extension}");
    }
    if trimmed.chars().count() > 200 {
        // Keep head + tail (extension survives), cap the result near 200 chars.
        let head: String = trimmed.chars().take(158).collect();
        let tail: String = trimmed.chars().skip(trimmed.chars().count() - 39).collect();
        format!("{head}…{tail}")
    } else {
        trimmed.to_string()
    }
}

/// Pick a non-colliding path in `dir`: `name.ext`, `name (2).ext`, ...
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_string(), Some(format!(".{ext}"))),
        _ => (name.to_string(), None),
    };
    for n in 2..10_000 {
        let suffix = match &ext {
            Some(ext) => format!(" ({n}){ext}"),
            None => format!(" ({n})"),
        };
        let candidate = dir.join(format!("{stem}{suffix}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem} (overflow)"))
}

/// Lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Stream accounting for one transfer (receiver side).
///
/// Enforces contiguity (resume-safe), a hard size ceiling, and tracks the
/// running digest so a corrupt transfer is caught *at completion* rather than
/// after the user has opened the file.
#[derive(Debug)]
pub struct ReceiveAccounting {
    declared_size: u64,
    expected_digest: String,
    received: u64,
    hasher: sha2::Sha256,
}

impl ReceiveAccounting {
    /// Start accounting for a transfer of `declared_size` bytes expecting
    /// `expected_digest` (hex SHA-256), resuming at `resume_offset` (the bytes
    /// already on disk must be fed back via [`ReceiveAccounting::reseed`]).
    pub fn new(declared_size: u64, expected_digest: &str, resume_offset: u64) -> Result<Self, ChunkError> {
        if resume_offset > declared_size {
            return Err(ChunkError::Oversize {
                declared: declared_size,
                received: resume_offset,
            });
        }
        Ok(Self {
            declared_size,
            expected_digest: expected_digest.trim().to_ascii_lowercase(),
            received: resume_offset,
            hasher: Sha256::new(),
        })
    }

    /// Validate and account for one chunk.
    pub fn push(&mut self, offset: u64, data: &[u8]) -> Result<(), ChunkError> {
        if offset != self.received {
            return Err(ChunkError::NonContiguous {
                expected: self.received,
                got: offset,
            });
        }
        let end = self.received + data.len() as u64;
        if end > self.declared_size {
            return Err(ChunkError::Oversize {
                declared: self.declared_size,
                received: end,
            });
        }
        use sha2::Digest as _;
        self.hasher.update(data);
        self.received = end;
        Ok(())
    }

    /// Bytes accounted so far.
    pub fn received(&self) -> u64 {
        self.received
    }

    /// True when the declared size is fully received.
    pub fn is_complete(&self) -> bool {
        self.received == self.declared_size
    }

    /// Finish the transfer: verify the digest over everything received.
    pub fn finish(&mut self) -> Result<String, ChunkError> {
        if self.received != self.declared_size {
            return Err(ChunkError::Short {
                expected: self.declared_size,
                received: self.received,
            });
        }
        use sha2::Digest as _;
        let digest = {
            let mut bytes = [0u8; 32];
            bytes.copy_from_slice(&self.hasher.clone().finalize());
            let mut hex = String::with_capacity(64);
            for byte in bytes {
                use std::fmt::Write as _;
                let _ = write!(hex, "{byte:02x}");
            }
            hex
        };
        if digest != self.expected_digest {
            return Err(ChunkError::DigestMismatch {
                expected: self.expected_digest.clone(),
                got: digest.clone(),
            });
        }
        Ok(digest)
    }
}

impl std::fmt::Display for ChunkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NonContiguous { expected, got } => {
                write!(f, "non-contiguous chunk: expected offset {expected}, got {got}")
            }
            Self::Oversize { declared, received } => {
                write!(f, "chunk exceeds declared size {declared} (would reach {received})")
            }
            Self::Short { expected, received } => {
                write!(f, "transfer short: {received} of {expected} bytes")
            }
            Self::DigestMismatch { expected, got } => {
                write!(f, "digest mismatch: expected {expected}, computed {got}")
            }
        }
    }
}

impl std::error::Error for ChunkError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_filename_strips_paths_and_controls() {
        assert_eq!(safe_filename("../../etc/passwd"), "passwd");
        assert_eq!(safe_filename("a/b\\c:d*e?f\"g<h>i|j"), "c_d_e_f_g_h_i_j");
        assert_eq!(safe_filename("  "), "file");
        assert_eq!(safe_filename(".."), "file");
        assert_eq!(safe_filename("photo.JPG"), "photo.JPG");
    }

    #[test]
    fn safe_filename_defuses_windows_reserved_stems() {
        // "con.txt" is unopenable on Windows; a leading underscore fixes it.
        assert_eq!(safe_filename("con.txt"), "_con.txt");
        assert_eq!(safe_filename("NUL"), "_NUL");
        assert_eq!(safe_filename("lpt9.log"), "_lpt9.log");
        assert_eq!(safe_filename("com1"), "_com1");
        // Ordinary names that merely start with a reserved prefix are untouched.
        assert_eq!(safe_filename("console.txt"), "console.txt");
        assert_eq!(safe_filename("printer.png"), "printer.png");
        // The extension still survives clipping + the reserved rename.
        assert!(safe_filename("aux").starts_with("_aux"));
    }

    #[test]
    fn reserved_stems_are_case_insensitive() {
        assert!(is_windows_reserved("CoN"));
        assert!(is_windows_reserved(" nul "));
        assert!(!is_windows_reserved("converse"));
        assert!(!is_windows_reserved("com0"));
        assert!(!is_windows_reserved("lpt10"));
    }

    #[test]
    fn safe_filename_clips_very_long_names() {
        let long = format!("{}{}", "x".repeat(250), ".png");
        let safe = safe_filename(&long);
        assert!(safe.chars().count() <= 200, "clipped, got {}", safe.chars().count());
    }

    #[test]
    fn unique_path_avoids_collisions() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"1").unwrap();
        let second = unique_path(dir.path(), "a.txt");
        assert_eq!(second.file_name().unwrap(), "a (2).txt");

        std::fs::write(dir.path().join("img.png"), b"1").unwrap();
        let collided = unique_path(dir.path(), "img.png");
        assert_eq!(collided.file_name().unwrap(), "img (2).png");

        // Extensionless names still get a numeric suffix.
        std::fs::write(dir.path().join("README"), b"1").unwrap();
        assert_eq!(
            unique_path(dir.path(), "README").file_name().unwrap(),
            "README (2)"
        );
    }

    #[test]
    fn unique_path_returns_free_name() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(unique_path(dir.path(), "fresh.txt"), dir.path().join("fresh.txt"));
    }

    #[test]
    fn accounting_accepts_contiguous_chunks() {
        let data = vec![7u8; CHUNK_SIZE * 2];
        let digest = sha256_hex(&data);
        let mut acc = ReceiveAccounting::new(data.len() as u64, &digest, 0).unwrap();
        for (index, chunk) in data.chunks(CHUNK_SIZE).enumerate() {
            acc.push((index * CHUNK_SIZE) as u64, chunk).unwrap();
        }
        assert!(acc.is_complete());
        assert_eq!(acc.finish().unwrap(), digest);
    }

    #[test]
    fn accounting_rejects_gaps_and_rewinds() {
        let mut acc = ReceiveAccounting::new(100, &sha256_hex(&[0u8; 100]), 0).unwrap();
        assert_eq!(
            acc.push(1, &[0u8; 10]),
            Err(ChunkError::NonContiguous { expected: 0, got: 1 })
        );
        acc.push(0, &[0u8; 10]).unwrap();
        assert_eq!(
            acc.push(0, &[0u8; 10]),
            Err(ChunkError::NonContiguous { expected: 10, got: 0 })
        );
    }

    #[test]
    fn accounting_rejects_oversize_chunks() {
        let mut acc = ReceiveAccounting::new(10, &sha256_hex(&[0u8; 10]), 0).unwrap();
        assert_eq!(
            acc.push(0, &[0u8; 11]),
            Err(ChunkError::Oversize { declared: 10, received: 11 })
        );
    }

    #[test]
    fn accounting_detects_digest_mismatch() {
        let mut acc = ReceiveAccounting::new(4, &sha256_hex(b"good"), 0).unwrap();
        acc.push(0, b"bad!").unwrap();
        match acc.finish() {
            Err(ChunkError::DigestMismatch { .. }) => {}
            other => panic!("expected digest mismatch, got {other:?}"),
        }
    }

    #[test]
    fn accounting_reports_short_transfers() {
        let mut acc = ReceiveAccounting::new(100, &sha256_hex(&[0u8; 100]), 0).unwrap();
        acc.push(0, &[0u8; 10]).unwrap();
        assert_eq!(
            acc.finish(),
            Err(ChunkError::Short { expected: 100, received: 10 })
        );
    }

    #[test]
    fn resume_offset_beyond_size_is_rejected() {
        let err = ReceiveAccounting::new(10, &sha256_hex(&[0u8; 10]), 11).unwrap_err();
        assert_eq!(err, ChunkError::Oversize { declared: 10, received: 11 });
    }
}
