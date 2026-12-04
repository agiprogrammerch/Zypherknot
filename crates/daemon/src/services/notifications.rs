//! Notification mirroring, host side (F2).
//!
//! Android → desktop: the device's notifications arrive as `NotifPush` and are
//! posted on the session bus with `org.freedesktop.Notifications.Notify` — we
//! are a *client* of the shell's notification service, so we never hijack the
//! bus name (a headless host simply has no bus and stays degraded, honestly).
//!
//! Desktop → device direction (Linux notifications shown on the phone) lands
//! with the Android feature work; the protocol messages are already in place.

use std::collections::HashMap;
use zbus::zvariant::Value;

use zk_core::protocol::{Envelope, Kind, NotifAction, NotifPush, Payload};

/// Maximum action buttons one mirrored notification may carry.
///
/// The frame cap (4 MiB) is the only bound the action list had, so a peer could
/// post a notification with tens of thousands of actions and have us build a
/// D-Bus message out of them.
pub const MAX_ACTIONS: usize = 8;

/// Bus destination for the freedesktop notification service.
const DESTINATION: &str = "org.freedesktop.Notifications";
/// Object path + interface (freeDesktop spec).
const PATH: &str = "/org/freedesktop/Notifications";
const INTERFACE: &str = "org.freedesktop.Notifications";

/// Action keys we emit on the desktop; the index maps to the device's action.
pub fn action_key(index: usize) -> String {
    format!("zypherknot-{index}")
}

/// Parse an action key back to its device action index.
pub fn action_index(key: &str) -> Option<usize> {
    key.strip_prefix("zypherknot-")?.parse::<usize>().ok()
}

/// Shape of the freedesktop Notify argument tuple.
pub type NotifyArgs<'a> = (
    String,
    u32,
    String,
    String,
    String,
    Vec<String>,
    HashMap<String, Value<'a>>,
    i32,
);

/// The `(summary, body, actions)` triple posted to the desktop for a push.
///
/// Pure + testable: the shell-facing call takes exactly these values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopNotification {
    /// Notification title (the phone's title).
    pub summary: String,
    /// Notification body.
    pub body: String,
    /// Desktop action entries (key, label) that map back to device actions.
    pub actions: Vec<(String, String)>,
}

impl DesktopNotification {
    /// Build the desktop view of a device notification push.
    pub fn from_push(push: &NotifPush) -> Self {
        let body = if push.text.is_empty() {
            push.package_name.clone()
        } else {
            push.text.clone()
        };
        // Bounded: the desktop (and our own action-click routing) only ever
        // shows a handful of buttons.
        let actions = push
            .actions
            .iter()
            .take(MAX_ACTIONS)
            .enumerate()
            .map(|(index, action)| (action_key(index), action.label.clone()))
            .collect();
        if push.actions.len() > MAX_ACTIONS {
            eprintln!(
                "zkd: notification from {} carried {} actions; keeping {MAX_ACTIONS}",
                push.package_name,
                push.actions.len()
            );
        }
        Self {
            summary: push.title.clone(),
            body,
            actions,
        }
    }
}

/// Build the Notify argument tuple the session bus expects.
///
/// Kept as plain values so the pure part is unit-testable without a bus.
pub fn notify_args(notification: &DesktopNotification) -> NotifyArgs<'_> {
    let mut actions: Vec<String> = Vec::with_capacity(notification.actions.len() * 2);
    for (key, label) in &notification.actions {
        actions.push(key.clone());
        actions.push(label.clone());
    }
    (
        "Zypherknot".to_string(),
        0,
        "phone".to_string(),
        notification.summary.clone(),
        notification.body.clone(),
        actions,
        HashMap::new(),
        5000,
    )
}

/// Map a desktop action click back to a device action.
pub fn desktop_action_to_device(key: &str, notification_id: u32) -> Option<NotifAction> {
    action_index(key).map(|index| NotifAction {
        notification_id: notification_id as i32,
        action_index: index as i32,
        reply_text: String::new(),
    })
}

/// The envelope that carries a device action back over the control plane.
pub fn action_envelope(notification_id: u32, key: &str, msg_id: u64) -> Option<Envelope> {
    let action = desktop_action_to_device(key, notification_id)?;
    Some(Envelope {
        msg_id,
        kind: Kind::Event as i32,
        sent_at_ms: crate::services::clipboard::clipip_now_ms(),
        payload: Some(Payload::NotifAction(action)),
    })
}

/// Post a device notification to the session bus; returns the desktop id.
///
/// `Ok(None)` on hosts without a session bus (headless/SSH): the feature is
/// absent, not broken.
pub async fn post_to_desktop(notification: &DesktopNotification) -> Result<Option<u32>, String> {
    let connection = match zbus::Connection::session().await {
        Ok(connection) => connection,
        Err(e) => {
            eprintln!("zkd: notifications: no session bus ({e}); mirroring disabled");
            return Ok(None);
        }
    };
    let args = notify_args(notification);
    let reply = connection
        .call_method(
            Some(DESTINATION),
            PATH,
            Some(INTERFACE),
            "Notify",
            &args,
        )
        .await
        .map_err(|e| e.to_string())?;
    let id: u32 = reply.body().deserialize().map_err(|e| e.to_string())?;
    Ok(Some(id))
}

