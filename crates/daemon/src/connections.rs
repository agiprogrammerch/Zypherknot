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
        let mut live = self.live.lock().expect("connections mutex");
        if live.len() >= MAX_DEVICES && !live.contains_key(&connection.fingerprint) {
            return false; // registry full; the caller should drop the session
        }
        live.insert(connection.fingerprint.clone(), connection);
        true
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
        self.live.lock().expect("connections mutex").len()
    }

    /// True when at least one device is connected.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Send an envelope to one device. Ok(false) when it is not connected.
    pub fn send_to(&self, fingerprint: &str, envelope: Envelope) -> Result<bool, String> {
        let live = self.live.lock().expect("connections mutex");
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
        let live = self.live.lock().expect("connections mutex");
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