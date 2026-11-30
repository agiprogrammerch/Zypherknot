//! Human formatting for CLI responses.
//!
//! `--json` prints the daemon's raw answer for scripting; the default output
//! is for humans. Every formatter is pure (JSON in, String out) and tested.

use serde_json::Value;

/// Shorten a fingerprint for display (keeps both ends).
pub fn short_fingerprint(fp: &str) -> String {
    let chars: Vec<char> = fp.chars().collect();
    if chars.len() <= 20 {
        return fp.to_string();
    }
    let head: String = chars[..8].iter().collect();
    let tail: String = chars[chars.len() - 6..].iter().collect();
    format!("{head}…{tail}")
}

/// Format a `status` response.
pub fn status(v: &Value) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "zkd {} — protocol {} — session: {}\n",
        v["version"].as_str().unwrap_or("?"),
        v["protocol"].as_u64().unwrap_or(0),
        v["session"].as_str().unwrap_or("?"),
    ));
    out.push_str(&format!(
        "listening on :{} · device fingerprint {}\n",
        v["listen_port"].as_u64().unwrap_or(0),
        short_fingerprint(v["fingerprint"].as_str().unwrap_or("")),
    ));

    let devices = v["paired_devices"].as_array();
    match devices {
        Some(list) if !list.is_empty() => {
            out.push_str(&format!("paired devices ({}):\n", list.len()));
            for d in list {
                let revoked = d["revoked"].as_bool().unwrap_or(false);
                let tag = if revoked { " [revoked]" } else { "" };
                out.push_str(&format!(
                    "  · {} ({}){}\n",
                    d["name"].as_str().unwrap_or("?"),
                    short_fingerprint(d["fingerprint"].as_str().unwrap_or("")),
                    tag
                ));
            }
        }
        _ => out.push_str("paired devices: none\n"),
    }

    let pending = v["pending_pairings"].as_u64().unwrap_or(0);
    if pending > 0 {
        out.push_str(&format!("pending pairings: {pending} (see: zypherknot pending)\n"));
    }
    out.trim_end().to_string()
}

/// Format a `caps` response.
pub fn caps(v: &Value) -> String {
    format!(
        "session: {}\nplatform caps: {}\nannounced (implemented): {}",
        v["session"].as_str().unwrap_or("?"),
        join(v["platform"].as_array()),
        join(v["announced"].as_array()),
    )
}

/// Format an `offer` response — the pairing entry point.
pub fn offer(v: &Value) -> String {
    let code = v["code"].as_str().unwrap_or("?");
    let uri = v["uri"].as_str().unwrap_or("?");
    let ttl = v["expires_in_s"].as_u64().unwrap_or(0);
    format!(
        "PAIRING REQUEST\n\n  URI (scan with the phone app, or open the link):\n    {uri}\n\n  code: {code}  (valid {ttl}s)\n\nYour phone shows the same code plus a 4-word+4-digit authenticator.\nA matching code pairs automatically; otherwise approve from the CLI."
    )
}

/// Format a `devices` response.
pub fn devices(v: &Value) -> String {
    let Some(list) = v["devices"].as_array() else {
        return "no device information".into();
    };
    if list.is_empty() {
        return "no paired devices".into();
    }
    let mut out = format!("{:<24} {:<20} {:>8}  {}\n", "NAME", "FINGERPRINT", "LAST SEEN", "STATE");
    out.push_str(&"-".repeat(72));
    out.push('\n');
    let now = now_ms();
    for d in list {
        let name = d["name"].as_str().unwrap_or("?");
        let fp = short_fingerprint(d["fingerprint"].as_str().unwrap_or(""));
        let last = d["last_seen_ms"].as_u64().unwrap_or(0);
        let seen = if last == 0 {
            "never".to_string()
        } else {
            human_duration((now.saturating_sub(last)) / 1000)
        };
        let state = if d["revoked"].as_bool().unwrap_or(false) {
            "revoked"
        } else {
            "paired"
        };
        out.push_str(&format!("{name:<24} {fp:<20} {seen:>8}  {state}\n"));
    }
    out.trim_end().to_string()
}

/// Format a `pending` response.
pub fn pending(v: &Value) -> String {
    let Some(list) = v["pending"].as_array() else {
        return "no pending information".into();
    };
    if list.is_empty() {
        return "no pending pairings".into();
    }
    let mut out = String::from("pending pairings:\n");
    for p in list {
        out.push_str(&format!(
            "  · {} ({})\n    code: {}   authenticator: {}\n    fingerprint: {}\n    approve: zypherknot approve {}\n",
            p["name"].as_str().unwrap_or("?"),
            p["status"].as_str().unwrap_or("?"),
            p["code"].as_str().unwrap_or("?"),
            p["sas"].as_str().unwrap_or("?"),
            p["fingerprint"].as_str().unwrap_or(""),
            p["fingerprint"].as_str().unwrap_or(""),
        ));
    }
    out.trim_end().to_string()
}

