//! Host capability detection.
//!
//! Two sets, deliberately separated:
//! - [`platform_caps`] — what this session/platform *could* support (drives
//!   degraded tiers: full KVM on X11, trackpad-only on Wayland without libei).
//! - [`IMPLEMENTED`] — what `zkd` has actually wired up today. Announcement
//!   is the intersection: we never advertise a feature we haven't built.
//!
//! `IMPLEMENTED` grows one milestone at a time (blueprint §9); update it as
//! services land, never ahead of them.

use zk_core::caps::{CapSet, Caps};
use zk_core::discovery::{detect_session, SessionKind};

/// Caps currently wired in the daemon (M0.7: none of F1–F24 yet — pairing
/// infrastructure only). Each milestone ticks its features off here.
pub const IMPLEMENTED: &[Caps] = &[];

/// Platform ceiling for this machine (independent of what's wired).
pub fn platform_caps() -> CapSet {
    let caps = CapSet::empty().with(Caps::Clipboard);
    match detect_session() {
        SessionKind::X11 => caps
            .with(Caps::InputInjection)
            .with(Caps::ForegroundApp)
            .with(Caps::KvmFull)
            .with(Caps::ExtendedDisplay),
        SessionKind::Wayland => caps
            .with(Caps::InputInjection)
            .with(Caps::KvmTrackpad),
        SessionKind::Headless => caps,
    }
}

/// What we actually announce today.
pub fn announced_caps() -> CapSet {
    CapSet::from_bits(platform_caps().bits() & implemented_bits())
}

/// Bit set of `IMPLEMENTED`.
fn implemented_bits() -> u64 {
    IMPLEMENTED.iter().fold(0, |bits, cap| bits | *cap as u64)
}

/// Human summary for logs / CLI status.
pub fn describe() -> String {
    format!(
        "session={} platform=[{}] announced=[{}]",
        detect_session().as_str(),
        platform_caps().names().join(","),
        announced_caps().names().join(","),
    )
}