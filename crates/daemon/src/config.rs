//! Runtime configuration for `zkd`.
//!
//! Resolution order: CLI flag > environment (`ZKD_*`) > default. Everything is
//! file-light: no network-free surprises, no accounts, no telemetry hooks.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;

use zk_core::discovery::{DEFAULT_CONTROL_PORT, DEFAULT_DATA_PORT, MDNS_GROUP, MDNS_PORT};

/// Resolved daemon configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// TCP listener for the TLS control plane.
    pub listen: SocketAddr,
    /// mDNS multicast endpoint.
    pub mdns: SocketAddr,
    /// State directory (`<state>/zypherknot`).
    pub state_dir: PathBuf,
    /// Identity directory.
    pub identity_dir: PathBuf,
    /// Human device name.
    pub device_name: String,
    /// Announce interval (half of the 120s mDNS TTL).
    pub announce_interval: std::time::Duration,
    /// Data-plane listen port (file streams; separate from control).
    pub data_port: u16,
    /// Upload directory for verified incoming files.
    pub transfer_dir: PathBuf,
}

impl Config {
    /// Resolve config from env + overrides.
    pub fn resolve(listen_override: Option<u16>, data_override: Option<u16>) -> Self {
        let state_dir = state_home();
        let identity_dir = state_dir.join("identity");
        let device_name = std::env::var("ZKD_NAME").unwrap_or_else(|_| hostname());
        let port = listen_override
            .or_else(|| std::env::var("ZKD_PORT").ok().and_then(|v| v.parse().ok()))
            .unwrap_or(DEFAULT_CONTROL_PORT);

        Self {
            listen: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port)),
            mdns: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(MDNS_GROUP[0], MDNS_GROUP[1], MDNS_GROUP[2], MDNS_GROUP[3]), MDNS_PORT)),
            state_dir,
            identity_dir,
            device_name,
            announce_interval: std::time::Duration::from_secs(60),
            data_port: data_override.unwrap_or(DEFAULT_DATA_PORT),
            transfer_dir: crate::services::transfer::default_upload_dir(),
        }
    }

    /// Path of the paired-device store.
    pub fn devices_path(&self) -> PathBuf {
        self.state_dir.join("devices.json")
    }

    /// Path of the Unix domain socket for the local CLI API.
    pub fn socket_path(&self) -> PathBuf {
        self.state_dir.join("zypherknot.sock")
    }
}

/// `$XDG_STATE_HOME/zypherknot` or `~/.local/state/zypherknot`.
pub fn state_home() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            home.join(".local").join("state")
        });
    base.join("zypherknot")
}

/// Kernel hostname, falling back to "zypherknot-host".
pub fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|h| h.trim().to_string())
        .unwrap_or_else(|_| "zypherknot-host".into())
        .chars()
        .take(63)
        .collect()
}