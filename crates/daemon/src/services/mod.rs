//! `zkd` service tasks (M0.7+): mDNS announce, TLS listener, local CLI API,
//! clipboard bridge (M1.1).

pub mod announce;
pub mod clipboard;
pub mod listen;
pub mod localapi;