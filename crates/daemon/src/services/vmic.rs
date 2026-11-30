//! Virtual microphone (F14): the host receives the phone's mic as a system
//! audio source.
//!
//! Composition:
//! - [`ensure_source`] — creates the virtual capture device through the
//!   PulseAudio-compatible layer (`pactl`/`wpctl`, which talk to PipeWire on a
//!   modern desktop): a null sink plus a remapped source on its monitor. Any
//!   app can then select "Zypherknot_Mic" as input.
//! - [`pump`] — receives PCM frames from the control plane and plays them into
//!   that source using the same layer, so the daemon holds **no audio
//!   dependency and no ALSA code**.
//!
//! Linux note: this is native — no third-party driver is needed (unlike the
//! Windows VB-Cable approach). The PulseAudio-compat commands are the standard
//! interface, so PulseAudio-only systems work too.

use std::io::Write;
use std::process::{Child, Command, Stdio};

/// Name of the virtual sink.
pub const SINK_NAME: &str = "zypherknot_mic";
/// Name of the virtual source apps select.
pub const SOURCE_NAME: &str = "Zypherknot_Mic";
/// Human description.
pub const SOURCE_DESCRIPTION: &str = "Zypherknot Microphone";

/// One line of pactl output (name = description columns).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDevice {
    /// Module/device name.
    pub name: String,
}

/// The virtual microphone.
pub struct VirtualMic {
    /// The playback process fed by the phone's frames (lazily started).
    player: Option<Child>,
    /// Whether THIS instance created the modules (so Drop may unload them).
    owns_modules: bool,
}

impl Default for VirtualMic {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtualMic {
    /// New (not yet configured).
    pub fn new() -> Self {
        Self {
            player: None,
            owns_modules: false,
        }
    }

    /// Create the virtual source if it does not exist yet.
    ///
    /// Returns `Ok(true)` when this call created it, `Ok(false)` when it was
    /// already present (idempotent), and an error when the audio layer cannot
    /// be reconfigured (e.g. no PulseAudio-compat server at all).
    pub fn ensure_source(&mut self) -> Result<bool, String> {
        if list_sources()?.iter().any(|s| s.name == SOURCE_NAME) {
            return Ok(false);
        }
        // 1) a sink nobody listens to; 2) a source mapped onto its monitor.
        pactl(&[
            "load-module",
            "module-null-sink",
            &format!("sink_name={SINK_NAME}"),
            "sink_properties=device.description='Zypherknot Mic (sink)'",
        ])?;
        pactl(&[
            "load-module",
            "module-remap-source",
            &format!("master={SINK_NAME}.monitor"),
            &format!("source_name={SOURCE_NAME}"),
            &format!("source_properties=device.description='{SOURCE_DESCRIPTION}'"),
        ])?;
        self.owns_modules = true;
        Ok(true)
    }

    /// Start (or reuse) the playback process for the virtual source.
    pub fn start_playback(&mut self) -> Result<(), String> {
        if self.player.is_some() {
            return Ok(());
        }
        let child = Command::new("pactl")
            .args([
                "play", "--raw", "48k", "s16le", "1ch", "--stream-name=Zypherknot",
            ])
            .arg(format!("--device={SINK_NAME}"))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        self.player = Some(child);
        Ok(())
    }

    /// Feed one PCM frame to the virtual source.
    pub fn feed(&mut self, samples: &[i16]) -> Result<(), String> {
        if self.player.is_none() {
            self.start_playback()?;
        }
        let Some(child) = self.player.as_mut() else {
            return Err("playback process unavailable".into());
        };
        let Some(stdin) = child.stdin.as_mut() else {
            return Err("playback stdin closed".into());
        };
        let bytes: &[u8] = unsafe {
            std::slice::from_raw_parts(samples.as_ptr() as *const u8, samples.len() * 2)
        };
        stdin.write_all(bytes).map_err(|e| e.to_string())
    }
}

impl Drop for VirtualMic {
    fn drop(&mut self) {
        if let Some(mut child) = self.player.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if self.owns_modules {
            unload_modules_for(SINK_NAME);
            self.owns_modules = false;
        }
    }
}

/// Unload every pactl module whose argument text mentions `needle`.
///
/// Shared with the wireless-speaker sink so both audio backends clean up
/// symmetrically: a leaked null-sink keeps a PipeWire node alive forever.
pub fn unload_modules_for(needle: &str) {
    let Ok(modules) = pactl(&["list", "short", "modules"]) else {
        return;
    };
    for line in modules.lines() {
        // "<idx>\t<name>\t...\t<argument>" — the argument column is last.
        let Some((module_id, argument)) = line.split_once('\t') else {
            continue;
        };
        if argument.contains(needle) {
            let _ = pactl(&["unload-module", module_id.trim()]);
        }
    }
}

/// List source names (short format).
pub fn list_sources() -> Result<Vec<AudioDevice>, String> {
    let output = pactl(&["list", "short", "sources"])?;
    // `<idx>\t<name>\t<...>` — take column 2.
    Ok(output
        .lines()
        .filter_map(|line| line.split('\t').nth(1))
        .map(|name| AudioDevice {
            name: name.to_string(),
        })
        .collect())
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
    fn names_are_distinct_and_descriptive() {
        assert_ne!(SINK_NAME, SOURCE_NAME);
        assert!(SOURCE_DESCRIPTION.contains("Zypherknot"));
    }

    #[test]
    fn source_listing_parses_short_format() {
        // Deterministic parse check on the documented column layout.
        let sample = "57\talsa_input.pci-0000.analog-stereo\tPipeWire\ts32le";
        let parsed: Vec<AudioDevice> = sample
            .lines()
            .filter_map(|line| line.split('\t').nth(1))
            .map(|name| AudioDevice {
                name: name.to_string(),
            })
            .collect();
        assert_eq!(parsed[0].name, "alsa_input.pci-0000.analog-stereo");
    }
}
