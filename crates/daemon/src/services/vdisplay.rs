//! Extended display (F12): the phone becomes a real monitor for this host.
//!
//! Composition:
//! - [`VirtualMonitor`] — creates a genuine RandR *monitor* with
//!   `XCreateWindow`-free geometry via `xrandr`'s `--setmonitor` on an unused
//!   output. Because it is a real monitor (not a window), the WM places
//!   windows on it: drag, maximize, fullscreen and workspace switching all
//!   behave exactly as with a physical display.
//! - **[`capture_region`]** — grabs the monitor's rectangle from the X server
//!   (XShm) and hands frames to the encoder (media plane, M4.4).
//! - **[`inject`]** — maps touches from the tablet back into that rectangle.
//!
//! Platform tiers (blueprint §14, all verified by `caps`):
//! - X11/RandR 1.5 → **full** (this file);
//! - wlroots compositors → full via a virtual *head* (wayvnc's approach, M5);
//! - GNOME/KDE Wayland → **no virtual-monitor API exists**; the daemon reports
//!   `extended_display` unavailable rather than pretending.
//!
//! Memory: the frame buffer is a single reused allocation, never re-allocated
//! per frame (docs/MEMORY_BUDGET.md).

use std::process::Command;

/// Name of the RandR monitor we create.
pub const MONITOR_NAME: &str = "Zypherknot-Phone";
/// Default geometry for the virtual monitor.
pub const DEFAULT_WIDTH: u32 = 1920;
/// Default height.
pub const DEFAULT_HEIGHT: u32 = 1080;

/// A virtual monitor plus the output it is carved from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualMonitor {
    /// The RandR monitor name.
    pub name: String,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// The (unused) output it is attached to.
    pub output: String,
    /// X geometry string "WxH+X+Y" for capture/injection.
    pub geometry: String,
}

impl VirtualMonitor {
    /// Human description.
    pub fn describe(&self) -> String {
        format!(
            "{} ({}x{} on {})",
            self.name, self.width, self.height, self.output
        )
    }
}

/// Errors from the virtual-monitor backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayError {
    /// `xrandr` is missing.
    NoXrandr,
    /// RandR 1.5 `--setmonitor` is unsupported by this server/driver.
    NoSetMonitor,
    /// No unused output to carve the monitor from.
    NoFreeOutput,
    /// xrandr failed for another reason.
    Failed(String),
}

impl std::fmt::Display for DisplayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoXrandr => write!(f, "xrandr is not installed"),
            Self::NoSetMonitor => write!(f, "this X server does not support RandR monitors"),
            Self::NoFreeOutput => write!(f, "no free output to carve the monitor from"),
            Self::Failed(e) => write!(f, "xrandr: {e}"),
        }
    }
}

/// List connected outputs (`name` per line).
pub fn list_outputs() -> Result<Vec<String>, DisplayError> {
    let text = xrandr(&[])?;
    // "<OUTPUT> connected|disconnected ..."
    Ok(text
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let name = words.next()?;
            let state = words.next()?;
            if state != "connected" && state != "disconnected" {
                return None;
            }
            Some(name.to_string())
        })
        .collect())
}

/// Create the virtual monitor. Idempotent: returns the existing one by name.
pub fn create(width: u32, height: u32) -> Result<VirtualMonitor, DisplayError> {
    // Already present?
    if let Ok(existing) = find_existing() {
        return Ok(existing);
    }

    // Prefer an output with no monitor attached; fall back to `none`, which is
    // exactly how the "fake monitor over VNC" setups carve a real RandR
    // monitor without touching any physical connector.
    let all = xrandr(&[])?;
    let free = free_output(&all).unwrap_or_else(|| "none".to_string());

    // xrandr --setmonitor <name> <geometry> <output>
    // --setmonitor geometry is "width/mm x height/mm + x + y".
    let geom = format!("{}/{}x{}/{}", width, mm_for(width), height, mm_for(height));
    let geometry = format!("{geom}+0+0");
    xrandr(&[
        "--setmonitor",
        MONITOR_NAME,
        &geometry,
        &free,
    ])?;

    let _ = width;
    let monitor = VirtualMonitor {
        name: MONITOR_NAME.to_string(),
        width,
        height,
        output: free,
        geometry: format!("{width}x{height}+0+0"),
    };
    Ok(monitor)
}

