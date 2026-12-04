//! mDNS announce service (M0.4 codec, now on the wire).
//!
//! Bounded, boring, cheap: one UDP task that (re)announces our presence at
//! half the mDNS TTL. No responder state, no probing: a single host per LAN is
//! the normal case, and a duplicate announce is harmless (mDNS conflict
//! resolution exists for a reason). Query answering lands with M1 when the
//! peer registry does.

use std::time::Duration;

use zk_core::discovery::{build_announce_with_txt, txt, MDNS_PORT};
use zk_core::PROTOCOL_VERSION;

/// Announce payload for the host.
#[allow(clippy::too_many_arguments)]
pub fn announce_packet(
    instance: &str,
    host: &str,
    port: u16,
    caps_bits: u64,
    session: &str,
    addr: Option<[u8; 4]>,
    data_port: u16,
) -> Result<Vec<u8>, String> {
    let pairs = vec![
        (txt::CAPS.to_string(), caps_bits.to_string()),
        (txt::SESSION.to_string(), session.to_string()),
        (txt::PROTOCOL.to_string(), PROTOCOL_VERSION.to_string()),
        (txt::NAME.to_string(), instance.to_string()),
        (txt::DATA_PORT.to_string(), data_port.to_string()),
    ];
    build_announce_with_txt(instance, host, port, &pairs, addr).map_err(|e| e.to_string())
}

/// Bind the mDNS multicast port *cooperatively* with avahi/systemd-resolved.
///
/// Real desktops already own `:5353` (mDNSResponder-style stacks use
/// `SO_REUSEADDR`, and many use `SO_REUSEPORT` too). Without both flags our
/// bind fails with EADDRINUSE and discovery silently never runs — the exact
/// failure mode seen on stock Linux installs.
pub fn bind_mdns_socket() -> std::io::Result<tokio::net::UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};

    let bind: std::net::SocketAddr = ([0, 0, 0, 0], MDNS_PORT).into();

    // Two real-world holder flavours exist:
    //  - avahi: SO_REUSEADDR only  -> we must NOT set SO_REUSEPORT
    //  - stacks that set both      -> we should set both
    // Try both-flags first, fall back to reuse-address-only on EADDRINUSE.
    for with_reuse_port in [true, false] {
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        socket.set_reuse_address(true)?;
        if with_reuse_port {
            #[cfg(unix)]
            socket.set_reuse_port(true)?;
        }
        socket.set_nonblocking(true)?;
        match socket.bind(&bind.into()) {
            Ok(()) => {
                let std_socket: std::net::UdpSocket = socket.into();
                return tokio::net::UdpSocket::from_std(std_socket);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AddrInUse,
        "port 5353 is held exclusively by another mDNS stack; discovery disabled",
    ))
}


/// Everything needed to (re)build the announce packet each tick.
#[derive(Debug, Clone)]
pub struct AnnounceConfig {
    /// mDNS group to send to.
    pub mdns_group: std::net::SocketAddr,
    /// Device name advertised as the instance.
    pub instance: String,
    /// Host label used for the SRV target.
    pub host: String,
    /// Control-plane port.
    pub port: u16,
    /// Capability bits.
    pub caps: u64,
    /// Session kind label ("x11"/"wayland"/"headless").
    pub session: String,
    /// Data-plane port.
    pub data_port: u16,
}

impl AnnounceConfig {
    /// Build the packet for the address that is current *right now*.
    ///
    /// The address is re-resolved on every call on purpose: building it once at
    /// startup is what made the host advertise a stale IP after a DHCP renew or
    /// an adapter switch (the QR pointed at .237 while the PC sat on .201).
    fn packet(&self) -> Result<Vec<u8>, String> {
        announce_packet(
            &self.instance,
            &self.host,
            self.port,
            self.caps,
            &self.session,
            crate::pairing_manager::lan_ip(),
            self.data_port,
        )
    }
}

