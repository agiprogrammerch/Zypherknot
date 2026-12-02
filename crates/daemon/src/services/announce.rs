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
) -> Vec<u8> {
    let pairs = vec![
        (txt::CAPS.to_string(), caps_bits.to_string()),
        (txt::SESSION.to_string(), session.to_string()),
        (txt::PROTOCOL.to_string(), PROTOCOL_VERSION.to_string()),
        (txt::NAME.to_string(), instance.to_string()),
        (txt::DATA_PORT.to_string(), data_port.to_string()),
    ];
    build_announce_with_txt(instance, host, port, &pairs, addr)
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


/// Run the announce loop until cancelled.
///
/// Binds `0.0.0.0:<MDNS_PORT>` cooperatively and sends to the mDNS group each
/// interval.
pub async fn run(
    mdns_group: std::net::SocketAddr,
    packet: Vec<u8>,
    interval: Duration,
) -> std::io::Result<()> {
    let socket = bind_mdns_socket()?;
    loop {
        socket.send_to(&packet, mdns_group).await?;
        tokio::time::sleep(interval).await;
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
            announce_packet("test-host", "test-host", 47891, 7, "x11", None, 47892);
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
}
