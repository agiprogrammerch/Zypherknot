//! Pairing orchestration in the daemon.
//!
//! Two entry paths, one approval core:
//! - **QR path** — the host publishes an offer (code + `zypherknot://pair`
//!   URI). A client whose `PairRequest` carries the matching code is approved
//!   automatically: the code is the out-of-band check (blueprint §5.2).
//! - **Manual path** — a client connects without a code; the human approves
//!   or rejects via the local CLI after comparing code + SAS.
//!
//! Approval always lands in the durable `DeviceStore`.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use zk_core::pairing::{DeviceStore, PairingSession, PairingStatus};

/// Maximum pending (unapproved) pairing sessions.
///
/// Every unapproved `PairRequest` used to push a new session with no dedup, so
/// a peer that reconnected in a loop grew the list without bound — and each
/// entry carried an attacker-chosen `peer_name` of up to ~4 MiB.
pub const MAX_PENDING: usize = 16;

/// Bound on a device name we keep from the wire (the rest is truncated).
pub const MAX_PEER_NAME_BYTES: usize = 128;

/// Minimum spacing between two `PairRequest`s from the same fingerprint.
///
/// A request is free for the peer and costs us a session, so a flood of them is
/// free work for us and free memory for nobody.
pub const PAIR_REQUEST_COOLDOWN: Duration = Duration::from_secs(2);

/// A published QR offer.
#[derive(Debug, Clone)]
pub struct Offer {
    /// 6-digit human code.
    pub code: String,
    /// URI to render as QR (the host's primary address).
    pub uri: String,
    /// The same link for every other LAN address this host has, so a phone on
    /// a different network than the primary can still be handed a working link.
    pub alternatives: Vec<String>,
}

/// Outcome of handling a `PairRequest`.
#[derive(Debug)]
pub enum PairOutcome {
    /// Device was already paired: respond with success.
    AlreadyPaired,
    /// Approved right away via the QR code match.
    ApprovedViaCode,
    /// Waiting for the human: show code + SAS, then CLI approve/reject.
    NeedsApproval,
}

/// Best-effort LAN IPv4 of this host (routing-table probe, no traffic sent).
///
/// This is the address the kernel would use to leave the machine, which is
/// the right default for a host with one real network — but see
/// [`lan_addresses`] for the case that matters here: a host with two Wi-Fi
/// adapters (or Wi-Fi plus Ethernet) has one address *per* network, and the
/// phone is on exactly one of them, so publishing only this one can hand out an
/// address the phone can never route to.
pub fn lan_ip() -> Option<[u8; 4]> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("198.51.100.1:9").ok()?;
    match socket.local_addr().ok()? {
        std::net::SocketAddr::V4(v4) => Some(v4.ip().octets()),
        _ => None,
    }
}

/// One row of `/proc/net/route`: a subnet and the interface that serves it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Route {
    /// Subnet base address.
    network: std::net::Ipv4Addr,
    /// Prefix length of the mask.
    prefix: u32,
    /// Interface the subnet is routed on.
    interface: String,
}

impl Route {
    /// Does this route carry `ip`?
    fn contains(&self, ip: std::net::Ipv4Addr) -> bool {
        let mask = if self.prefix == 0 {
            0
        } else {
            u32::MAX << (32 - self.prefix)
        };
        (u32::from(ip) & mask) == (u32::from(self.network) & mask)
    }

    /// The broadcast address of this route's subnet.
    fn broadcast(&self) -> std::net::Ipv4Addr {
        let mask = if self.prefix == 0 {
            0
        } else {
            u32::MAX << (32 - self.prefix)
        };
        std::net::Ipv4Addr::from(u32::from(self.network) | !mask)
    }
}

/// True for addresses the phone can plausibly reach over the LAN (RFC1918).
fn is_private_lan(ip: std::net::Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    (a == 10) || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168)
}