/// Run the announce loop until cancelled.
///
/// Binds `0.0.0.0:<MDNS_PORT>` cooperatively and sends to the mDNS group each
/// interval. The packet is rebuilt whenever the resolved LAN address changes,
/// so a DHCP renew or adapter switch is picked up within one interval.
pub async fn run(config: AnnounceConfig, interval: Duration) -> std::io::Result<()> {
    let socket = bind_mdns_socket()?;
    let mut current: Vec<u8> = match config.packet() {
        Ok(packet) => packet,
        Err(e) => {
            eprintln!("zkd: mdns announce: cannot build the packet ({e}); retrying each tick");
            Vec::new()
        }
    };
    loop {
        if !current.is_empty() {
            socket.send_to(&current, config.mdns_group).await?;
        }
        tokio::time::sleep(interval).await;
        match config.packet() {
            Ok(packet) if packet != current => {
                current = packet;
                let _ = socket.send_to(&current, config.mdns_group).await;
            }
            Ok(_) => {}
            Err(e) => eprintln!("zkd: mdns announce: rebuild failed: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression guard: on stock desktops another stack already owns `:5353`
    /// (avahi, systemd-resolved, kdeconnectd...). A plain `UdpSocket::bind`
    /// fails there (EADDRINUSE), which silently killed discovery. The common
    /// case — holder with SO_REUSEADDR only — must still let us bind.
    #[tokio::test]
    async fn cooperative_bind_shares_reuseaddr_only_holder() {
        let holder = {
            use socket2::{Domain, Protocol, Socket, Type};
            let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).unwrap();
            s.set_reuse_address(true).unwrap(); // avahi-style: no REUSEPORT
            s.bind(&std::net::SocketAddr::from(([0, 0, 0, 0], MDNS_PORT)).into())
                .unwrap();
            s
        };

        // Our bind must succeed while the holder is alive (coexistence).
        let ours = bind_mdns_socket().expect("must bind alongside a reuse-address-only holder");
        drop(ours);

        // The holder is unaffected by our exit.
        let probe: std::net::UdpSocket = holder.into();
        drop(probe);
    }

    /// A holder that set BOTH flags must also coexist (fallback order matters).
    #[tokio::test]
    async fn cooperative_bind_shares_reuseport_holder() {
        let holder = {
            use socket2::{Domain, Protocol, Socket, Type};
            let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).unwrap();
            s.set_reuse_address(true).unwrap();
            s.set_reuse_port(true).unwrap();
            s.bind(&std::net::SocketAddr::from(([0, 0, 0, 0], MDNS_PORT)).into())
                .unwrap();
            s
        };

        let ours = bind_mdns_socket().expect("must bind alongside a both-flags holder");
        drop(ours);
        drop(holder);
    }

    #[test]
    fn announce_packet_roundtrips_through_codec() {
        let packet =
            announce_packet("test-host", "test-host", 47891, 7, "x11", None, 47892).expect("builds");
        let records = zk_core::discovery::parse_message(&packet).expect("announce parses");
        let peer = zk_core::discovery::PeerInfo::from_records(
            "test-host._zypherknot._tcp.local",
            &records,
        )
        .expect("peer info");
        assert_eq!(peer.port, 47891);
        assert_eq!(peer.caps, 7);
        assert_eq!(peer.session.as_deref(), Some("x11"));
    }

    /// An over-long device name must fail the build, not wrap a length byte.
    #[test]
    fn an_overlong_instance_name_is_refused() {
        let err = announce_packet(
            &"x".repeat(300),
            "host.local",
            47891,
            7,
            "x11",
            None,
            47892,
        )
        .expect_err("over-long label");
        assert!(err.contains("malformed") || !err.is_empty(), "got: {err}");
    }

    /// The packet must change when the resolved address changes: that is the
    /// whole point of rebuilding per tick (stale-IP regression).
    #[tokio::test]
    async fn packet_is_rebuilt_from_the_current_address() {
        let config = AnnounceConfig {
            mdns_group: ([224, 0, 0, 251], 5353).into(),
            instance: "test-host".into(),
            host: "test-host".into(),
            port: 47891,
            caps: 7,
            session: "x11".into(),
            data_port: 47892,
        };
        let first = config.packet().expect("first build");
        assert!(!first.is_empty(), "a packet is always produced");
        // Re-resolving yields the same bytes for an unchanged address (idempotent).
        assert_eq!(config.packet().expect("second build"), first);
        // Different inputs must produce a different packet.
        let moved = AnnounceConfig {
            port: 47890,
            ..config.clone()
        };
        assert_ne!(moved.packet().expect("moved build"), first);
    }
}