/// Format an approve/reject/revoke acknowledgement.
pub fn acknowledged(v: &Value) -> String {
    if let Some(sas) = v.get("sas").and_then(|s| s.as_str()) {
        return format!(
            "approved. share-check authenticator: {sas}\n(the phone must display the same authenticator)"
        );
    }
    for key in ["approved", "rejected", "revoked"] {
        if let Some(fp) = v.get(key).and_then(|f| f.as_str()) {
            return format!("{key}: {}", short_fingerprint(fp));
        }
    }
    "done".into()
}

/// Join a JSON array of strings for display.
fn join(array: Option<&Vec<Value>>) -> String {
    array
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

/// Now in milliseconds (for "last seen" math).
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// "2m ago", "3h ago", "5d ago", "just now".
fn human_duration(seconds: u64) -> String {
    match seconds {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", seconds / 60),
        3600..=86399 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn short_fingerprint_keeps_ends() {
        let fp = "a".repeat(64);
        let short = short_fingerprint(&fp);
        assert_eq!(short.chars().count(), 8 + 1 + 6); // head + ellipsis + tail
        assert!(short.starts_with("aaaaaaaa"));
        assert!(short.ends_with("aaaaaa"));
        assert_eq!(short_fingerprint("short"), "short");
    }

    #[test]
    fn status_lists_devices_and_pending() {
        let v = json!({
            "version": "0.1.0",
            "protocol": 1,
            "session": "wayland",
            "listen_port": 47891,
            "fingerprint": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "paired_devices": [{"name": "Pixel", "revoked": false, "fingerprint": "ff".repeat(32)}],
            "pending_pairings": 2,
        });
        let text = status(&v);
        assert!(text.contains("session: wayland"));
        assert!(text.contains("listening on :47891"));
        assert!(text.contains("paired devices (1)"));
        assert!(text.contains("· Pixel"));
        assert!(text.contains("pending pairings: 2"));
    }

    #[test]
    fn status_handles_empty() {
        let v = json!({
            "version": "0.1.0", "protocol": 1, "session": "x11",
            "listen_port": 47891, "fingerprint": "", "paired_devices": [], "pending_pairings": 0,
        });
        let text = status(&v);
        assert!(text.contains("paired devices: none"));
        assert!(!text.contains("pending pairings"));
    }

    #[test]
    fn offer_shows_uri_and_code() {
        let v = json!({"code": "123456", "uri": "zypherknot://pair?h=x", "expires_in_s": 120});
        let text = offer(&v);
        assert!(text.contains("zypherknot://pair?h=x"));
        assert!(text.contains("code: 123456"));
        assert!(text.contains("valid 120s"));
    }

    #[test]
    fn devices_table_marks_revoked() {
        // Ages are relative to real "now", so the assertions stay stable.
        let now = now_ms();
        let v = json!({"devices": [
            {"name": "Phone", "fingerprint": "ab".repeat(32), "last_seen_ms": now - 3_600_000, "revoked": false},
            {"name": "Old", "fingerprint": "cd".repeat(32), "last_seen_ms": now - 900_000_000, "revoked": true},
        ]});
        let text = devices(&v);
        assert!(text.contains("Phone"));
        assert!(text.contains("revoked"));
        assert!(text.contains("1h ago"));
        assert!(text.contains("10d ago"));
    }

    #[test]
    fn pending_lists_approval_hint() {
        let v = json!({"pending": [{
            "name": "Pixel", "status": "Pending", "code": "654321",
            "sas": "cedar-tiger-canoe-ember 4271", "fingerprint": "ee".repeat(32),
        }]});
        let text = pending(&v);
        assert!(text.contains("cedar-tiger-canoe-ember 4271"));
        assert!(text.contains("zypherknot approve"));
        assert!(text.contains("654321"));
    }

    #[test]
    fn acknowledged_covers_approve_and_revoke() {
        assert!(acknowledged(&json!({"approved": "abcd"})).contains("approved"));
        let sas_text = acknowledged(&json!({"approved": "abcd", "sas": "words 1234"}));
        assert!(sas_text.contains("words 1234"));
        assert!(acknowledged(&json!({"revoked": "abcd"})).contains("revoked"));
        assert!(acknowledged(&json!({"rejected": "abcd"})).contains("rejected"));
    }

    #[test]
    fn human_duration_ranges() {
        assert_eq!(human_duration(5), "just now");
        assert_eq!(human_duration(120), "2m ago");
        assert_eq!(human_duration(7200), "2h ago");
        assert_eq!(human_duration(200000), "2d ago");
    }
}