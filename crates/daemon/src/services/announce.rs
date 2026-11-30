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
pub fn announce_packet(
    instance: &str,
    host: &str,
    port: u16,
    caps_bits: u64,
    session: &str,
    addr: Option<[u8; 4]>,
) -> Vec<u8> {
    let pairs = vec![
        (txt::CAPS.to_string(), caps_bits.to_string()),
        (txt::SESSION.to_string(), session.to_string()),
        (txt::PROTOCOL.to_string(), PROTOCOL_VERSION.to_string()),
        (txt::NAME.to_string(), instance.to_string()),
    ];
    build_announce_with_txt(instance, host, port, &pairs, addr)
}

/// Run the announce loop until cancelled.
///
/// Binds `0.0.0.0:<MDNS_PORT>` and sends to the mDNS group each interval.
pub async fn run(
    mdns_group: std::net::SocketAddr,
    packet: Vec<u8>,
    interval: Duration,
) -> std::io::Result<()> {
    let bind = std::net::SocketAddr::from(([0, 0, 0, 0], MDNS_PORT));
    let socket = tokio::net::UdpSocket::bind(bind).await?;
    loop {
        socket.send_to(&packet, mdns_group).await?;
        tokio::time::sleep(interval).await;
    }
}