//! Automations engine (F21): rule-driven reactions to ecosystem events.
//!
//! Rules are JSON (stored, editable from the GUI):
//! ```json
//! {"id":"r1","name":"Clip on connect","enabled":true,
//!  "when":{"type":"peer_online","peer":"*"},
//!  "then":[{"type":"send_clipboard"}]}
//! ```
//!
//! Engine properties (memory-budget aware):
//! - fixed-size event bus: each rule is evaluated synchronously against an
//!   immutable snapshot of state; no rule can block another;
//! - per-rule cooldown prevents notification storms (default 5 s);
//! - rules are validated on load; a malformed rule is skipped, never fatal.

use std::collections::HashMap;

/// Maximum rules loaded at once (bounded, like every other collection here).
pub const MAX_RULES: usize = 100;

/// Per-rule cooldown between firings.
pub const COOLDOWN: std::time::Duration = std::time::Duration::from_secs(5);

/// Built-in starter rules.
pub const DEFAULT_RULES: &str = r#"[
  {"id":"d1","name":"Clipboard on connect","enabled":true,
   "when":{"type":"peer_online","peer":"*"},
   "then":[{"type":"send_clipboard"}]},
  {"id":"d2","name":"Find device on WhatsApp urgent","enabled":true,
   "when":{"type":"notification","package":"com.whatsapp","contains":"urgent"},
   "then":[{"type":"find_device","seconds":30}]},
  {"id":"d3","name":"Lock at 5 percent","enabled":true,
   "when":{"type":"battery_below","value":5},
   "then":[{"type":"power","what":"lock"}]}
]"#;

/// An event that can trigger rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trigger {
    /// A paired device connected.
    PeerOnline {
        /// Device fingerprint ("*" matches any).
        peer: String,
    },
    /// A paired device disconnected.
    PeerOffline {
        /// Device fingerprint ("*" matches any).
        peer: String,
    },
    /// A notification matched a package/title filter.
    Notification {
        /// Package name filter ("*" = any).
        package: String,
        /// Substring the text must contain ("" = any).
        contains: String,
    },
    /// Clipboard changed and is non-empty.
    Clipboard,
    /// Battery dropped to/below a percentage.
    BatteryBelow {
        /// Percentage threshold.
        value: u32,
    },
    /// Foreground app matches an app id.
    ForegroundApp {
        /// App id ("*" = any).
        app: String,
    },
}

impl Trigger {
    /// From a JSON value (unknown types → None, so callers skip the rule).
    pub fn from_json(value: &serde_json::Value) -> Option<Self> {
        let kind = value.get("type")?.as_str()?;
        let field = |name: &str| {
            value
                .get(name)
                .and_then(|v| v.as_str())
                .unwrap_or("*")
                .to_string()
        };
        match kind {
            "peer_online" => Some(Self::PeerOnline { peer: field("peer") }),
            "peer_offline" => Some(Self::PeerOffline { peer: field("peer") }),
            "notification" => Some(Self::Notification {
                package: field("package"),
                contains: field("contains"),
            }),
            "clipboard" => Some(Self::Clipboard),
            "battery_below" => Some(Self::BatteryBelow {
                value: value.get("value")?.as_u64()? as u32,
            }),
            "foreground_app" => Some(Self::ForegroundApp { app: field("app") }),
            _ => None,
        }
    }
}

/// An action a rule fires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Send the current clipboard to devices.
    SendClipboard,
    /// Ring the device (find-my-device).
    FindDevice {
        /// Duration in seconds.
        seconds: u32,
    },
    /// Run a power action ("off","reboot","sleep","hibernate","lock").
    Power {
        /// Action name.
        what: String,
    },
    /// Open a URL on the desktop.
    OpenUrl {
        /// The URL.
        url: String,
    },
    /// Post a desktop notification.
    Notify {
        /// Title.
        title: String,
        /// Body.
        body: String,
    },
}

impl Action {
    /// From a JSON value (unknown types → None).
    pub fn from_json(value: &serde_json::Value) -> Option<Self> {
        let kind = value.get("type")?.as_str()?;
        match kind {
            "send_clipboard" => Some(Self::SendClipboard),
            "find_device" => Some(Self::FindDevice {
                seconds: value.get("seconds").and_then(|v| v.as_u64()).unwrap_or(30) as u32,
            }),
            "power" => Some(Self::Power {
                what: value
                    .get("what")
                    .and_then(|v| v.as_str())
                    .unwrap_or("lock")
                    .to_string(),
            }),
            "open_url" => Some(Self::OpenUrl {
                url: value.get("url")?.as_str()?.to_string(),
            }),
            "notify" => Some(Self::Notify {
                title: value
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Zypherknot")
                    .to_string(),
                body: value
                    .get("body")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            }),
            _ => None,
        }
    }
}

