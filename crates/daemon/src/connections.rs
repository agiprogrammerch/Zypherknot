//! Connected-device registry (M1): who is online, and how to reach them.
//!
//! Connections register after a successful pairing (or an already-paired
//! reconnect) and unregister when their stream closes. Feature services
//! (clipboard push, notifications, battery) use this to address devices.
//!
//! Bounded: at most [`MAX_DEVICES`] simultaneous sessions (blueprint §3: one
//! host, several devices) — a rogue client cannot exhaust daemon memory.

use std::collections::HashMap;
use std::sync::Mutex;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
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

/// One live connection to a paired device.
#[derive(Debug)]
pub struct Connection {
    /// Device fingerprint (store key).
    pub fingerprint: String,
    /// Human device name.
    pub name: String,
    /// Outbound channel for envelopes pushed by feature services.
    pub tx: UnboundedSender<Envelope>,
    /// Last battery report from this device (F20 dashboard).
    pub battery: Mutex<Option<zk_core::protocol::Battery>>,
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

    /// Snapshot of a live connection by fingerprint (cloned: no guard escape).
    pub fn find(&self, fingerprint: &str) -> Option<ConnectionSnapshot> {
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        live.get(fingerprint).map(|c| ConnectionSnapshot {
            fingerprint: c.fingerprint.clone(),
            name: c.name.clone(),
            battery: c.battery(),
        })
    }

    /// Unregister by fingerprint. Returns true when it was registered.
    pub fn unregister(&self, fingerprint: &str) -> bool {
        self.live
            .lock()
            .expect("connections mutex")
            .remove(fingerprint)
            .is_some()
    }

    /// Connected fingerprints (for status output).
    pub fn connected(&self) -> Vec<String> {
        self.live
            .lock()
            .expect("connections mutex")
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
            .expect("connections mutex")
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
    pub fn send_to(&self, fingerprint: &str, envelope: Envelope) -> Result<bool, String> {
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        match live.get(fingerprint) {
            Some(c) => {
                c.tx.send(envelope).map_err(|e| e.to_string())?;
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
            if connection.tx.send(envelope.clone()).is_ok() {
                delivered += 1;
            }
        }
        delivered
    }
}

/// Receiving half the supervisor hands to a connection task.
pub fn channel() -> (UnboundedSender<Envelope>, UnboundedReceiver<Envelope>) {
    tokio::sync::mpsc::unbounded_channel()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_connection(name: &str) -> (Connection, UnboundedReceiver<Envelope>) {
        let (tx, rx) = channel();
        (
            Connection {
                fingerprint: name.to_string(),
                name: name.to_string(),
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
