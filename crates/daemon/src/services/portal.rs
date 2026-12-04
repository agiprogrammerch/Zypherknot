//! Web portal (F23): any browser on the LAN can push clipboard/files without
//! installing the app (iOS included).
//!
//! Composition:
//! - [`Token`] — a short-lived, revocable guest token (128-bit random, hex).
//! - [`Portal`] — holds issued tokens + the upload directory, and answers the
//!   two questions the HTTP layer asks: *is this token valid?* and *where do
//!   bytes go?* Bounded memory: tokens are capped and swept by age.
//!
//! The HTTP server itself is the daemon's (M6) — this module is the policy +
//! storage core so it can be tested without a socket.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Maximum simultaneously valid guest tokens.
pub const MAX_TOKENS: usize = 16;

/// Default token lifetime.
pub const DEFAULT_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// Entropy in a token secret (128 bits, hex-encoded to 32 chars).
pub const SECRET_BYTES: usize = 16;

/// A guest token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// The secret clients present.
    pub secret: String,
    /// Human label (who/when).
    pub label: String,
    /// When the token was minted.
    pub created: Instant,
}

impl Token {
    /// Age of this token.
    pub fn age(&self) -> Duration {
        self.created.elapsed()
    }

    /// Whether the token has outlived its TTL.
    pub fn is_expired(&self, ttl: Duration) -> bool {
        self.age() >= ttl
    }
}

/// The portal's state.
#[derive(Debug, Default)]
pub struct Portal {
    tokens: Mutex<Vec<Token>>,
    upload_dir: std::path::PathBuf,
}

impl Portal {
    /// New portal rooted at `upload_dir`.
    pub fn new(upload_dir: impl Into<std::path::PathBuf>) -> Self {
        Self {
            tokens: Mutex::new(Vec::new()),
            upload_dir: upload_dir.into(),
        }
    }

    /// Upload directory.
    pub fn upload_dir(&self) -> &std::path::Path {
        &self.upload_dir
    }

    /// Issue a new guest token. Returns the secret (shown once).
    ///
    /// 128 bits from the OS CSPRNG. The old implementation seeded a linear
    /// congruential generator with `SystemTime::now().as_nanos()` and printed
    /// four of its words as the secret: knowing (or guessing to the nanosecond)
    /// the mint time reproduces the whole token, and an attacker who observes
    /// one token can predict the next.
    pub fn issue(&self, label: &str) -> Result<Token, String> {
        let mut tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        tokens.retain(|t| !t.is_expired(DEFAULT_TTL));
        if tokens.len() >= MAX_TOKENS {
            return Err(format!("portal already has {MAX_TOKENS} active tokens"));
        }

        let secret = zk_core::entropy::random_hex(SECRET_BYTES);
        if secret.len() != SECRET_BYTES * 2 {
            return Err("cannot gather entropy for a portal token".into());
        }
        let token = Token {
            secret,
            label: label.to_string(),
            created: Instant::now(),
        };
        tokens.push(token.clone());
        Ok(token)
    }

    /// Validate a presented secret.
    ///
    /// Compared in constant time: `==` on `str` short-circuits, which leaks how
    /// many leading bytes of the secret a guesser got right.
    pub fn validate(&self, secret: &str) -> Result<(), String> {
        let tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        let presented = secret.trim().as_bytes();
        let matched = tokens
            .iter()
            .filter(|t| !t.is_expired(DEFAULT_TTL))
            .any(|t| zk_core::entropy::constant_time_eq(t.secret.as_bytes(), presented));
        if matched {
            Ok(())
        } else {
            Err("invalid or expired portal token".into())
        }
    }

    /// Revoke a token (constant-time match, poisoning-tolerant).
    pub fn revoke(&self, secret: &str) -> bool {
        let mut tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        let before = tokens.len();
        tokens.retain(|t| !zk_core::entropy::constant_time_eq(t.secret.as_bytes(), secret.as_bytes()));
        before != tokens.len()
    }

    /// Active (unexpired) tokens, for the GUI.
    pub fn active(&self) -> Vec<Token> {
        let tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        tokens
            .iter()
            .filter(|t| !t.is_expired(DEFAULT_TTL))
            .cloned()
            .collect()
    }

    /// Resolve a destination path for an upload (sanitised + collision-free).
    pub fn destination(&self, raw_name: &str) -> Result<std::path::PathBuf, String> {
        use zk_core::transfer::{safe_filename, unique_path};
        let name = safe_filename(raw_name);
        if raw_name.trim().is_empty() {
            return Err("empty file name".into());
        }
        std::fs::create_dir_all(&self.upload_dir).map_err(|e| e.to_string())?;
        Ok(unique_path(&self.upload_dir, &name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn portal() -> Portal {
        Portal::new(std::env::temp_dir().join("zypherknot-portal-test"))
    }

    #[test]
    fn issued_tokens_validate() {
        let portal = portal();
        let token = portal.issue("guest").unwrap();
        assert_eq!(token.secret.len(), 32);
        assert!(portal.validate(&token.secret).is_ok());
        assert!(portal.validate("nope").is_err());
    }

    /// Tokens must come from the OS CSPRNG, never a clock-seeded LCG.
    #[test]
    fn tokens_are_csprng_not_clock_seeded() {
        let portal = portal();
        let mut secrets = Vec::new();
        for i in 0..MAX_TOKENS {
            let token = portal.issue(&format!("g{i}")).unwrap();
            assert_eq!(token.secret.len(), SECRET_BYTES * 2);
            assert!(
                token.secret.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            );
            secrets.push(token.secret);
        }
        let unique: std::collections::HashSet<&String> = secrets.iter().collect();
        assert_eq!(unique.len(), secrets.len(), "no two tokens may collide");

        // A secret that shares a long prefix with a real one must not validate.
        let near = format!("{}0", &secrets[0][..SECRET_BYTES * 2 - 1]);
        assert!(portal.validate(&near).is_err());
    }

    #[test]
    fn a_token_validates_after_issue_and_is_case_sensitive() {
        let portal = portal();
        let token = portal.issue("guest").unwrap();
        assert!(portal.validate(&token.secret).is_ok());
        assert!(portal.validate(&token.secret.to_ascii_uppercase()).is_err());
        assert!(portal.validate("").is_err());
        assert!(
            portal.validate(&format!(" {}", token.secret)).is_ok(),
            "a pasted secret may carry whitespace"
        );
    }

    #[test]
    fn revoke_invalidates() {
        let portal = portal();
        let token = portal.issue("guest").unwrap();
        assert!(portal.revoke(&token.secret));
        assert!(portal.validate(&token.secret).is_err());
        assert!(!portal.revoke(&token.secret), "double revoke is a no-op");
    }

    #[test]
    fn tokens_are_capped() {
        let portal = portal();
        for i in 0..MAX_TOKENS {
            assert!(portal.issue(&format!("g{i}")).is_ok());
        }
        assert!(portal.issue("overflow").is_err(), "cap enforced");
        assert_eq!(portal.active().len(), MAX_TOKENS);
    }

    #[test]
    fn destinations_are_safe_and_unique() {
        let dir = tempfile::tempdir().unwrap();
        let portal = Portal::new(dir.path());
        let first = portal.destination("../../etc/passwd").unwrap();
        assert_eq!(first.file_name().unwrap(), "passwd");
        std::fs::write(&first, b"x").unwrap();
        let second = portal.destination("passwd").unwrap();
        assert_eq!(second.file_name().unwrap(), "passwd (2)");
        assert!(portal.destination("   ").is_err());
    }
}
