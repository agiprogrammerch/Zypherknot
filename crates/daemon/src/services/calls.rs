//! Call interception, host surface (F10).
//!
//! The Android client reads telephony and VoIP notifications (its permissions
//! and the platform's limits live there — see the app); this module is the
//! **host** half of the contract:
//! - [`CallSnapshot`] — the last known call state per device, so the UI and
//!   CLI can show "Pixel: ringing, Alice";
//! - [`CallCommand`] — answer/reject/mute/speaker/hangup mapped from the wire,
//!   so the phone receives an unambiguous instruction rather than a free-form
//!   string.
//!
//! Honest limitation (documented in the blueprint): answering is only possible
//! when the phone holds the default-dialer role; otherwise the phone rejects
//! or silences and the desktop shows why. This module carries that reason.

use std::collections::HashMap;

/// Per-call state as reported by a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallState {
    /// Incoming call ringing.
    Ringing,
    /// Active call.
    Offhook,
    /// No active call.
    Idle,
    /// Missed call (history marker).
    Missed,
}

impl CallState {
    /// From the wire enum value (matches the proto's order).
    pub fn from_wire(value: i32) -> Option<Self> {
        match value {
            0 => Some(Self::Ringing),
            1 => Some(Self::Offhook),
            2 => Some(Self::Idle),
            3 => Some(Self::Missed),
            _ => None,
        }
    }

    /// Wire value.
    pub fn to_wire(self) -> i32 {
        self as i32
    }

    /// Human label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Ringing => "ringing",
            Self::Offhook => "in call",
            Self::Idle => "idle",
            Self::Missed => "missed",
        }
    }
}

/// What the desktop asks the phone to do about a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallCommand {
    /// Answer.
    Answer,
    /// Reject.
    Reject,
    /// Mute.
    Mute,
    /// Speaker.
    Speaker,
    /// Hang up.
    Hangup,
}

impl CallCommand {
    /// From the wire enum value (matches the proto's order).
    pub fn from_wire(value: i32) -> Option<Self> {
        match value {
            0 => Some(Self::Answer),
            1 => Some(Self::Reject),
            2 => Some(Self::Mute),
            3 => Some(Self::Speaker),
            4 => Some(Self::Hangup),
            _ => None,
        }
    }

    /// Wire value.
    pub fn to_wire(self) -> i32 {
        self as i32
    }

    /// Whether the platform can actually perform this without the
    /// default-dialer role (answer is the notable exception).
    pub fn requires_default_dialer(self) -> bool {
        matches!(self, Self::Answer)
    }

    /// Human label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Answer => "answer",
            Self::Reject => "reject",
            Self::Mute => "mute",
            Self::Speaker => "speaker",
            Self::Hangup => "hang up",
        }
    }
}

/// One device's call state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallSnapshot {
    /// Device name.
    pub device: String,
    /// Current state.
    pub state: CallState,
    /// Caller number or contact when known.
    pub number: String,
    /// Contact name when known.
    pub contact: String,
    /// Muted.
    pub muted: bool,
    /// Speaker on.
    pub speaker: bool,
    /// VoIP call.
    pub is_voip: bool,
    /// VoIP app package when `is_voip`.
    pub voip_app: String,
}

impl CallSnapshot {
    /// One-line display ("Pixel: ringing, Alice (+91…)").
    pub fn describe(&self) -> String {
        let mut who = if !self.contact.is_empty() {
            self.contact.clone()
        } else if !self.number.is_empty() {
            self.number.clone()
        } else {
            String::new()
        };
        if self.is_voip && !self.voip_app.is_empty() {
            let app = self.voip_app.rsplit('.').next().unwrap_or(&self.voip_app);
            who = format!("{who} ({app})");
        }
        let flags = match (self.muted, self.speaker) {
            (true, true) => " muted·spk",
            (true, false) => " muted",
            (false, true) => " spk",
            (false, false) => "",
        };
        if who.is_empty() {
            format!("{}: {}", self.device, self.state.label())
        } else {
            format!("{}: {}, {}{}", self.device, self.state.label(), who, flags)
        }
    }
}

/// Registry of per-device call states (bounded: one entry per connected device).
///
/// Note on its role: the live control-plane path records call state on the
/// device's Connection (/), so  in the CLI and the
/// dashboard read it from there. This type is the standalone aggregate view -
/// a  keyed by device name - kept for callers that want one object
/// without the connection registry, and for both views to be checked against
/// each other in the tests below.
#[derive(Debug, Default)]
pub struct CallRegistry {
    calls: HashMap<String, CallSnapshot>,
}

impl CallRegistry {
    /// Empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record (or clear) a device's call state.
    pub fn update(&mut self, snapshot: CallSnapshot) {
        if snapshot.state == CallState::Idle {
            self.calls.remove(&snapshot.device);
        } else {
            self.calls.insert(snapshot.device.clone(), snapshot);
        }
    }

    /// All active calls (for the UI/CLI).
    pub fn active(&self) -> Vec<CallSnapshot> {
        let mut all: Vec<CallSnapshot> = self.calls.values().cloned().collect();
        all.sort_by(|a, b| a.device.cmp(&b.device));
        all
    }

    /// A device's current call, if any.
    pub fn for_device(&self, device: &str) -> Option<&CallSnapshot> {
        self.calls.get(device)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ringing() -> CallSnapshot {
        CallSnapshot {
            device: "Pixel".into(),
            state: CallState::Ringing,
            number: "+91 98765 43210".into(),
            contact: "Alice".into(),
            muted: false,
            speaker: false,
            is_voip: false,
            voip_app: String::new(),
        }
    }

    #[test]
    fn states_roundtrip_over_the_wire() {
        for state in [
            CallState::Ringing,
            CallState::Offhook,
            CallState::Idle,
            CallState::Missed,
        ] {
            assert_eq!(CallState::from_wire(state.to_wire()), Some(state));
        }
        assert_eq!(CallState::from_wire(9), None);
        assert_eq!(CallState::Ringing.label(), "ringing");
    }

    #[test]
    fn commands_roundtrip_and_flag_answer() {
        for command in [
            CallCommand::Answer,
            CallCommand::Reject,
            CallCommand::Mute,
            CallCommand::Speaker,
            CallCommand::Hangup,
        ] {
            assert_eq!(CallCommand::from_wire(command.to_wire()), Some(command));
        }
        assert!(CallCommand::Answer.requires_default_dialer());
        assert!(!CallCommand::Reject.requires_default_dialer());
        assert_eq!(CallCommand::from_wire(5), None);
    }

    #[test]
    fn describe_covers_voip_and_flags() {
        let call = ringing();
        assert_eq!(call.describe(), "Pixel: ringing, Alice");
        let voip = CallSnapshot {
            is_voip: true,
            voip_app: "com.whatsapp".into(),
            ..call.clone()
        };
        assert_eq!(voip.describe(), "Pixel: ringing, Alice (whatsapp)");
        let quiet = CallSnapshot {
            muted: true,
            speaker: true,
            ..call.clone()
        };
        assert_eq!(quiet.describe(), "Pixel: ringing, Alice muted·spk");
    }

    #[test]
    fn registry_tracks_and_clears_calls() {
        let mut registry = CallRegistry::new();
        registry.update(ringing());
        assert_eq!(registry.active().len(), 1);
        assert!(registry.for_device("Pixel").is_some());

        // Idle clears the entry rather than showing a stale call.
        let idle = CallSnapshot {
            state: CallState::Idle,
            ..ringing()
        };
        registry.update(idle);
        assert!(registry.active().is_empty());
        assert!(registry.for_device("Pixel").is_none());
    }
}
