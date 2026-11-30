//! Device identity: self-signed X25519 certificates + persistent key store
//! (placeholder for M0.3).
//!
//! Design constraints from the blueprint (§5.2):
//! - generated at first run, never leave the device;
//! - stored under `~/.local/state/zypherknot/identity/` with mode 0600;
//! - deleting the directory == a brand-new device identity.

//! (module exists so the crate compiles; populated in M0.3)