/// Subscribe to desktop action clicks and forward them to paired devices.
///
/// The shell emits `ActionInvoked(id, action_key)` on the session bus when the
/// user clicks an action on a notification we posted; we map the key back to
/// the device's action index and send it over the control plane.
pub async fn run_action_listener(connections: std::sync::Arc<crate::connections::Connections>) {
    use zbus::message::Type as MessageType;

    let connection = match zbus::Connection::session().await {
        Ok(connection) => connection,
        Err(_) => return, // headless: nothing to forward
    };
    // zbus 4: builder steps are fallible (each returns Result).
    let rule = (|| {
        let builder = zbus::MatchRule::builder().msg_type(MessageType::Signal);
        let builder = builder.interface(INTERFACE).ok()?;
        let builder = builder.member("ActionInvoked").ok()?;
        Some(builder.build())
    })();
    let Some(rule) = rule else {
        eprintln!("zkd: notifications: action watch rule could not be built");
        return;
    };
    let mut stream = match zbus::MessageStream::for_match_rule(rule, &connection, None).await {
        Ok(stream) => stream,
        Err(e) => {
            eprintln!("zkd: notifications: cannot watch actions: {e}");
            return;
        }
    };
    use futures_util::StreamExt;
    while let Some(Ok(message)) = stream.next().await {
        let (id, key): (u32, String) = match message.body().deserialize() {
            Ok(pair) => pair,
            Err(_) => continue,
        };
        if let Some(envelope) = action_envelope(id, &key, id as u64) {
            connections.send_all(envelope);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push() -> NotifPush {
        NotifPush {
            package_name: "com.whatsapp".into(),
            title: "Alice".into(),
            text: "on my way".into(),
            when_ms: 1,
            actions: vec![
                zk_core::protocol::NotificationAction {
                    label: "Reply".into(),
                    index: 0,
                    accepts_reply: true,
                },
                zk_core::protocol::NotificationAction {
                    label: "Mark read".into(),
                    index: 1,
                    accepts_reply: false,
                },
            ],
            channel: "messages".into(),
            is_ongoing: false,
        }
    }

    #[test]
    fn desktop_notification_uses_text_or_package_fallback() {
        let notification = DesktopNotification::from_push(&push());
        assert_eq!(notification.summary, "Alice");
        assert_eq!(notification.body, "on my way");
        assert_eq!(notification.actions.len(), 2);
        assert_eq!(notification.actions[0].0, "zypherknot-0");
        assert_eq!(notification.actions[0].1, "Reply");

        let mut empty = push();
        empty.text.clear();
        let fallback = DesktopNotification::from_push(&empty);
        assert_eq!(fallback.body, "com.whatsapp");
    }

    /// A peer cannot make us build an unbounded action list.
    #[test]
    fn the_action_list_is_capped() {
        let mut push = push();
        for i in 0..(MAX_ACTIONS * 3) {
            push.actions.push(zk_core::protocol::NotificationAction {
                label: format!("action {i}"),
                index: i as i32,
                accepts_reply: false,
            });
        }
        let notification = DesktopNotification::from_push(&push);
        assert_eq!(notification.actions.len(), MAX_ACTIONS);
        let args = notify_args(&notification);
        // Every action is a (key, label) pair, still bounded.
        assert_eq!(args.5.len(), MAX_ACTIONS * 2);
    }

    #[test]
    fn notify_args_shape() {
        let notification = DesktopNotification::from_push(&push());
        let args = notify_args(&notification);
        assert_eq!(args.0, "Zypherknot");
        assert_eq!(args.3, "Alice");
        assert_eq!(args.4, "on my way");
        assert_eq!(args.5, vec!["zypherknot-0", "Reply", "zypherknot-1", "Mark read"]);
        assert_eq!(args.7, 5000);
    }

    #[test]
    fn action_keys_roundtrip() {
        assert_eq!(action_index(&action_key(3)), Some(3));
        assert_eq!(action_index("something-else"), None);
        let action = desktop_action_to_device("zypherknot-1", 42).expect("mapped");
        assert_eq!(action.action_index, 1);
        assert_eq!(action.notification_id, 42);
        assert!(desktop_action_to_device("nope", 0).is_none());
    }

    #[test]
    fn action_envelope_is_an_event() {
        let envelope = action_envelope(7, "zypherknot-0", 9).expect("built");
        assert_eq!(envelope.msg_id, 9);
        assert_eq!(envelope.kind, zk_core::protocol::Kind::Event as i32);
        match envelope.payload {
            Some(Payload::NotifAction(a)) => assert_eq!(a.action_index, 0),
            other => panic!("expected notif action, got {other:?}"),
        }
    }
}
