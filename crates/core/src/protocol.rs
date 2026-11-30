//! Control-plane protocol (placeholder for M0.2).
//!
//! M0.2 delivers: `proto/control.proto` (envelope + message catalog), build-time
//! codegen via `prost-build`, and a bounded, length-prefixed frame codec.
//! Schema first, codegen second — no messages are hand-rolled.

//! (module exists so the crate compiles; populated in M0.2)