/// Parse a `/proc/net/route` table (one subnet per row).
///
/// The kernel writes both the destination and the mask as raw bytes in
/// *network* order, printed as hex — so `001FA8C0` reads left to right as
/// 00.1F.A8.C0 and the address is 192.168.31.0. Reading the hex as a plain
/// integer would give 0.20.31.192 and never match a single route.
fn parse_routes(text: &str) -> Vec<Route> {
    let mut routes = Vec::new();
    for line in text.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 8 {
            continue;
        }
        let Ok(destination) = u32::from_str_radix(fields[1], 16) else {
            continue;
        };
        let Ok(mask) = u32::from_str_radix(fields[7], 16) else {
            continue;
        };
        // Byte-swap: the printed hex is the packed network-order bytes.
        routes.push(Route {
            network: std::net::Ipv4Addr::from(destination.swap_bytes()),
            prefix: mask.swap_bytes().count_ones(),
            interface: fields[0].to_string(),
        });
    }
    routes
}

/// Parse the addresses this host owns out of `/proc/net/fib_trie`.
///
/// The trie lists a `/32 host LOCAL` entry above every address the kernel
/// considers local: both host addresses and subnet broadcasts.
fn parse_local_addresses(text: &str) -> Vec<std::net::Ipv4Addr> {
    // The trie prints an address, then its type on the next line:
    //     |-- 192.168.31.201
    //        /32 host LOCAL
    // A `/32 link BROADCAST` line instead of LOCAL means a broadcast address,
    // which the kernel already tells us apart — but the route check below
    // keeps it out either way.
    let mut addresses = Vec::new();
    let mut pending: Option<std::net::Ipv4Addr> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("|-- ") {
            pending = rest.trim().parse::<std::net::Ipv4Addr>().ok();
            continue;
        }
        let is_local = trimmed.ends_with("host LOCAL");
        if let (Some(ip), true) = (pending, is_local) {
            addresses.push(ip);
        }
        pending = None;
    }
    addresses
}

/// Which of `addresses` are real LAN addresses a phone could dial.
///
/// An address qualifies when it is private, not loopback, not the broadcast of
/// its own subnet, and the interface serving its subnet is up. The last test is
/// what keeps Docker/LXC/libvirt bridges out: their subnets are private too,
/// but their interfaces are down and nothing routes there.
fn reachable_lan_addresses(
    routes: &[Route],
    addresses: &[std::net::Ipv4Addr],
    up_interfaces: &[String],
    preferred: Option<std::net::Ipv4Addr>,
) -> Vec<String> {
    let mut found: Vec<std::net::Ipv4Addr> = Vec::new();
    for ip in addresses {
        if ip.is_loopback() || !is_private_lan(*ip) {
            continue;
        }
        // Two adapters in the same subnet both have a route for it, so the
        // longest prefix is a set of candidates: the address is reachable when
        // any of those interfaces is up.
        let candidates: Vec<&Route> = routes.iter().filter(|route| route.contains(*ip)).collect();
        let Some(longest) = candidates.iter().map(|route| route.prefix).max() else {
            continue;
        };
        let serving: Vec<&&Route> = candidates
            .iter()
            .filter(|route| route.prefix == longest)
            .collect();
        if serving.iter().any(|route| route.broadcast() == *ip) {
            continue;
        }
        if !serving
            .iter()
            .any(|route| up_interfaces.iter().any(|name| name == &route.interface))
        {
            continue;
        }
        if !found.contains(ip) {
            found.push(*ip);
        }
    }

    // The address the kernel would route out of comes first: that is the
    // historical "primary" the rest of the product expects.
    let mut ordered = Vec::with_capacity(found.len());
    if let Some(preferred) = preferred {
        if found.contains(&preferred) {
            ordered.push(preferred);
        }
    }
    for ip in found {
        if !ordered.contains(&ip) {
            ordered.push(ip);
        }
    }
    ordered
        .into_iter()
        .map(|ip| ip.to_string())
        .collect()
}

/// Which interfaces are up, from `/sys/class/net/*/operstate`.
fn up_interfaces() -> Vec<String> {
    let mut up = Vec::new();
    let Ok(entries) = std::fs::read_dir("/sys/class/net") else {
        return up;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let state = std::fs::read_to_string(entry.path().join("operstate"))
            .unwrap_or_default();
        if state.trim() == "up" {
            up.push(name);
        }
    }
    up
}

/// Every LAN address this host has, best first.
///
/// A host with two Wi-Fi adapters has one address per network, and the phone
/// is on exactly one of them — so pairing must offer all of them rather than
/// only the address the kernel happens to prefer.
pub fn lan_addresses() -> Vec<String> {
    let routes = std::fs::read_to_string("/proc/net/route")
        .map(|text| parse_routes(&text))
        .unwrap_or_default();
    let locals = std::fs::read_to_string("/proc/net/fib_trie")
        .map(|text| parse_local_addresses(&text))
        .unwrap_or_default();
    reachable_lan_addresses(&routes, &locals, &up_interfaces(), lan_ip().map(|[a, b, c, d]| {
        std::net::Ipv4Addr::new(a, b, c, d)
    }))
}

