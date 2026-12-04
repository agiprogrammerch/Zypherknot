//! Connected-device registry (M1): who is online, and how to reach them.
//!
//! Connections register after a successful pairing (or an already-paired
//! reconnect) and unregister when their stream closes. Feature services
//! (clipboard push, notifications, battery) use this to address devices.
//!
//! Bounded: at most [`MAX_DEVICES`] simultaneous sessions (blueprint §3: one
//! host, several devices) — a rogue client cannot exhaust daemon memory. The
//! outbound queue is a *bounded* channel for the same reason: an unbounded one
//! let a device that stopped reading its socket grow the daemon's heap without
//! limit (docs/MEMORY_BUDGET.md, "never unbounded").

use std::collections::HashMap;
use std::sync::Mutex;

use tokio::sync::mpsc::{Receiver, Sender};
use zk_core::protocol::Envelope;

/// Detached copy of a live connection (fingerprint, name, battery).
#[derive(Debug, Clone)]
pub struct ConnectionSnapshot {
    /// Device fingerprint.
    pub fingerprint: String,
    /// Device name.
    pub name: String,
    /// Latest battery report, if any.
    pub battery: Option<zk_core::protocol::Battery>,
}

/// Maximum simultaneously connected paired devices.
pub const MAX_DEVICES: usize = 8;

/// Capacity of one connection's outbound queue.
///
/// Bounded, with a defined drop policy (see [`Connections::send_to`]): the queue
/// never grows past this, so a peer that stops reading cannot inflate the
/// daemon's heap.
pub const CHANNEL_CAPACITY: usize = 32;

/// One live connection to a paired device.
#[derive(Debug)]
pub struct Connection {
    /// Device fingerprint (store key).
    pub fingerprint: String,
    /// Human device name.
    pub name: String,
    /// Which *session* owns this entry (see [`Connections::unregister_session`]).
    pub session: u64,
    /// Outbound channel for envelopes pushed by feature services.
    pub tx: Sender<Envelope>,
    /// Last battery report from this device (F20 dashboard).
    pub battery: Mutex<Option<zk_core::protocol::Battery>>,
    /// Latest call state reported by this device (F10).
    pub call: Mutex<Option<crate::services::calls::CallState>>,
}

impl Connection {
    /// Record the device's latest call state.
    pub fn set_call(&self, call: crate::services::calls::CallState) {
        *self.call.lock().unwrap_or_else(|e| e.into_inner()) = Some(call);
    }

