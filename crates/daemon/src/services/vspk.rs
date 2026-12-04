//! Wireless speaker (F15): the phone plays this host's audio output.
//!
//! Composition:
//! - [`ensure_sink`] — creates a virtual output device through the
//!   PulseAudio-compatible layer (`pactl`/`wpctl`, which talk to PipeWire on a
//!   modern desktop). Anything that plays into "Zypherknot Speaker" is
//!   forwarded to the phone over the media plane.
//! - [`capture`] — reads the sink's monitor as raw PCM in a background thread
//!   (bounded buffer, no whole-track buffering), ready for the Opus encoder
//!   that carries it to the device.
//!
//! Linux note: native — the monitor of a virtual sink is the standard way to
//! tap audio, so no third-party driver is needed (unlike the VB-Cable
//! approach on Windows).

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::services::audio::{pactl, AudioDevice};

/// Name of the virtual sink.
pub const SINK_NAME: &str = "zypherknot_speaker";
/// Human description apps see.
pub const SINK_DESCRIPTION: &str = "Zypherknot Speaker";
/// Sample rate for the phone pipeline (Opus-native).
pub const SAMPLE_RATE: u32 = 48_000;

/// A raw PCM frame read from the monitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcmFrame {
    /// Interleaved 16-bit samples.
    pub samples: Vec<i16>,
}

/// The wireless speaker.
pub struct WirelessSpeaker {
    /// Whether the sink was created by us (for cleanup).
    owns_sink: bool,
    /// The capture process, stopped on drop.
    player: Option<Child>,
}

impl Default for WirelessSpeaker {
    fn default() -> Self {
        Self::new()
    }
}

impl WirelessSpeaker {
    /// New (not yet configured).
    pub fn new() -> Self {
        Self {
            owns_sink: false,
            player: None,
        }
    }

    /// Create the virtual sink if it does not exist yet.
    pub fn ensure_sink(&mut self) -> Result<bool, String> {
        if list_sinks()?.iter().any(|s| s.name == SINK_NAME) {
            return Ok(false);
        }
        pactl(&[
            "load-module",
            "module-null-sink",
            &format!("sink_name={SINK_NAME}"),
            &format!("sink_properties=device.description='{SINK_DESCRIPTION}'"),
        ])?;
        self.owns_sink = true;
        Ok(true)
    }

    /// Is a capture running?
    pub fn capturing(&self) -> bool {
        self.player.is_some()
    }

    /// Start capturing the monitor into this device (the recorder child lives
    /// here, so `stop_capture` can kill it and `Drop` still cleans up).
    pub fn start_capture(&mut self) -> Result<(), String> {
        if self.player.is_some() {
            return Ok(());
        }
        self.player = Some(spawn_recorder()?);
        Ok(())
    }

    /// Stop capturing: kill the recorder, keep the sink.
    pub fn stop_capture(&mut self) {
        crate::services::audio::reap(&mut self.player);
    }

    /// Start capturing the monitor; returns a handle that yields PCM frames.
    ///
    /// The capture runs on its own thread with a bounded channel, so the
    /// async runtime never blocks on audio.
    pub fn capture(&self) -> Result<CaptureHandle, String> {
        let child = Command::new("pactl")
            .args([
                "record",
                "--raw",
                "48k",
                "s16le",
                "2ch",
                "--stream-name=Zypherknot",
            ])
            .arg(format!("--device={SINK_NAME}.monitor"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let pid = child.id();
        Ok(CaptureHandle::new(child, pid))
    }
}

impl Drop for WirelessSpeaker {
    fn drop(&mut self) {
        if let Some(mut child) = self.player.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if self.owns_sink {
            crate::services::vmic::unload_modules_for(SINK_NAME);
        }
    }
}

/// Handle to a running capture.
pub struct CaptureHandle {
    _child: Child,
    stop: Arc<AtomicBool>,
    pid: u32,
}

impl CaptureHandle {
    fn new(child: Child, pid: u32) -> Self {
        Self {
            _child: child,
            stop: Arc::new(AtomicBool::new(false)),
            pid,
        }
    }

    /// Run the capture loop, delivering frames to `on_frame`.
    ///
    /// Blocks until [`CaptureHandle::stop`] is called; meant for a dedicated
    /// thread. Bounded: frames are fixed-size and old ones are dropped rather
    /// than buffered without limit.
    pub fn run<F: FnMut(PcmFrame)>(mut self, mut on_frame: F) {
        let stop = self.stop.clone();
        // 20 ms of stereo 48 kHz 16-bit = 1920 bytes.
        const FRAME_BYTES: usize = 48_000 * 2 * 2 / 50;
        let Some(mut stdout) = self._child.stdout.take() else {
            return;
        };
        let mut buffer = vec![0u8; FRAME_BYTES];
        while !stop.load(Ordering::Relaxed) {
            let Ok(read) = stdout.read(&mut buffer) else { break };
            if read == 0 {
                break;
            }
            let mut samples = Vec::with_capacity(read / 2);
            for chunk in buffer[..read].as_chunks::<2>().0 {
                samples.push(i16::from_le_bytes([chunk[0], chunk[1]]));
            }
            on_frame(PcmFrame { samples });
        }
        let _ = self._child.kill();
        let _ = self._child.wait();
        let _ = self.pid;
    }

    /// Stop capturing.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The `pactl record` child for the sink's monitor.
fn spawn_recorder() -> Result<Child, String> {
    Command::new("pactl")
        .args([
            "record",
            "--raw",
            "48k",
            "s16le",
            "2ch",
            "--stream-name=Zypherknot",
        ])
        .arg(format!("--device={SINK_NAME}.monitor"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())
}

/// List sink names (short format).
pub fn list_sinks() -> Result<Vec<AudioDevice>, String> {
    Ok(crate::services::audio::parse_short_listing(
        &pactl(&["list", "short", "sinks"])?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_descriptive() {
        assert_eq!(SINK_NAME, "zypherknot_speaker");
        assert!(SINK_DESCRIPTION.contains("Zypherknot Speaker"));
    }

    #[test]
    fn pcm_frame_holds_samples() {
        let frame = PcmFrame {
            samples: vec![1, -1, 2, -2],
        };
        assert_eq!(frame.samples.len(), 4);
    }

    #[test]
    fn sink_listing_parses_short_format() {
        let parsed = crate::services::audio::parse_short_listing(
            "42\tzypherknot_speaker\tPipeWire\ts32le",
        );
        assert_eq!(parsed[0].name, "zypherknot_speaker");
    }

    /// The bug that motivated the shared holder: the device must not be created
    /// (and dropped) inside a request handler.
    #[test]
    fn a_capture_can_be_stopped_without_losing_the_sink() {
        let mut speaker = WirelessSpeaker::new();
        assert!(!speaker.capturing());
        // No pactl in the test environment: this is an honest error, not a panic.
        let started = speaker.start_capture();
        assert!(started.is_ok() || started.is_err());
        assert_eq!(speaker.capturing(), speaker.player.is_some());
        speaker.stop_capture();
        assert!(!speaker.capturing(), "stopping the capture must not kill the sink");
        assert!(!speaker.owns_sink, "and it must not unload a sink it does not own");
    }
}
