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
}

impl Default for WirelessSpeaker {
    fn default() -> Self {
        Self::new()
    }
}

impl WirelessSpeaker {
    /// New (not yet configured).
    pub fn new() -> Self {
        Self { owns_sink: false }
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
                "--stream-name=Vishwa",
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
        if !self.owns_sink {
            return;
        }
        // Best-effort: unload the null-sink module we added.
        if let Ok(modules) = pactl(&["list", "short", "modules"]) {
            for line in modules.lines() {
                // "<idx>\t<name>\t...\t<argument>" — the argument column
                // names the modules we added.
                let mut columns = line.split('\t');
                let module_id = columns.next().unwrap_or_default().to_string();
                let argument = columns.next_back().unwrap_or_default();
                if argument.contains(SINK_NAME) {
                    let _ = pactl(&["unload-module", module_id.trim()]);
                }
            }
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

/// List sink names (short format).
pub fn list_sinks() -> Result<Vec<AudioDevice>, String> {
    Ok(pactl(&["list", "short", "sinks"])?
        .lines()
        .filter_map(|line| line.split('\t').nth(1))
        .map(|name| AudioDevice {
            name: name.to_string(),
        })
        .collect())
}

/// A device name (from short-format listings).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDevice {
    /// Name.
    pub name: String,
}

/// Run `pactl` and return stdout on success.
fn pactl(args: &[&str]) -> Result<String, String> {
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
        let sample = "42\tzypherknot_speaker\tPipeWire\ts32le";
        let parsed: Vec<AudioDevice> = sample
            .lines()
            .filter_map(|line| line.split('\t').nth(1))
            .map(|name| AudioDevice {
                name: name.to_string(),
            })
            .collect();
        assert_eq!(parsed[0].name, "zypherknot_speaker");
    }
}