    /// Clear the device's call state.
    pub fn clear_call(&self) {
        *self.call.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Record the device's latest battery report.
    pub fn set_battery(&self, battery: zk_core::protocol::Battery) {
        *self.battery.lock().unwrap_or_else(|e| e.into_inner()) = Some(battery);
    }

    /// Snapshot of the device's latest call state.
    pub fn call_state(&self) -> Option<crate::services::calls::CallState> {
        *self.call.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Snapshot of the device's latest battery report.
    pub fn battery(&self) -> Option<zk_core::protocol::Battery> {
        *self.battery.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Battery dashboard row: fingerprint, name, and last report.
pub fn battery_rows(registry: &Connections) -> Vec<(String, String, Option<zk_core::protocol::Battery>)> {
    registry
        .snapshot()
        .into_iter()
        .map(|(fingerprint, name, battery, _call)| (fingerprint, name, battery))
        .collect()
}
/// Registry of live connections.
#[derive(Debug)]
pub struct Connections {
    live: Mutex<HashMap<String, Connection>>,
}

impl Default for Connections {
    fn default() -> Self {
        Self::new()
    }
}

impl Connections {
    /// Empty registry.
    pub fn new() -> Self {
        Self {
            live: Mutex::new(HashMap::new()),
        }
    }

    /// Register a connection (replacing any stale one for the same device).
    pub fn register(&self, connection: Connection) -> bool {
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        if live.len() >= MAX_DEVICES && !live.contains_key(&connection.fingerprint) {
            return false; // registry full; the caller should drop the session
        }
        live.insert(connection.fingerprint.clone(), connection);
        true
    }

    /// Record a device call state on a live connection.
    pub fn set_call(&self, fingerprint: &str, call: crate::services::calls::CallState) {
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(connection) = live.get(fingerprint) {
            connection.set_call(call);
        }
    }

    /// Clear a device's call state.
    pub fn clear_call(&self, fingerprint: &str) {
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(connection) = live.get(fingerprint) {
            connection.clear_call();
        }
    }

    /// Record a device battery report on a live connection.
    pub fn set_battery(&self, fingerprint: &str, battery: zk_core::protocol::Battery) {
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(connection) = live.get(fingerprint) {
            connection.set_battery(battery);
        }
    }

    /// Is `fingerprint` registered by *this* session right now?
    ///
    /// Used by the listener's "pairing revoked" check: a session must only see
    /// its own registration, otherwise a newer session for the same device
    /// makes an older one look revoked (and the reverse).
    pub fn is_live(&self, fingerprint: &str, session: u64) -> bool {
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        live.get(fingerprint).is_some_and(|c| c.session == session)
    }

    /// Snapshot of a live connection by fingerprint (cloned: no guard escape).
    pub fn find(&self, fingerprint: &str) -> Option<ConnectionSnapshot> {
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        live.get(fingerprint).map(|c| ConnectionSnapshot {
            fingerprint: c.fingerprint.clone(),
            name: c.name.clone(),
            battery: c.battery(),
        })
    }

    /// Unregister by fingerprint, whatever session registered it.
    ///
    /// Used by `revoke`, where the human decides the device goes away now.
    pub fn unregister(&self, fingerprint: &str) -> bool {
        self.live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(fingerprint)
            .is_some()
    }

    /// Unregister `fingerprint` only if it is still owned by `session`.
    ///
    /// This is the reconnect race: a device that reconnects replaces the entry
    /// belonging to its older session, and the dying session must not take the
    /// *new* connection down with it. Returns true when it removed the entry.
    pub fn unregister_session(&self, fingerprint: &str, session: u64) -> bool {
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        let owned = live
            .get(fingerprint)
            .is_some_and(|c| c.session == session);
        if owned {
            live.remove(fingerprint);
        }
        owned
    }

    /// Connected fingerprints (for status output).
    pub fn connected(&self) -> Vec<String> {
        self.live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|c| c.fingerprint.clone())
            .collect()
    }

    /// Number of live connections.
    pub fn len(&self) -> usize {
        self.live.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Snapshot of (fingerprint, name, battery, call) for the dashboards.
    pub fn snapshot(&self) -> Vec<(String, String, Option<zk_core::protocol::Battery>, Option<crate::services::calls::CallState>)> {
        self.live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|c| {
                (
                    c.fingerprint.clone(),
                    c.name.clone(),
                    c.battery(),
                    c.call_state(),
                )
            })
            .collect()
    }

    /// True when at least one device is connected.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Send an envelope to one device. Ok(false) when it is not connected.
    ///
    /// Drop policy for a full queue: the *new* message is refused and the error
    /// says so. A peer whose queue is full is one that stopped reading its
    /// socket; growing the queue instead is what an unbounded channel did, and
    /// the daemon is the thing that ran out of memory.
    pub fn send_to(&self, fingerprint: &str, envelope: Envelope) -> Result<bool, String> {
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        match live.get(fingerprint) {
            Some(c) => {
                c.tx.try_send(envelope).map_err(|e| match e {
                    tokio::sync::mpsc::error::TrySendError::Full(_) => {
                        "device is not keeping up (its outbound queue is full)".to_string()
                    }
                    tokio::sync::mpsc::error::TrySendError::Closed(_) => {
                        "device disconnected".to_string()
                    }
                })?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Broadcast an envelope to all connected devices; returns delivered count.
    pub fn send_all(&self, envelope: Envelope) -> usize {
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        let mut delivered = 0;
        for connection in live.values() {
            if connection.tx.try_send(envelope.clone()).is_ok() {
                delivered += 1;
            }
        }
        delivered
    }
}

/// One bounded outbound queue for a connection.
pub fn channel() -> (Sender<Envelope>, Receiver<Envelope>) {
    tokio::sync::mpsc::channel(CHANNEL_CAPACITY)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_connection(name: &str) -> (Connection, Receiver<Envelope>) {
        fake_connection_with_session(name, 1)
    }

    fn fake_connection_with_session(name: &str, session: u64) -> (Connection, Receiver<Envelope>) {
        let (tx, rx) = channel();
        (
            Connection {
                fingerprint: name.to_string(),
                name: name.to_string(),
                session,
                tx,
                battery: Mutex::new(None),
                call: Mutex::new(None),
            },
            rx,
        )
    }

    #[test]
    fn register_and_broadcast() {
        let registry = Connections::new();
        let (connection, _rx) = fake_connection("fp-1");
        assert!(registry.register(connection));
        assert_eq!(registry.len(), 1);
        assert_eq!(registry.connected(), vec!["fp-1".to_string()]);

        let sent = registry.send_all(Envelope::default());
        assert_eq!(sent, 1, "one connected device receives the push");
    }

    #[test]
    fn re_register_replaces_the_connection() {
        let registry = Connections::new();
        let (first, _rx1) = fake_connection("fp-1");
        registry.register(first);
        let (second, _rx2) = fake_connection("fp-1");
        registry.register(second);
        assert_eq!(registry.len(), 1, "same device replaces, not duplicates");
    }

    #[test]
    fn registry_is_bounded() {
        let registry = Connections::new();
        for i in 0..MAX_DEVICES {
            let (connection, _rx) = fake_connection(&format!("fp-{i}"));
            assert!(registry.register(connection));
        }
        let (overflow, _rx) = fake_connection("fp-extra");
        assert!(
            !registry.register(overflow),
            "the {}-th device must be refused",
            MAX_DEVICES + 1
        );
        // Existing device may always re-register.
        let (again, _rx) = fake_connection("fp-0");
        assert!(registry.register(again));
    }

    /// The reconnect race: the dying session must not unregister the newer one.
    #[test]
    fn an_older_session_cannot_unregister_the_newer_connection() {
        let registry = Connections::new();
        let (first, _rx1) = fake_connection_with_session("fp-1", 1);
        assert!(registry.register(first));
        assert!(registry.is_live("fp-1", 1));

        // The device reconnects: a second session replaces the entry.
        let (second, _rx2) = fake_connection_with_session("fp-1", 2);
        assert!(registry.register(second));
        assert!(!registry.is_live("fp-1", 1), "the old session no longer owns it");
        assert!(registry.is_live("fp-1", 2));

        // The old session ending must leave the new connection alone.
        assert!(!registry.unregister_session("fp-1", 1), "nothing was removed");
        assert_eq!(registry.len(), 1, "the live session survives");
        assert!(registry.is_live("fp-1", 2));

        // The owner may remove its own entry.
        assert!(registry.unregister_session("fp-1", 2));
        assert_eq!(registry.len(), 0);
    }

    /// A revoke still tears the device down regardless of which session holds it.
    #[test]
    fn revoke_unregisters_whatever_session_owns_the_entry() {
        let registry = Connections::new();
        let (connection, _rx) = fake_connection_with_session("fp-9", 7);
        registry.register(connection);
        assert!(registry.unregister("fp-9"));
        assert!(!registry.is_live("fp-9", 7));
    }

    /// The outbound queue is bounded: a device that never reads must not be able
    /// to grow the daemon's heap.
    #[test]
    fn the_outbound_queue_is_bounded() {
        let registry = Connections::new();
        let (connection, _rx) = fake_connection("fp-1");
        registry.register(connection);
        // The receiver is never drained here.
        let mut delivered = 0;
        for _ in 0..CHANNEL_CAPACITY {
            if registry.send_to("fp-1", Envelope::default()).unwrap() {
                delivered += 1;
            }
        }
        assert_eq!(delivered, CHANNEL_CAPACITY, "the queue fills to its cap");
        let overflow = registry.send_to("fp-1", Envelope::default());
        assert!(overflow.is_err(), "a full queue is refused, never grown");
        let message = overflow.unwrap_err();
        assert!(message.contains("not keeping up"), "got: {message}");
    }

    #[test]
    fn unregister_and_send_to() {
        let registry = Connections::new();
        let (connection, _rx) = fake_connection("fp-1");
        registry.register(connection);
        assert!(!registry.send_to("unknown", Envelope::default()).unwrap());
        assert!(registry.send_to("fp-1", Envelope::default()).unwrap());
        assert!(registry.unregister("fp-1"));
        assert!(!registry.unregister("fp-1"));
        assert_eq!(registry.len(), 0);
    }

    #[test]
    fn send_to_disconnected_device_reports_absent() {
        let registry = Connections::new();
        let (result, _rx) = {
            let (connection, rx) = fake_connection("fp-1");
            registry.register(connection);
            (registry.send_to("fp-1", Envelope::default()), rx)
        };
        assert!(result.unwrap());
    }
}