pub struct PairingManager {
    identity: zk_core::identity::Identity,
    store: DeviceStore,
    /// Current QR offer (code + URI), at most one at a time.
    offer: Option<(String, String, std::time::Instant)>,
    /// Pending sessions awaiting human decision, keyed by fingerprint.
    pending: Mutex<Vec<PairingSession>>,
    /// Host display name (for PairChallenge copy).
    host_name: String,
    /// Offer lifetime.
    offer_ttl: Duration,
    /// Last `handle_request` timestamp per fingerprint (rate limit), bounded.
    last_request: Vec<(String, Instant)>,
    /// True when `last_seen_ms` changed in memory but is not on disk yet.
    ///
    /// Persisting used to happen on every reconnect *while the pairing mutex was
    /// held*, which is file I/O on the async task's critical path. The write is
    /// now batched onto the supervisor's tick.
    seen_dirty: bool,
}

impl PairingManager {
    /// Wrap an identity + device store.
    pub fn new(
        identity: zk_core::identity::Identity,
        store: DeviceStore,
        host_name: String,
    ) -> Self {
        Self {
            identity,
            store,
            offer: None,
            pending: Mutex::new(Vec::new()),
            host_name,
            offer_ttl: Duration::from_secs(120),
            last_request: Vec::new(),
            seen_dirty: false,
        }
    }

    /// Access the device store.
    pub fn store(&self) -> &DeviceStore {
        &self.store
    }

    /// Host fingerprint hex (sent in PairChallenge).
    pub fn fingerprint(&self) -> &str {
        self.identity.fingerprint()
    }

    /// Publish (or refresh) a QR offer.
    ///
    /// `addresses` is the pre-computed [`lan_addresses`] result: the caller
    /// resolves it on the blocking pool, because this function runs while the
    /// pairing mutex is held and reading `/proc` there parked every other
    /// pairing request on file I/O.
    pub fn start_offer(&mut self, listen_port: u16, addresses: &[String]) -> Offer {
        let code = zk_core::pairing::pairing_code();
        // The phone must be able to reach us: prefer the routable LAN IP over
        // the hostname (Android cannot resolve `hostname.local` without an
        // mDNS resolver, and most do not have one).
        let host = lan_ip()
            .map(|[a, b, c, d]| format!("{a}.{b}.{c}.{d}"))
            .unwrap_or_else(|| self.host_name.clone());
        let uri = zk_core::discovery::PairingLink {
            host,
            port: listen_port,
            fingerprint: self.identity.fingerprint().to_string(),
            code: code.clone(),
        }
        .to_uri();
        // Every LAN address gets a link: two Wi-Fi adapters mean two
        // networks, and only one of them holds the phone.
        let mut alternatives = Vec::new();
        for address in addresses {
            let candidate = zk_core::discovery::PairingLink {
                host: address.clone(),
                port: listen_port,
                fingerprint: self.identity.fingerprint().to_string(),
                code: code.clone(),
            }
            .to_uri();
            if candidate != uri && !alternatives.contains(&candidate) {
                alternatives.push(candidate);
            }
        }
        let all = Some((code.clone(), uri.clone(), std::time::Instant::now()));
        self.offer = all;
        Offer {
            code,
            uri,
            alternatives,
        }
    }