/// One rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// Stable id.
    pub id: String,
    /// Human name.
    pub name: String,
    /// Enabled.
    pub enabled: bool,
    /// Trigger.
    pub when: Trigger,
    /// Actions.
    pub then: Vec<Action>,
}

/// One event fed to the engine (the "when" happened).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// The triggering trigger value.
    pub trigger: Trigger,
    /// Device fingerprint the event concerns ("*" when global).
    pub peer: String,
    /// Extra string payload (notification text, app id, url).
    pub text: String,
}

/// Maximum cooldown entries kept (one per rule per peer).
///
/// The map had no eviction, so a stream of events for ever-changing peers grew
/// it forever — one small allocation per event, never reclaimed.
pub const MAX_COOLDOWNS: usize = 512;

/// The rules engine.
#[derive(Debug, Default)]
pub struct Engine {
    rules: Vec<Rule>,
    cooldowns: HashMap<String, std::time::Instant>,
}

impl Engine {
    /// Empty engine.
    pub fn new() -> Self {
        Self::default()
    }

    /// Load rules from JSON text (best-effort; malformed rules are skipped).
    pub fn load_json(&mut self, text: &str) -> usize {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
            return 0;
        };
        let Some(list) = value.as_array() else {
            return 0;
        };
        let mut loaded = 0;
        for item in list {
            if let Some(rule) = parse_rule(item) {
                if self.rules.len() < MAX_RULES {
                    self.rules.push(rule);
                    loaded += 1;
                }
            }
        }
        loaded
    }

    /// All rules.
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// Rules that fire for an event (respecting enabled + cooldown).
    ///
    /// Returns the actions to perform in order; the caller executes them (so
    /// the engine stays pure and testable).
    pub fn match_event(&mut self, event: &Event, cooldown: std::time::Duration) -> Vec<Action> {
        let mut fired: Vec<Action> = Vec::new();
        for rule in self.rules.clone() {
            if !rule.enabled || !trigger_matches(&rule.when, event) {
                continue;
            }
            let key = format!("{}:{}", rule.id, event.peer);
            if let Some(last) = self.cooldowns.get(&key) {
                if last.elapsed() < cooldown {
                    continue;
                }
            }
            self.cooldowns.insert(key, std::time::Instant::now());
            if self.cooldowns.len() > MAX_COOLDOWNS {
                // Bounded: drop the oldest entries (cheapest correct bound —
                // losing a cooldown only means one extra firing).
                let mut entries: Vec<(String, std::time::Instant)> =
                    self.cooldowns.drain().collect();
                entries.sort_by_key(|(_, at)| *at);
                let drop_count = entries.len() - MAX_COOLDOWNS / 2;
                for (key, _) in entries.into_iter().take(drop_count) {
                    self.cooldowns.remove(&key);
                }
            }
            fired.extend(rule.then.clone());
        }
        fired
    }
}

/// Parse one rule object.
fn parse_rule(value: &serde_json::Value) -> Option<Rule> {
    let id = value.get("id")?.as_str()?.to_string();
    let when = Trigger::from_json(value.get("when")?)?;
    let actions: Vec<Action> = value
        .get("then")?
        .as_array()?
        .iter()
        .filter_map(Action::from_json)
        .collect();
    if actions.is_empty() {
        return None;
    }
    Some(Rule {
        id,
        name: value
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("rule")
            .to_string(),
        enabled: value
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        when,
        then: actions,
    })
}

