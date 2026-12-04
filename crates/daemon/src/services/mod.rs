//! `zkd` service tasks (M0.7+): mDNS announce, TLS listener, local CLI API,
//! clipboard bridge (M1.1), host battery + find-device (M1.2).

pub mod announce;
pub mod audio;
pub mod automations;
pub mod battery;
pub mod browser;
pub mod calls;
pub mod clipboard;
pub mod finddevice;
pub mod foreground;
pub mod input;
pub mod portal;
pub mod power;
pub mod listen;
pub mod media;
pub mod screen;
pub mod localapi;
pub mod notifications;
pub mod datalistener;
pub mod tasks;
pub mod transfer;
pub mod vdisplay;
pub mod vmic;
pub mod vspk;