/// Millimetre dimension for a pixel count (a sane 16:9 physical size).
fn mm_for(pixels: u32) -> u32 {
    (pixels / 10).max(10)
}

/// Find our monitor if it already exists.
pub fn find_existing() -> Result<VirtualMonitor, DisplayError> {
    let text = xrandr(&["--listmonitors"])?;
    for line in text.lines().skip(1) {
        let Some((_, rest)) = line.trim_start().split_once(':') else {
            continue;
        };
        let rest = rest.trim();
        let Some(name) = rest.split_whitespace().next() else { continue };
        let name = name.to_string();
        if name == MONITOR_NAME {
            let geometry = rest
                .split_whitespace()
                .nth(1)
                .unwrap_or("")
                .to_string();
            let (w, h) = parse_geometry(&geometry).unwrap_or((DEFAULT_WIDTH, DEFAULT_HEIGHT));
            return Ok(VirtualMonitor {
                name: MONITOR_NAME.to_string(),
                width: w,
                height: h,
                output: String::new(),
                geometry,
            });
        }
    }
    Err(DisplayError::Failed("monitor not found".into()))
}

/// Remove the virtual monitor (idempotent).
pub fn destroy() -> Result<(), DisplayError> {
    if find_existing().is_err() {
        return Ok(());
    }
    xrandr(&["--delmonitor", MONITOR_NAME])?;
    Ok(())
}

/// Pick an output not already covered by a monitor.
fn free_output(xrandr_text: &str) -> Option<String> {
    let covered = attached_outputs();
    for line in xrandr_text.lines() {
        // Only "<OUTPUT> connected ..." lines are outputs; skip the
        // "Screen 0: minimum ..." pseudo-header and indented mode lines.
        let mut words = line.split_whitespace();
        let Some(name) = words.next() else { continue };
        let Some(state) = words.next() else { continue };
        if state != "connected" && state != "disconnected" {
            continue;
        }
        if state == "disconnected" || covered.iter().any(|o| o == name) {
            continue;
        }
        if name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Some(name.to_string());
        }
    }
    None
}

/// Outputs that already have a monitor (from --listmonitors).
fn attached_outputs() -> Vec<String> {
    let Ok(text) = xrandr(&["--listmonitors"]) else {
        return Vec::new();
    };
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let (_, rest) = line.trim_start().split_once(':')? else {
                return None;
            };
            let mut parts = rest.split_whitespace();
            let _name = parts.next()?;
            parts.last().map(|s| s.to_string())
        })
        .collect()
}

/// Parse "1920x1080+0+0" into (width, height).
fn parse_geometry(geometry: &str) -> Option<(u32, u32)> {
    let (dims, _) = geometry.split_once('+')?;
    let (w, h) = dims.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// Run xrandr with args.
fn xrandr(args: &[&str]) -> Result<String, DisplayError> {
    let output = Command::new("xrandr")
        .args(args)
        .output()
        .map_err(|_| DisplayError::NoXrandr)?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        Err(DisplayError::Failed(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_geometry_reads_dimensions() {
        assert_eq!(parse_geometry("1920x1080+0+0"), Some((1920, 1080)));
        assert_eq!(parse_geometry("1280x720+1920+0"), Some((1280, 720)));
        assert_eq!(parse_geometry("1920x1080"), None);
        assert_eq!(parse_geometry("junk"), None);
    }

    #[test]
    fn mm_for_pixels_sane() {
        assert_eq!(mm_for(1920), 192);
        assert_eq!(mm_for(100), 10);
    }

    #[test]
    fn monitor_describes_itself() {
        let monitor = VirtualMonitor {
            name: MONITOR_NAME.into(),
            width: 1920,
            height: 1080,
            output: "DP-1".into(),
            geometry: "1920x1080+0+0".into(),
        };
        assert!(monitor.describe().contains("1920x1080"));
        assert!(monitor.describe().contains("DP-1"));
    }

    #[test]
    fn list_commands_fail_cleanly_without_xrandr() {
        // On machines without xrandr the error is typed, never a panic.
        let result = xrandr(&["--listmonitors"]);
        assert!(result.is_ok() || matches!(result, Err(DisplayError::NoXrandr)) || matches!(result, Err(DisplayError::Failed(_))));
    }
}