    /// Handle an incoming pair request; returns how to proceed.
    pub fn handle_request(
        &mut self,
        name: &str,
        device_id: u64,
        platform: &str,
        caps: u64,
        client_fingerprint: &str,
        presented_code: Option<&str>,
    ) -> PairOutcome {
        // Bounded three ways before anything is allocated: the rate limit (one
        // request per fingerprint per [`PAIR_REQUEST_COOLDOWN`]), a pending list
        // keyed by fingerprint (a retry refreshes instead of appending) and a
        // `peer_name` truncated to [`MAX_PEER_NAME_BYTES`].
        if self.store.is_paired(client_fingerprint) {
            // The persist error is logged: an unwritten last-seen used to be
            // swallowed by the caller's `let _ =`.
            if let Err(e) = self.store.touch(client_fingerprint) {
                eprintln!("zkd: could not update last-seen for a paired device: {e}");
            }
            return PairOutcome::AlreadyPaired;
        }

        // Rate limit: a peer may not spend our memory for free.
        let now = Instant::now();
        self.last_request
            .retain(|(_, at)| now.duration_since(*at) < PAIR_REQUEST_COOLDOWN);
        let cooled_down = self
            .last_request
            .iter()
            .any(|(fp, at)| fp == client_fingerprint && now.duration_since(*at) < PAIR_REQUEST_COOLDOWN);
        if cooled_down {
            return PairOutcome::NeedsApproval;
        }
        if self.last_request.len() >= MAX_PENDING {
            self.last_request.remove(0);
        }
        self.last_request.push((client_fingerprint.to_string(), now));

        let name = PairingManager::bound_peer_name(name);

        let offer_matches = self
            .offer
            .as_ref()
            .filter(|(_, _, born)| born.elapsed() < self.offer_ttl)
            .map(|(code, _, _)| code.as_str())
            .zip(presented_code)
            .is_some_and(|(expected, presented)| expected == presented);

        let mut session = PairingSession::begin(
            &self.identity,
            name.as_str(),
            device_id,
            platform,
            caps,
            client_fingerprint,
        );

        if offer_matches {
            // QR is the out-of-band check: code match == human verified it.
            self.commit(session.approve());
            return PairOutcome::ApprovedViaCode;
        }

        // Dedup by fingerprint: a device that retries must refresh its existing
        // pending session, not accumulate one per attempt.
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.retain(|s| s.peer_fingerprint() != client_fingerprint);
        if pending.len() >= MAX_PENDING {
            // Bounded: the oldest pending session goes, so a flood cannot grow
            // the list (and every entry is at most a bounded name).
            if let Some(oldest) = pending.first().cloned() {
                eprintln!(
                    "zkd: {MAX_PENDING} pairings already pending; dropping the request from {}",
                    PairingManager::bound_peer_name(&oldest.peer_name)
                );
            }
            pending.remove(0);
        }
        pending.push(session.clone());
        drop(session);
        PairOutcome::NeedsApproval
    }

    /// Approve a pending pairing by client fingerprint (CLI action).
    pub fn approve_pending(&mut self, fingerprint: &str) -> Result<String, String> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let Some(index) = pending
            .iter()
            .position(|s| s.peer_fingerprint() == fingerprint)
        else {
            return Err(format!("no pending pairing for {fingerprint}"));
        };
        let mut session = pending.remove(index);
        if session.is_expired() {
            session.expire();
            return Err("pairing expired".into());
        }
        let record = session.approve();
        let sas = session.sas().to_string();
        drop(pending);
        self.commit(record);
        Ok(sas)
    }

    /// Reject a pending pairing by fingerprint.
    pub fn reject_pending(&mut self, fingerprint: &str) -> Result<(), String> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let Some(index) = pending
            .iter()
            .position(|s| s.peer_fingerprint() == fingerprint)
        else {
            return Err(format!("no pending pairing for {fingerprint}"));
        };
        pending.remove(index);
        Ok(())
    }

    /// Pending session summaries for the CLI.
    pub fn pending_summaries(&self) -> Vec<(String, String, String, String, PairingStatus)> {
        // (fingerprint, name, code, sas, status)
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|s| {
                (
                    s.peer_fingerprint().to_string(),
                    s.peer_name.clone(),
                    s.code().to_string(),
                    s.sas().to_string(),
                    s.status(),
                )
            })
            .collect()
    }

    /// Expire stale pending sessions (called by the supervisor tick).
    pub fn expire_stale(&mut self) -> usize {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let mut expired = 0;
        for session in pending.iter_mut() {
            if session.is_expired() {
                session.expire();
                expired += 1;
            }
        }
        pending.retain(|s| s.status() == PairingStatus::Pending);
        expired
    }

    /// Persist an approved device.
    fn commit(&mut self, record: zk_core::pairing::DeviceRecord) {
        if let Err(e) = self.store.upsert(record) {
            eprintln!("zkd: failed to persist paired device: {e}");
        }
    }

    /// Truncate a peer-supplied device name to the pending-session budget.
    ///
    /// The name is attacker-controlled and arrives inside a 4 MiB frame; keeping
    /// it whole in a session (and in every summary the CLI prints) is how one
    /// request turned into megabytes of retained RAM.
    pub fn bound_peer_name(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.len() <= MAX_PEER_NAME_BYTES {
        return trimmed.to_string();
    }
    let mut cut = MAX_PEER_NAME_BYTES;
    while !trimmed.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &trimmed[..cut])
}

