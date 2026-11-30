//! `zkd` library surface: the daemon's modules are a lib so integration tests
//! (and future UI processes) can drive them directly.
//!
//! The binary in `main.rs` is a thin wrapper over this crate.

pub mod config;
pub mod connections;
pub mod hostcaps;
pub mod pairing_manager;
pub mod services;
pub mod supervisor;