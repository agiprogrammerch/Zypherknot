//! zk-core — protocol, identity, discovery and transport primitives for Zypherknot.
//!
//! This crate is the shared foundation between the Linux daemon (`zkd`) and the
//! CLI (`zypherknot`). It is deliberately dependency-light: Zypherknot runs
//! always-on, so every type here is bounded, allocation-aware, and sized for a
//! small memory footprint (see `docs/MEMORY_BUDGET.md`).
//!
//! Status: M0 (skeleton) — modules below grow task-by-task:
//! - M0.2  `protocol` — protobuf schema + envelope codec (prost)
//! - M0.3  `identity` — X25519 self-signed device identity + persistence
//! - M0.4  `discovery` — mDNS announce/query (`_zypherknot._tcp.local`)
//! - M0.5  `transport` — TLS 1.3 control plane (rustls), bounded frame codec
//! - M0.6  `pairing` — QR payload, SAS derivation, zero-trust approval

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod caps;
pub mod client;
pub mod clipboard;
pub mod discovery;
pub mod entropy;
pub mod identity;
pub mod pairing;
pub mod protocol;
pub mod transfer;
pub mod transport;

/// Version of the wire protocol (bumped only on breaking changes).
pub const PROTOCOL_VERSION: u16 = 1;