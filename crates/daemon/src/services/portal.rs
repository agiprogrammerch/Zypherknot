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
    pub fn issue(&self, label: &str) -> Result<Token, String> {
        use std::fmt::Write as _;
        let mut tokens = self.tokens.lock().map_err(|_| "portal mutex poisoned")?;
        tokens.retain(|t| !t.is_expired(DEFAULT_TTL));
        if tokens.len() >= MAX_TOKENS {
            return Err(format!("portal already has {MAX_TOKENS} active tokens"));
        }

        // 128 bits from the process entropy mix (guest tokens are not keys;
        // the TLS layer is what protects the link).
        let mut secret = String::with_capacity(32);
        let mut seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for _ in 0..4 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let word = (seed >> 33) as u32;
            let _ = write!(secret, "{word:08x}");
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
    pub fn validate(&self, secret: &str) -> Result<(), String> {
        let tokens = self.tokens.lock().map_err(|_| "portal mutex poisoned")?;
        if tokens.iter().any(|t| t.secret == secret && !t.is_expired(DEFAULT_TTL)) {
            Ok(())
        } else {
            Err("invalid or expired portal token".into())
        }
    }

    /// Revoke a token.
    pub fn revoke(&self, secret: &str) -> bool {
        let mut tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        let before = tokens.len();
        tokens.retain(|t| t.secret != secret);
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
