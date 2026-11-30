//! TLS 1.3 control plane (placeholder for M0.5).
//!
//! Plan: `rustls` (ring backend) + a bounded frame codec over a single TCP
//! connection per peer pair. Media plane (RTP/AES-GCM) arrives in M4.

//! (module exists so the crate compiles; populated in M0.5)