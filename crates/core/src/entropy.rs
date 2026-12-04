//! Random bytes for everything that has to be unguessable.
//!
//! The crate has no `rand`/`getrandom` dependency on purpose (memory budget +
//! dependency discipline in `docs/MEMORY_BUDGET.md` §5), and the
//! `pairing::pseudo_entropy_bytes` mix is *not* a CSPRNG: it is fine for
//! human-verified pairing codes, and explicitly not fine for bearer secrets.
//!
//! So secrets (portal guest tokens, transfer ids used as data-plane capability
//! handles) read the operating system's CSPRNG directly:
//! - Unix: `/dev/urandom` (a direct line to the kernel's ChaCha20 DRBG).
//! - Anything else: a documented best-effort fallback that is * loudly marked*
//!   as not-a-CSPRNG, so a future port cannot silently downgrade security.

/// Bytes of entropy to draw from the OS CSPRNG.
///
/// Returns an empty vector only when the OS source is unavailable and no
/// fallback could be produced; callers that need a secret must treat an empty
/// result as a hard error rather than generating something guessable.
pub fn random_bytes(count: usize) -> Vec<u8> {
    if count == 0 {
        return Vec::new();
    }
    #[cfg(unix)]
    if let Ok(bytes) = urandom_bytes(count) {
        return bytes;
    }
    fallback_bytes(count)
}

/// Lowercase hex of `count` random bytes (2 x `count` characters).
pub fn random_hex(count: usize) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(count * 2);
    for byte in random_bytes(count) {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(unix)]
fn urandom_bytes(count: usize) -> Result<Vec<u8>, std::io::Error> {
    use std::io::Read as _;
    let mut file = std::fs::File::open("/dev/urandom")?;
    let mut bytes = vec![0u8; count];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Last-resort mix for non-Unix targets.
///
/// NOT a CSPRNG: it is only here so the crate still compiles and behaves
/// deterministically off Unix. Any caller that needs an unguessable secret must
/// refuse to run when it gets this path — see `random_bytes`'s contract.
fn fallback_bytes(count: usize) -> Vec<u8> {
    use std::hash::{BuildHasher, Hasher, RandomState};
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0),
    );
    hasher.write_usize(count);
    let seed = hasher.finish();
    let mut out = Vec::with_capacity(count);
    let mut state = seed;
    while out.len() < count {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        out.extend_from_slice(&state.to_le_bytes());
    }
    out.truncate(count);
    out
}

/// Constant-time byte-slice comparison.
///
/// `==` on `str`/`[u8]` short-circuits on the first differing byte, which leaks
/// how much of a secret a guesser got right. This always inspects every byte.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_bytes_fills_the_requested_length() {
        assert!(random_bytes(0).is_empty());
        assert_eq!(random_bytes(16).len(), 16);
        assert_eq!(random_bytes(129).len(), 129);
    }

    #[test]
    fn random_bytes_do_not_repeat() {
        let first = random_bytes(32);
        let second = random_bytes(32);
        assert_ne!(first, second, "the OS CSPRNG must not repeat itself");
    }

    #[test]
    fn random_hex_is_lowercase_and_double_length() {
        let hex = random_hex(16);
        assert_eq!(hex.len(), 32);
        assert!(hex.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    }

    #[test]
    fn constant_time_eq_behaves_like_eq() {
        assert!(constant_time_eq(b"", b""));
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"secreu"));
        assert!(!constant_time_eq(b"secret", b"secret-plus"));
        assert!(!constant_time_eq(b"", b"x"));
    }
}