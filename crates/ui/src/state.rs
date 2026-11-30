//! UI state model: pure formatting of daemon responses into display rows.
//!
//! The GTK layer stays thin (no logic in callbacks), and this part is unit
//! testable without a display — same posture as the rest of the workspace.

use serde_json::Value;

/// One row in a "key → value" info card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfoRow {
    /// Card the row belongs to.
    pub group: &'static str,
    /// Key label.
    pub key: String,
    /// Formatted value.
    pub value: String,
    /// Long values (URIs) are selectable/ellipsized.
    pub wide: bool,
}

/// A paired-device row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRow {
    /// Display name.
    pub name: String,
    /// Shortened fingerprint.
    pub fingerprint: String,
    /// Whether the device is revoked.
    pub revoked: bool,
    /// Whether it is currently connected.
    pub connected: bool,
}

/// A pending-pairing row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRow {
    /// Fingerprint (the id used by approve/reject).
    pub fingerprint: String,
    /// Device name.
    pub name: String,
    /// 6-digit code to compare.
    pub code: String,
    /// Short authentication string to compare.
    pub sas: String,
}

/// A clipboard-history row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipRow {
    /// Revision number.
    pub revision: u64,
    /// "text" or "image".
    pub kind: String,
    /// Relative age ("2m ago") when the timestamp is known.
    pub age: String,
}

/// A transfer row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferRow {
    /// Transfer id.
    pub id: String,
    /// File name.
    pub name: String,
    /// Size in bytes.
    pub size: u64,
    /// Percentage complete.
    pub percent: u64,
    /// "incoming" or "outgoing".
    pub direction: String,
}

/// A battery row (host or device).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatteryRow {
    /// Owner label ("This PC" or a device name).
    pub owner: String,
    /// Percentage.
    pub percent: i64,
    /// Charging state.
    pub charging: bool,
    /// Temperature in °C (0 = unknown/omitted).
    pub temperature_c: i64,
}

/// Shorten a fingerprint for display.
pub fn short_fingerprint(fp: &str) -> String {
    let chars: Vec<char> = fp.chars().collect();
    if chars.len() <= 20 {
        return fp.to_string();
    }
    let head: String = chars[..8].iter().collect();
    let tail: String = chars[chars.len() - 6..].iter().collect();
    format!("{head}…{tail}")
}

/// Human byte count ("1.4 MB").
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[0])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Relative age for a unix-ms timestamp ("2m ago"), or "unknown".
pub fn relative_age(timestamp_ms: u64, now_ms: u64) -> String {
    if timestamp_ms == 0 || now_ms < timestamp_ms {
        return "unknown".into();
    }
    let seconds = (now_ms - timestamp_ms) / 1000;
    match seconds {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", seconds / 60),
        3600..=86399 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86400),
    }
}