/// Does a trigger match an event?
fn trigger_matches(when: &Trigger, event: &Event) -> bool {
    match when {
        Trigger::PeerOnline { peer } => {
            matches!(event.trigger, Trigger::PeerOnline { .. })
                && (peer == "*" || peer == &event.peer)
        }
        Trigger::PeerOffline { peer } => {
            matches!(event.trigger, Trigger::PeerOffline { .. })
                && (peer == "*" || peer == &event.peer)
        }
        Trigger::Notification { package, contains } => {
            matches!(event.trigger, Trigger::Notification { .. })
                && (package == "*" || package == &event.peer)
                && (contains.is_empty() || event.text.contains(contains.as_str()))
        }
        Trigger::Clipboard => matches!(event.trigger, Trigger::Clipboard),
        Trigger::BatteryBelow { value } => {
            // The observed level arrives as text ("42").
            matches!(&event.trigger, Trigger::BatteryBelow { .. })
                && event.text.parse::<u32>().map(|seen| seen <= *value).unwrap_or(false)
        }
        Trigger::ForegroundApp { app } => {
            matches!(event.trigger, Trigger::ForegroundApp { .. })
                && (app == "*" || app == &event.text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const RULES: &str = r#"[
      {"id":"r1","name":"Clip on connect","enabled":true,
       "when":{"type":"peer_online","peer":"*"},
       "then":[{"type":"send_clipboard"}]},
      {"id":"r2","name":"WaApp ring","enabled":true,
       "when":{"type":"notification","package":"com.whatsapp","contains":"urgent"},
       "then":[{"type":"find_device","seconds":30}]},
      {"id":"r3","name":"broken","enabled":true,
       "when":{"type":"nope"}, "then":[{"type":"send_clipboard"}]},
      {"id":"r4","name":"noactions","enabled":true,
       "when":{"type":"clipboard"}, "then":[]}
    ]"#;

    #[test]
    fn load_parses_valid_and_skips_invalid() {
        let mut engine = Engine::new();
        let loaded = engine.load_json(RULES);
        assert_eq!(loaded, 2, "r3 (unknown trigger) and r4 (no actions) are skipped");
        assert_eq!(engine.rules().len(), 2);
    }

    #[test]
    fn peer_online_fires_for_any_device() {
        let mut engine = Engine::new();
        engine.load_json(RULES);
        let actions = engine.match_event(
            &Event {
                trigger: Trigger::PeerOnline { peer: "*".into() },
                peer: "abc".into(),
                text: String::new(),
            },
            Duration::ZERO,
        );
        assert_eq!(actions, vec![Action::SendClipboard]);
    }

    #[test]
    fn notification_filter_matches_package_and_text() {
        let mut engine = Engine::new();
        engine.load_json(RULES);
        let hit = Event {
            trigger: Trigger::Notification {
                package: "*".into(),
                contains: String::new(),
            },
            peer: "com.whatsapp".into(),
            text: "this is urgent!".into(),
        };
        let miss = Event { text: "just chatting".into(), ..hit.clone() };
        assert_eq!(
            engine.match_event(&hit, Duration::ZERO),
            vec![Action::FindDevice { seconds: 30 }]
        );
        assert!(engine.match_event(&miss, Duration::ZERO).is_empty());
    }

    #[test]
    fn cooldown_suppresses_storms() {
        let mut engine = Engine::new();
        engine.load_json(RULES);
        let event = Event {
            trigger: Trigger::PeerOnline { peer: "*".into() },
            peer: "abc".into(),
            text: String::new(),
        };
        assert_eq!(engine.match_event(&event, Duration::from_secs(60)).len(), 1);
        assert!(
            engine.match_event(&event, Duration::from_secs(60)).is_empty(),
            "the second event inside the cooldown must be suppressed"
        );
    }

    /// Cooldown bookkeeping must not grow without bound.
    #[test]
    fn cooldowns_are_bounded() {
        let mut engine = Engine::new();
        engine.load_json(RULES);
        let event = Event {
            trigger: Trigger::PeerOnline { peer: "*".into() },
            peer: String::new(),
            text: String::new(),
        };
        // Many distinct peers, each outside the cooldown of the others.
        for i in 0..(MAX_COOLDOWNS * 4) {
            let event = Event {
                peer: format!("peer-{i}"),
                ..event.clone()
            };
            engine.match_event(&event, Duration::ZERO);
        }
        assert!(
            engine.cooldowns.len() <= MAX_COOLDOWNS,
            "cooldowns are bounded at {MAX_COOLDOWNS}, got {}",
            engine.cooldowns.len()
        );
    }

    #[test]
    fn disabled_rules_never_fire() {
        let json = r#"[{"id":"x","name":"x","enabled":false,
          "when":{"type":"clipboard"},"then":[{"type":"send_clipboard"}]}]"#;
        let mut engine = Engine::new();
        engine.load_json(json);
        assert!(engine
            .match_event(
                &Event {
                    trigger: Trigger::Clipboard,
                    peer: "*".into(),
                    text: String::new()
                },
                Duration::ZERO
            )
            .is_empty());
    }
}
