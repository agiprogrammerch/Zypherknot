//! Capability bitmask exchanged at pairing time.
//!
//! Both peers announce what they can do; features marked degraded by the
//! platform (e.g. KVM cursor on a Wayland compositor without libei) are
//! represented honestly so the UI never over-promises.

/// Host platform a peer is running on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Platform {
    /// Linux host running `zkd` (X11 or Wayland session).
    Linux = 1,
    /// Android client (device-side features).
    Android = 2,
}

/// Feature flags. Each is announced independently so a peer can expose only
/// the subset that actually works on its platform/session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum Caps {
    /// F1 universal clipboard (text + images).
    Clipboard = 1 << 0,
    /// F2 notification mirroring + reply.
    Notifications = 1 << 1,
    /// F3 file transfer (incl. guest links via web portal).
    Files = 1 << 2,
    /// F5 Android-as-touchpad/keyboard (host injection).
    InputInjection = 1 << 3,
    /// F7 foreground-app signal for smart context buttons.
    ForegroundApp = 1 << 4,
    /// F8 power/state management.
    Power = 1 << 5,
    /// F9 remote task manager.
    TaskManager = 1 << 6,
    /// F10 call interception.
    Calls = 1 << 7,
    /// F11 screen mirroring.
    ScreenMirror = 1 << 8,
    /// F12 extended display (full tier).
    ExtendedDisplay = 1 << 9,
    /// F13 virtual webcam.
    VirtualWebcam = 1 << 10,
    /// F14 virtual microphone.
    VirtualMic = 1 << 11,
    /// F15 wireless speaker.
    WirelessSpeaker = 1 << 12,
    /// F16 full cross-device cursor (seamless boundary crossing).
    KvmFull = 1 << 13,
    /// F16 fallback: trackpad-style relative relay only.
    KvmTrackpad = 1 << 14,
    /// F17 media control (MPRIS / MediaSession).
    Media = 1 << 15,
    /// F19 find-my-device.
    FindDevice = 1 << 16,
    /// F20 battery dashboard.
    Battery = 1 << 17,
    /// F21 automations engine.
    Automations = 1 << 18,
    /// F22 quick actions.
    QuickActions = 1 << 19,
    /// F23 local web portal.
    WebPortal = 1 << 20,
    /// F24 theming settings sync.
    Theming = 1 << 21,
}

/// A set of capability flags, stored as a single u64 (8 bytes — intentionally
/// small: it is carried in every mDNS TXT record and pairing message).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CapSet(u64);

impl CapSet {
    /// An empty set (no capabilities).
    pub const fn empty() -> Self {
        Self(0)
    }

    /// Returns this set with `cap` added (builder style, allocation-free).
    pub const fn with(self, cap: Caps) -> Self {
        Self(self.0 | cap as u64)
    }

    /// True when `cap` is present in this set.
    pub const fn has(&self, cap: Caps) -> bool {
        self.0 & (cap as u64) != 0
    }

    /// Raw bits (for wire encoding).
    pub const fn bits(&self) -> u64 {
        self.0
    }

    /// Rebuild a set from raw bits (wire decoding).
    pub const fn from_bits(bits: u64) -> Self {
        Self(bits)
    }

    /// Human-readable flag names, in declaration order (for UI + logs).
    pub fn names(&self) -> Vec<&'static str> {
        const ALL: &[(Caps, &str)] = &[
            (Caps::Clipboard, "clipboard"),
            (Caps::Notifications, "notifications"),
            (Caps::Files, "files"),
            (Caps::InputInjection, "input_injection"),
            (Caps::ForegroundApp, "foreground_app"),
            (Caps::Power, "power"),
            (Caps::TaskManager, "task_manager"),
            (Caps::Calls, "calls"),
            (Caps::ScreenMirror, "screen_mirror"),
            (Caps::ExtendedDisplay, "extended_display"),
            (Caps::VirtualWebcam, "virtual_webcam"),
            (Caps::VirtualMic, "virtual_mic"),
            (Caps::WirelessSpeaker, "wireless_speaker"),
            (Caps::KvmFull, "kvm_full"),
            (Caps::KvmTrackpad, "kvm_trackpad"),
            (Caps::Media, "media"),
            (Caps::FindDevice, "find_device"),
            (Caps::Battery, "battery"),
            (Caps::Automations, "automations"),
            (Caps::QuickActions, "quick_actions"),
            (Caps::WebPortal, "web_portal"),
            (Caps::Theming, "theming"),
        ];
        ALL.iter()
            .filter(|(c, _)| self.has(*c))
            .map(|(_, n)| *n)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_and_query() {
        let caps = CapSet::empty().with(Caps::Clipboard).with(Caps::Files);
        assert!(caps.has(Caps::Clipboard));
        assert!(caps.has(Caps::Files));
        assert!(!caps.has(Caps::VirtualWebcam));
    }

    #[test]
    fn bits_roundtrip() {
        let caps = CapSet::from_bits(Caps::KvmFull as u64 | Caps::Battery as u64);
        assert_eq!(
            caps,
            CapSet::empty().with(Caps::KvmFull).with(Caps::Battery)
        );
        assert_eq!(CapSet::from_bits(caps.bits()), caps);
    }

    #[test]
    fn mutually_exclusive_kvm_modes_both_expose() {
        // Trackpad fallback must be advertised separately from full KVM.
        let degraded = CapSet::empty().with(Caps::KvmTrackpad);
        assert!(!degraded.has(Caps::KvmFull));
        assert_eq!(degraded.names(), vec!["kvm_trackpad"]);
    }

    #[test]
    fn empty_set_has_no_names() {
        assert!(CapSet::empty().names().is_empty());
        assert_eq!(CapSet::default(), CapSet::empty());
    }
}
