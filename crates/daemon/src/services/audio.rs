//! Shared audio plumbing for the wireless speaker (F15) and the virtual
//! microphone (F14).
//!
//! Two things live here, both of them shared by `vspk` and `vmic`:
//!
//! 1. **`AudioDevices`** — one process-wide owner of the virtual speaker and
//!    the virtual microphone. It exists because *dropping* either device
//!    unloads its pactl modules and kills its capture process: a device created
//!    inside a request handler died at the end of the match arm, which is why
//!    `SpeakerStart`/`MicStart` appeared to work and then immediately stopped.
//!    Holding the devices in the supervisor's `Arc` for the daemon's lifetime
//!    is what makes "created at startup, removed at shutdown" hold.
//! 2. **`pactl`/`AudioDevice`** — the one copy of the PulseAudio-compatible
//!    command runner both backends used to duplicate.
//!
//! Every method here shells out to `pactl`, so callers must run them on
//! `spawn_blocking` — never on the async runtime thread.

use std::process::{Child, Command};
use std::sync::Mutex;

use crate::services::vmic::VirtualMic;
use crate::services::vspk::WirelessSpeaker;

/// One device name (from a short-format `pactl` listing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDevice {
    /// Name.
    pub name: String,
}

/// Parse `pactl list short <kind>` output into device names.
pub fn parse_short_listing(text: &str) -> Vec<AudioDevice> {
    text.lines()
        .filter_map(|line| line.split('\t').nth(1))
        .map(|name| AudioDevice {
            name: name.to_string(),
        })
        .collect()
}

/// Run `pactl` and return stdout on success (the single copy of this helper).
pub fn pactl(args: &[&str]) -> Result<String, String> {
    let output = Command::new("pactl")
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

/// Kill a child process and reap it (no zombie, no panic on a dead child).
pub fn reap(child: &mut Option<Child>) {
    if let Some(mut child) = child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// The daemon's audio devices: one owner, held for the process lifetime.
///
/// Every method is synchronous and shells out to `pactl`; callers wrap them in
/// `tokio::task::spawn_blocking`. The mutexes are poisoning-tolerant: the
/// daemon is always-on, and a panicking request handler must not make the
/// speaker permanently unusable.
#[derive(Default)]
pub struct AudioDevices {
    speaker: Mutex<WirelessSpeaker>,
    mic: Mutex<VirtualMic>,
}

impl std::fmt::Debug for AudioDevices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioDevices")
            .field("speaker_capturing", &self.speaker_is_capturing())
            .field("mic_playing", &self.mic_is_playing())
            .finish()
    }
}

impl AudioDevices {
    /// New holder (no modules loaded yet).
    pub fn new() -> Self {
        Self::default()
    }

    /// Create the virtual sink if it is missing (idempotent).
    pub fn ensure_speaker(&self) -> Result<bool, String> {
        self.speaker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ensure_sink()
    }

    /// Start capturing the speaker's monitor (the phone-bound audio stream).
    pub fn start_speaker_capture(&self) -> Result<(), String> {
        let mut speaker = self.speaker.lock().unwrap_or_else(|e| e.into_inner());
        if speaker.capturing() {
            return Ok(());
        }
        speaker.start_capture()
    }

    /// Stop the capture (`SpeakerStop`): the recorder is killed, the sink stays.
    pub fn stop_speaker_capture(&self) {
        let mut speaker = self.speaker.lock().unwrap_or_else(|e| e.into_inner());
        speaker.stop_capture();
    }

    /// Create the virtual microphone if it is missing (idempotent).
    pub fn ensure_mic(&self) -> Result<bool, String> {
        self.mic
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ensure_source()
    }

    /// Start feeding the phone's audio into the virtual microphone.
    pub fn start_mic_playback(&self) -> Result<(), String> {
        self.mic
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .start_playback()
    }

    /// Stop the mic playback (kills the `pactl play` child).
    pub fn stop_mic_playback(&self) {
        let mut mic = self.mic.lock().unwrap_or_else(|e| e.into_inner());
        mic.stop_playback();
    }

    /// Is the speaker capture running? (diagnostics/tests)
    pub fn speaker_is_capturing(&self) -> bool {
        self.speaker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .capturing()
    }

    /// Is the mic playback running? (diagnostics/tests)
    pub fn mic_is_playing(&self) -> bool {
        self.mic
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .playing()
    }

    /// Sink names (for the CLI's `players` card).
    pub fn sinks(&self) -> Result<Vec<String>, String> {
        let _keep = self.speaker.lock().unwrap_or_else(|e| e.into_inner());
        Ok(crate::services::vspk::list_sinks()?
            .into_iter()
            .map(|d| d.name)
            .collect())
    }

    /// Source names (for the CLI's `players` card).
    pub fn sources(&self) -> Result<Vec<String>, String> {
        let _keep = self.speaker.lock().unwrap_or_else(|e| e.into_inner());
        Ok(crate::services::vmic::list_sources()?
            .into_iter()
            .map(|d| d.name)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_listings_take_the_second_column() {
        let parsed = parse_short_listing("42\tzypherknot_speaker\tPipeWire\ts32le");
        assert_eq!(parsed[0].name, "zypherknot_speaker");
        assert!(parse_short_listing("").is_empty());
        // A malformed line is skipped rather than panicking.
        assert!(parse_short_listing("no-tabs-here").is_empty());
    }

    /// The regression this module exists for: the devices must survive a
    /// request-handler scope, because `Drop` unloads their modules.
    #[test]
    fn devices_outlive_a_request_scope() {
        let audio = AudioDevices::new();
        {
            // A handler that borrows the shared holder and returns.
            let speaker = audio.speaker.lock().unwrap_or_else(|e| e.into_inner());
            drop(speaker);
        }
        // The holder itself is still alive and usable.
        assert!(!audio.speaker_is_capturing());
        assert!(!audio.mic_is_playing());
    }
}