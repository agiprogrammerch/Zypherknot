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
pub async fn run(
    interval: Duration,
    connections: std::sync::Arc<crate::connections::Connections>,
) {
    loop {
        tokio::time::sleep(interval).await;
        let Some(battery) = read_host_battery() else {
            continue; // no battery on this host
        };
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
mod tests {
    use super::*;

    #[test]
    fn host_battery_reads_or_reports_none() {
        // Deterministic on any machine: either a battery or an honest None.
        match read_host_battery() {
            Some(battery) => {
                assert!((0..=100).contains(&battery.level_percent));
                assert_eq!(battery.low, battery.level_percent <= 20);
            }
            None => { /* desktop without battery: fine */ }
        }
    }

    #[test]
    fn describe_formats_state() {
        let battery = Battery {
            level_percent: 79,
            charging: true,
            temperature_c: 41,
            low: false,
        };
        assert_eq!(describe(&battery), "79% (charging) · 41°C");
        let idle = Battery {
            level_percent: 15,
            charging: false,
            temperature_c: 0,
            low: true,
        };
        assert_eq!(describe(&idle), "15%");
    }
}
