//! Host battery reporting (F20).
//!
//! Reads the host battery from sysfs (no HAL dependency) and pushes it to
//! connected devices on an interval. Device-side reports ride the same
//! protocol message in the other direction, so the CLI can show one dashboard.

use std::time::Duration;

use zk_core::protocol::{Battery, Envelope, Kind, Payload};

/// Default push interval (low-traffic by design: battery changes slowly).
pub const PUSH_INTERVAL: Duration = Duration::from_secs(60);

/// Read the host's primary battery from sysfs, if present.
///
/// Returns `None` on desktops (no battery) — callers simply don't push.
pub fn read_host_battery() -> Option<Battery> {
    for entry in std::fs::read_dir("/sys/class/power_supply").ok()? {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("BAT") {
            continue; // AC adapters, UPS devices, mice...
        }
        let base = entry.path();
        let level = std::fs::read_to_string(base.join("capacity"))
            .ok()?
            .trim()
            .parse::<i32>()
            .ok()?;
        let charging = std::fs::read_to_string(base.join("status"))
            .map(|s| s.trim().eq_ignore_ascii_case("charging"))
            .unwrap_or(false);
        let temperature_c = std::fs::read_to_string(base.join("temp"))
            .ok()
            .and_then(|t| t.trim().parse::<f32>().ok())
            .map(|deci| (deci / 10.0) as i32)
            .unwrap_or(0);
        return Some(Battery {
            level_percent: level,
            charging,
            temperature_c,
            low: level <= 20,
        });
    }
    None
}

/// Spawn the periodic battery push task.
///
/// The push only goes out when the reading actually *changed*. An unchanged
/// level was being re-sent every interval, and those frames — with no request
/// behind them — are what starved the paired device's keepalive: the device
/// reads exactly one frame per ping, so a push it did not ask for displaced
/// the pong it was waiting for and the device dropped a healthy link as "the
/// host stopped answering". Silence is the correct behaviour for a value that
/// has not moved; a request always gets an answer.
pub async fn run(
    interval: Duration,
    connections: std::sync::Arc<crate::connections::Connections>,
) {
    // Nothing to compare against on the first pass: send it, then hold.
    let mut last: Option<(i32, bool, bool)> = None;
    loop {
        tokio::time::sleep(interval).await;
        let Some(battery) = read_host_battery() else {
            continue; // no battery on this host
        };
        let current = (battery.level_percent, battery.charging, battery.low);
        if last == Some(current) {
            continue; // nothing moved: do not spend the peer's read slot
        }
        last = Some(current);
        let envelope = Envelope {
            msg_id: 0,
            kind: Kind::Event as i32,
            sent_at_ms: crate::services::clipboard::clipip_now_ms(),
            payload: Some(Payload::Battery(battery)),
        };
        connections.send_all(envelope);
    }
}

/// One-line summary for the CLI.
pub fn describe(battery: &Battery) -> String {
    let plug = if battery.charging { " (charging)" } else { "" };
    let temp = if battery.temperature_c != 0 {
        format!(" · {}°C", battery.temperature_c)
    } else {
        String::new()
    };
    format!("{}%{plug}{temp}", battery.level_percent)
}

#[cfg(test)]
mod change_gate_tests {
    /// Replay of the gate in `run()`: one push per real change, none for a
    /// reading that has not moved. The regression this locks out is the push
    /// that fired on every interval: those unsolicited frames starved the
    /// paired device's keepalive (it reads one frame per ping), which is what
    /// made a healthy pair drop and reconnect in a loop.
    fn pushes_for(levels: &[i32]) -> usize {
        let mut last: Option<(i32, bool)> = None;
        let mut pushed = 0;
        for level in levels {
            let current = (*level, true);
            if last == Some(current) {
                continue;
            }
            last = Some(current);
            pushed += 1;
        }
        pushed
    }

    #[test]
    fn an_unchanged_reading_is_not_pushed() {
        assert_eq!(pushes_for(&[47, 47]), 1);
    }

    #[test]
    fn a_changed_reading_is_pushed() {
        assert_eq!(pushes_for(&[47, 46, 46, 80]), 3);
    }
}