/// Host display name (for PairChallenge copy).
    pub fn host_name(&self) -> &str {
        &self.host_name
    }

    /// Revoke a paired device (durable; used by the CLI).
    pub fn store_revoke(
        &mut self,
        fingerprint: &str,
    ) -> Result<bool, zk_core::pairing::StoreError> {
        self.store.revoke(fingerprint)
    }

    /// Record a successful connection **in memory only** (no disk write).
    ///
    /// This runs on every reconnect, i.e. whenever a phone wakes up, so it must
    /// not do file I/O while the caller holds the pairing mutex. Pair it with
    /// [`PairingManager::flush_seen`] on the supervisor's tick.
    pub fn note_seen(&mut self, fingerprint: &str) {
        if let Some(device) = self.store.find_mut(fingerprint) {
            device.last_seen_ms = zk_core::pairing::now_ms();
            self.seen_dirty = true;
        }
    }

    /// Persist batched last-seen updates. Returns true when it wrote.
    ///
    /// Bounded work: at most one small JSON write per tick, and nothing at all
    /// when no device reconnected.
    pub fn flush_seen(&mut self) -> bool {
        if !self.seen_dirty {
            return false;
        }
        self.seen_dirty = false;
        match self.store.persist() {
            Ok(()) => true,
            Err(e) => {
                eprintln!("zkd: failed to persist last-seen updates: {e}");
                false
            }
        }
    }

    /// Record a successful connection immediately (durable; local CLI paths).
    pub fn store_touch(&mut self, fingerprint: &str) -> Result<(), zk_core::pairing::StoreError> {
        self.seen_dirty = false;
        self.store.touch(fingerprint)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> PairingManager {
        PairingManager::new(
            zk_core::identity::Identity::generate().unwrap(),
            DeviceStore::load_or_create(
                tempfile::tempdir().unwrap().path().join("devices.json"),
            )
            .unwrap(),
            "test-host".into(),
        )
    }

    /// A peer name is attacker-controlled: it must be bounded.
    #[test]
    fn peer_names_are_bounded() {
        assert_eq!(PairingManager::bound_peer_name("Pixel"), "Pixel");
        let long = "x".repeat(MAX_PEER_NAME_BYTES * 4);
        let bounded = PairingManager::bound_peer_name(&long);
        assert!(bounded.len() <= MAX_PEER_NAME_BYTES + "…".len());
        assert!(bounded.ends_with('…'), "the truncation is visible");
        // Multi-byte input must not panic on a char boundary.
        let emoji = "😀".repeat(MAX_PEER_NAME_BYTES);
        assert!(PairingManager::bound_peer_name(&emoji).len() <= MAX_PEER_NAME_BYTES + 4);
    }

    /// Repeated unapproved requests must not grow the pending list.
    #[test]
    fn repeated_requests_dedup_by_fingerprint() {
        let mut manager = manager();
        let fp = "ab".repeat(32);
        for _ in 0..8 {
            let outcome = manager.handle_request("spam", 1, "android", 0, &fp, Some("000000"));
            assert!(matches!(outcome, PairOutcome::NeedsApproval));
        }
        assert_eq!(
            manager.pending_summaries().len(),
            1,
            "one pending session per fingerprint, not one per request"
        );
    }

    /// A flood of *distinct* fingerprints is capped, not unbounded.
    #[test]
    fn the_pending_list_is_capped() {
        let mut manager = manager();
        for i in 0..(MAX_PENDING * 3) {
            let fp = format!("{i:064x}");
            manager.handle_request("flood", 1, "android", 0, &fp, None);
        }
        assert!(
            manager.pending_summaries().len() <= MAX_PENDING,
            "pending pairings are bounded at {MAX_PENDING}, got {}",
            manager.pending_summaries().len()
        );
    }

    /// One request per fingerprint per cooldown window.
    #[test]
    fn requests_are_rate_limited_per_fingerprint() {
        let mut manager = manager();
        let fp = "cd".repeat(32);
        let other = "ef".repeat(32);
        // The first request registers.
        manager.handle_request("first", 1, "android", 0, &fp, None);
        // Inside the cooldown the same fingerprint is ignored (no new session).
        manager.handle_request("second", 1, "android", 0, &fp, None);
        assert_eq!(manager.pending_summaries().len(), 1);
        // A different fingerprint is still welcome.
        manager.handle_request("other", 1, "android", 0, &other, None);
        assert_eq!(manager.pending_summaries().len(), 2);
    }

    /// A route table shaped like the machine this bug was found on: two Wi-Fi
    /// adapters in the same subnet, plus down bridges for Docker/LXC/libvirt.
    const ROUTES: &str = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\nwlan0\t00000000\t01001FA8C0\t0003\t0\t0\t601\t00000000\t0\t0\t0\nwlan1\t00000000\t01001FA8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\nlxcbr0\t0003000A\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0\nwlan0\t001FA8C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0\nlo\t0000007F\t00000000\t0001\t0\t0\t0\t000000FF\t0\t0\t0\ndocker0\t000011AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0\nwlan1\t001FA8C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0\n";

    fn routes() -> Vec<Route> {
        parse_routes(ROUTES)
    }

    #[test]
    fn routes_parse_hex_network_order() {
        let parsed = routes();
        assert!(parsed.iter().any(|r| r.interface == "wlan1" && r.prefix == 24));
        assert!(parsed.iter().any(|r| r.interface == "docker0" && r.prefix == 16));
        assert!(parsed.iter().any(|r| r.interface == "lo" && r.prefix == 8));
    }

    #[test]
    fn local_addresses_come_from_the_trie() {
        let trie = "           |-- 192.168.31.201\n              /32 host LOCAL\n           |-- 192.168.31.255\n              /32 link BROADCAST\n           |-- 10.0.3.1\n              /32 host LOCAL\n";
        let found = parse_local_addresses(trie);
        assert_eq!(
            found.len(),
            2,
            "a link BROADCAST entry is not a host address",
        );
        assert!(found.contains(&"192.168.31.201".parse().unwrap()));
    }

    #[test]
    fn only_up_interface_addresses_are_offered() {
        let locals: Vec<std::net::Ipv4Addr> = vec![
            "192.168.31.201".parse().unwrap(), // wlan0
            "192.168.31.237".parse().unwrap(), // wlan1
            "172.17.0.1".parse().unwrap(),     // docker0 (down)
            "10.0.3.1".parse().unwrap(),       // lxcbr0 (down)
            "127.0.0.1".parse().unwrap(),      // loopback
        ];
        let up = vec!["lo".to_string(), "wlan0".to_string(), "wlan1".to_string()];
        let found = reachable_lan_addresses(&routes(), &locals, &up, None);
        assert_eq!(found, vec!["192.168.31.201", "192.168.31.237"]);
    }

    #[test]
    fn subnet_broadcasts_are_never_offered() {
        let locals: Vec<std::net::Ipv4Addr> =
            vec!["192.168.31.255".parse().unwrap(), "192.168.31.201".parse().unwrap()];
        let up = vec!["wlan0".to_string()];
        let found = reachable_lan_addresses(&routes(), &locals, &up, None);
        assert_eq!(found, vec!["192.168.31.201"], "the broadcast is not a host");
    }

    #[test]
    fn the_preferred_address_comes_first() {
        let locals: Vec<std::net::Ipv4Addr> =
            vec!["192.168.31.201".parse().unwrap(), "192.168.31.237".parse().unwrap()];
        let up = vec!["wlan0".to_string(), "wlan1".to_string()];
        let preferred = "192.168.31.237".parse().unwrap();
        assert_eq!(
            reachable_lan_addresses(&routes(), &locals, &up, Some(preferred)),
            vec!["192.168.31.237", "192.168.31.201"],
        );
    }

    #[test]
    fn vpn_addresses_stay_out() {
        let locals: Vec<std::net::Ipv4Addr> =
            vec!["100.95.164.78".parse().unwrap(), "192.168.31.201".parse().unwrap()];
        let up = vec!["tailscale0".to_string(), "wlan0".to_string()];
        assert_eq!(
            reachable_lan_addresses(&routes(), &locals, &up, None),
            vec!["192.168.31.201"],
        );
    }
}
