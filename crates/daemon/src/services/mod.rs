//! `zkd` service tasks (M0.7+): mDNS announce, TLS listener, local CLI API,
//! clipboard bridge (M1.1), host battery + find-device (M1.2).

pub mod announce;
pub mod battery;
pub mod clipboard;
pub mod finddevice;
pub mod listen;
pub mod localapi;
pub mod notifications;