/// Info rows from a `status` response.
pub fn status_rows(status: &Value, now_ms: u64) -> Vec<InfoRow> {
    let mut rows = Vec::new();
    rows.push(InfoRow {
        group: "host",
        key: "Session".into(),
        value: status["session"].as_str().unwrap_or("?").to_string(),
        wide: false,
    });
    rows.push(InfoRow {
        group: "host",
        key: "Port".into(),
        value: status["listen_port"].as_u64().unwrap_or(0).to_string(),
        wide: false,
    });
    let fingerprint = status["fingerprint"].as_str().unwrap_or("");
    rows.push(InfoRow {
        group: "host",
        key: "Fingerprint".into(),
        value: if fingerprint.is_empty() {
            "(unknown)".into()
        } else {
            short_fingerprint(fingerprint)
        },
        wide: true,
    });

    // Paired devices.
    let connected: Vec<String> = status["connected_devices"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    if let Some(devices) = status["paired_devices"].as_array() {
        for device in devices {
            let fingerprint = device["fingerprint"].as_str().unwrap_or("").to_string();
            let seen = relative_age(
                device["last_seen_ms"].as_u64().unwrap_or(0),
                now_ms,
            );
            rows.push(InfoRow {
                group: "devices",
                key: device["name"].as_str().unwrap_or("?").to_string(),
                value: if device["revoked"].as_bool().unwrap_or(false) {
                    format!("revoked · seen {seen}")
                } else if connected.contains(&fingerprint) {
                    format!("connected · seen {seen}")
                } else {
                    format!("paired · seen {seen}")
                },
                wide: false,
            });
        }
    }
    rows
}

/// Device rows from a `status` response (status carries names + fingerprints).
pub fn device_rows(status: &Value) -> Vec<DeviceRow> {
    let connected: Vec<String> = status["connected_devices"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    status["paired_devices"]
        .as_array()
        .map(|devices| {
            devices
                .iter()
                .map(|d| {
                    let fingerprint = d["fingerprint"].as_str().unwrap_or("").to_string();
                    DeviceRow {
                        name: d["name"].as_str().unwrap_or("?").to_string(),
                        fingerprint: short_fingerprint(&fingerprint),
                        revoked: d["revoked"].as_bool().unwrap_or(false),
                        connected: connected.contains(&fingerprint),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Pending-pairing rows.
pub fn pending_rows(pending: &Value) -> Vec<PendingRow> {
    pending["pending"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|p| PendingRow {
                    fingerprint: p["fingerprint"].as_str().unwrap_or("").to_string(),
                    name: p["name"].as_str().unwrap_or("?").to_string(),
                    code: p["code"].as_str().unwrap_or("").to_string(),
                    sas: p["sas"].as_str().unwrap_or("").to_string(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Clipboard rows from a `clip history` response (newest first).
pub fn clip_rows(history: &Value, now_ms: u64) -> Vec<ClipRow> {
    let mut rows: Vec<ClipRow> = history["entries"]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .map(|e| ClipRow {
                    revision: e["revision"].as_u64().unwrap_or(0),
                    kind: e["kind"].as_str().unwrap_or("?").to_string(),
                    age: relative_age(e["timestamp_ms"].as_u64().unwrap_or(0), now_ms),
                })
                .collect()
        })
        .unwrap_or_default();
    rows.reverse();
    rows
}

/// Transfer rows from a `transfers` response.
pub fn transfer_rows(transfers: &Value) -> Vec<TransferRow> {
    transfers["transfers"]
        .as_array()
        .map(|list| {
            list.iter()
                .map(|t| TransferRow {
                    id: t["id"].as_str().unwrap_or("").to_string(),
                    name: t["name"].as_str().unwrap_or("?").to_string(),
                    size: t["size"].as_u64().unwrap_or(0),
                    percent: t["percent"].as_u64().unwrap_or(0),
                    direction: t["direction"].as_str().unwrap_or("?").to_string(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Battery rows from a `battery` response (host first).
pub fn battery_rows(battery: &Value) -> Vec<BatteryRow> {
    let mut rows = Vec::new();
    if let Some(host) = battery["host"].as_object() {
        rows.push(BatteryRow {
            owner: "This PC".into(),
            percent: host.get("level_percent").and_then(Value::as_i64).unwrap_or(0),
            charging: host.get("charging").and_then(Value::as_bool).unwrap_or(false),
            temperature_c: host.get("temperature_c").and_then(Value::as_i64).unwrap_or(0),
        });
    }
    if let Some(devices) = battery["devices"].as_array() {
        for device in devices {
            if let Some(b) = device["battery"].as_object() {
                rows.push(BatteryRow {
                    owner: device["name"].as_str().unwrap_or("?").to_string(),
                    percent: b.get("level_percent").and_then(Value::as_i64).unwrap_or(0),
                    charging: b.get("charging").and_then(Value::as_bool).unwrap_or(false),
                    temperature_c: b.get("temperature_c").and_then(Value::as_i64).unwrap_or(0),
                });
            }
        }
    }
    rows
}

/// Format a battery row for display.
pub fn format_battery(row: &BatteryRow) -> String {
    let mut out = format!("{}%", row.percent);
    if row.charging {
        out.push_str(" · charging");
    }
    if row.temperature_c != 0 {
        out.push_str(&format!(" · {}°C", row.temperature_c));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn short_fingerprint_keeps_ends() {
        let fp = "a".repeat(64);
        let short = short_fingerprint(&fp);
        assert_eq!(short.chars().count(), 8 + 1 + 6);
        assert_eq!(short_fingerprint("short"), "short");
    }

    #[test]
    fn human_bytes_uses_units() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(2048), "2.0 KB");
        assert_eq!(human_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(human_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn relative_age_formats() {
        let now = 1_700_000_000_000;
        assert_eq!(relative_age(now, now), "just now");
        assert_eq!(relative_age(now - 120_000, now), "2m ago");
        assert_eq!(relative_age(now - 7_200_000, now), "2h ago");
        assert_eq!(relative_age(now - 200_000_000, now), "2d ago");
        assert_eq!(relative_age(0, now), "unknown");
    }

    #[test]
    fn status_rows_cover_host_and_devices() {
        let status = json!({
            "session": "wayland",
            "listen_port": 47891,
            "fingerprint": "0123456789abcdef".repeat(4),
            "connected_devices": [],
            "paired_devices": [{"name": "Pixel", "revoked": false, "last_seen_ms": 0}],
        });
        let rows = status_rows(&status, 1_700_000_000_000);
        assert!(rows.iter().any(|r| r.key == "Session" && r.value == "wayland"));
        assert!(rows.iter().any(|r| r.key == "Pixel" && r.value.contains("unknown")));
        assert_eq!(rows.iter().filter(|r| r.group == "devices").count(), 1);
    }

    #[test]
    fn connected_devices_list_drives_connected_state() {
        // The daemon must send fingerprints (not a count) for the UI to match.
        let fp = "aa".repeat(32);
        let status = json!({
            "connected_devices": [fp.clone()],
            "paired_devices": [{"name": "Phone", "revoked": false, "fingerprint": fp}],
        });
        let rows = device_rows(&status);
        assert!(rows[0].connected, "fingerprint list must mark the device connected");
    }

    #[test]
    fn connected_devices_as_count_does_not_crash_or_mark() {
        // Old (buggy) shape: a number instead of a list. Must degrade quietly.
        let status = json!({
            "connected_devices": 3,
            "paired_devices": [{"name": "Phone", "revoked": false, "fingerprint": "aa".repeat(32)}],
        });
        let rows = device_rows(&status);
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].connected, "a count cannot match any fingerprint");
    }

    #[test]
    fn device_rows_mark_connected_and_revoked() {
        let fp = "aa".repeat(32);
        let status = json!({
            "connected_devices": [fp.clone()],
            "paired_devices": [
                {"name": "Phone", "revoked": false, "fingerprint": fp},
                {"name": "Old", "revoked": true, "fingerprint": "bb".repeat(32)},
            ],
        });
        let rows = device_rows(&status);
        assert!(rows[0].connected && !rows[0].revoked);
        assert!(rows[1].revoked && !rows[1].connected);
    }

    #[test]
    fn pending_rows_and_clip_rows() {
        let pending = json!({"pending": [{
            "fingerprint": "cc".repeat(32), "name": "Pixel",
            "code": "123456", "sas": "cedar-tiger-canoe-ember 4271",
        }]});
        let pending_rows = pending_rows(&pending);
        assert_eq!(pending_rows.len(), 1);
        assert_eq!(pending_rows[0].code, "123456");

        let history = json!({"entries": [
            {"revision": 1, "kind": "text", "timestamp_ms": 1},
            {"revision": 2, "kind": "image", "timestamp_ms": 2},
        ]});
        let clips = clip_rows(&history, 0);
        // Newest first.
        assert_eq!(clips[0].revision, 2);
        assert_eq!(clips[1].revision, 1);
    }

    #[test]
    fn transfer_rows_and_formatting() {
        let transfers = json!({"transfers": [{
            "id": "abc123", "name": "photo.png", "size": 2_500_000,
            "percent": 62, "direction": "incoming",
        }]});
        let rows = transfer_rows(&transfers);
        assert_eq!(rows[0].percent, 62);
        assert_eq!(rows[0].direction, "incoming");
    }

    #[test]
    fn battery_rows_put_host_first_and_format() {
        let battery = json!({
            "host": {"level_percent": 79, "charging": true, "temperature_c": 41},
            "devices": [{"name": "Pixel", "battery": {"level_percent": 55, "charging": false, "temperature_c": 0}}],
        });
        let rows = battery_rows(&battery);
        assert_eq!(rows[0].owner, "This PC");
        assert_eq!(format_battery(&rows[0]), "79% · charging · 41°C");
        assert_eq!(format_battery(&rows[1]), "55%");
    }

    #[test]
    fn battery_handles_missing_host() {
        let battery = json!({"host": null, "devices": []});
        assert!(battery_rows(&battery).is_empty());
    }
}
