//! Discovery (M0.4): mDNS announce/query codec and the pairing-URI fallback.
//!
//! Composition:
//! 1. **Session detection** — which desktop session the daemon runs in
//!    (X11 / Wayland / headless), announced so peers can decide degraded tiers.
//! 2. **mDNS codec** — build/parse PTR/SRV/TXT/A messages for
//!    `_zypherknot._tcp.local`. Pure functions over `Vec<u8>`: no sockets here,
//!    which keeps this module deterministic and unit-testable offline; the
//!    daemon (M0.7) owns the UDP socket on `224.0.0.251:5353`.
//! 3. **Pairing link** — `zypherknot://pair?...` URI used when mDNS is blocked
//!    (guest Wi-Fi with AP isolation). Parsed/percent-decoded by hand: no URL
//!    crate in the dependency budget.
//!
//! Memory: all buffers are caller-provided or small `Vec`s; nothing is cached.

use std::collections::HashMap;

/// mDNS service type (trailing dot = FQDN form).
pub const SERVICE_TYPE: &str = "_zypherknot._tcp.local.";

/// mDNS multicast group (224.0.0.251, RFC 6762).
pub const MDNS_GROUP: [u8; 4] = [224, 0, 0, 251];
/// mDNS UDP port (5353).
pub const MDNS_PORT: u16 = 5353;

/// Default control-plane port when a TXT record omits one.
pub const DEFAULT_CONTROL_PORT: u16 = 47891;

/// Default port for the TLS data plane (file streams; separate from control).
pub const DEFAULT_DATA_PORT: u16 = 47892;

// ---------------------------------------------------------------------------
// Session detection (feed the caps/TXT announcement)
// ---------------------------------------------------------------------------

/// What kind of Linux session the host runs — drives capability tiers
/// (blueprint §14: KVM full on X11, libei on modern Wayland, degraded below).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    /// X11 session: XTest/XQueryPointer available.
    X11,
    /// Wayland session: portal + libei paths apply.
    Wayland,
    /// No graphical session (SSH/headless host).
    Headless,
}

impl SessionKind {
    /// Wire token used in mDNS TXT records.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::X11 => "x11",
            Self::Wayland => "wayland",
            Self::Headless => "headless",
        }
    }
}

/// Detect the session from a live process environment.
pub fn detect_session() -> SessionKind {
    let get = |key: &str| std::env::var(key).ok();
    detect_session_from(get("WAYLAND_DISPLAY"), get("DISPLAY"))
}

/// Pure session detection (testable without touching the environment).
pub fn detect_session_from(wayland_display: Option<String>, display: Option<String>) -> SessionKind {
    match (wayland_display, display) {
        (Some(w), _) if !w.is_empty() => SessionKind::Wayland,
        (_, Some(d)) if !d.is_empty() => SessionKind::X11,
        _ => SessionKind::Headless,
    }
}

// ---------------------------------------------------------------------------
// DNS message model + codec
// ---------------------------------------------------------------------------

/// Parsed mDNS resource record (only the types we announce/query).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    /// PTR: service instance name -> service type (`_zypherknot._tcp.local`).
    Ptr {
        /// Owner name the PTR hangs under (usually the service type).
        name: String,
        /// Target instance name.
        target: String,
    },
    /// SRV: instance name -> host:port.
    Srv {
        /// Instance name owning the record.
        name: String,
        /// Hostname to connect to.
        host: String,
        /// Control-plane port.
        port: u16,
    },
    /// TXT: instance name -> key/value pairs (caps, session, version...).
    Txt {
        /// Instance name owning the record.
        name: String,
        /// Key/value pairs in record order.
        pairs: Vec<(String, String)>,
    },
    /// A: host name -> IPv4 address.
    A {
        /// Hostname the address belongs to.
        name: String,
        /// IPv4 address bytes.
        addr: [u8; 4],
    },
}

/// Field numbers used in our TXT records (kept tiny: mDNS packets are small).
pub mod txt {
    /// Capability bits as a decimal string.
    pub const CAPS: &str = "caps";
    /// Session kind token ("x11"/"wayland"/"headless").
    pub const SESSION: &str = "sess";
    /// Wire protocol version.
    pub const PROTOCOL: &str = "proto";
    /// Human device name.
    pub const NAME: &str = "name";
    /// Data-plane port (file transfers).
    pub const DATA_PORT: &str = "dataport";
}

/// mDNS codec failures (no external error crates — budget).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MdnsError {
    /// Header shorter than 12 bytes.
    TruncatedHeader,
    /// A section ended mid-record.
    TruncatedRecord {
        /// Which section truncated ("question"/"answer"/...).
        section: &'static str,
    },
    /// Name label exceeded 63 bytes or the name exceeded 255.
    BadName,
    /// Compression pointer escaped the packet.
    BadPointer,
    /// Unsupported record type.
    UnknownType(u16),
}

impl std::fmt::Display for MdnsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TruncatedHeader => write!(f, "mDNS header truncated"),
            Self::TruncatedRecord { section } => write!(f, "truncated record in {section}"),
            Self::BadName => write!(f, "malformed DNS name"),
            Self::BadPointer => write!(f, "escape compression pointer"),
            Self::UnknownType(t) => write!(f, "unsupported record type {t}"),
        }
    }
}

impl std::error::Error for MdnsError {}

/// Encode a domain name into label form (no compression) at `out`.
///
/// Returns an error when a label exceeds the 255-byte DNS limit: silently
/// wrapping `label.len() as u8` would emit a corrupt name that no resolver can
/// read back (and would advertise an address nobody can connect to).
fn encode_name(name: &str, out: &mut Vec<u8>) -> Result<(), MdnsError> {
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() {
            continue;
        }
        if label.len() > 255 {
            return Err(MdnsError::BadName);
        }
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    Ok(())
}

/// Decode a name starting at `pos`, following compression pointers.
/// Returns the decoded (dot-form, no trailing dot) name and bytes consumed
/// *at the start position* (pointers count as 2 bytes).
fn decode_name(packet: &[u8], pos: usize) -> Result<(String, usize), MdnsError> {
    let mut labels: Vec<String> = Vec::new();
    let mut cursor = pos;
    let mut consumed = 0usize;
    let mut hops = 0usize;

    loop {
        if cursor >= packet.len() {
            return Err(MdnsError::TruncatedRecord { section: "name" });
        }
        let len = packet[cursor] as usize;
        match len {
            0 => {
                if consumed == 0 {
                    consumed = cursor + 1 - pos;
                }
                return Ok((labels.join("."), consumed));
            }
            n if n & 0xC0 == 0xC0 => {
                if cursor + 1 >= packet.len() {
                    return Err(MdnsError::TruncatedRecord { section: "name" });
                }
                let pointer = ((n & 0x3F) << 8) | packet[cursor + 1] as usize;
                if consumed == 0 {
                    consumed = 2;
                }
                hops += 1;
                if hops > 32 {
                    return Err(MdnsError::BadPointer);
                }
                cursor = pointer;
            }
            n if n & 0xC0 == 0 => {
                let start = cursor + 1;
                let end = start + n;
                if end > packet.len() {
                    return Err(MdnsError::TruncatedRecord { section: "name" });
                }
                // DNS names are bytes; hostnames must be ASCII for our tokens.
                let label = std::str::from_utf8(&packet[start..end])
                    .map_err(|_| MdnsError::BadName)?;
                labels.push(label.to_string());
                cursor = end;
            }
            _ => return Err(MdnsError::BadName),
        }
    }
}

/// Build a PTR query for our service type (broadcast by the daemon in M0.7).
pub fn build_ptr_query() -> Result<Vec<u8>, MdnsError> {
    let mut msg = Vec::with_capacity(64);
    msg.extend_from_slice(&[0, 0]); // id = 0 (mDNS)
    msg.extend_from_slice(&[0, 0]); // flags = query
    msg.extend_from_slice(&1u16.to_be_bytes()); // qdcount = 1
    msg.extend_from_slice(&0u16.to_be_bytes()); // ancount
    msg.extend_from_slice(&0u16.to_be_bytes()); // nscount
    msg.extend_from_slice(&0u16.to_be_bytes()); // arcount
    encode_name(SERVICE_TYPE, &mut msg)?;
    msg.extend_from_slice(&12u16.to_be_bytes()); // PTR
    msg.extend_from_slice(&0x8001u16.to_be_bytes()); // IN + QU
    Ok(msg)
}

/// Announce with explicit TXT pairs (PTR + SRV + TXT, optionally A).
pub fn build_announce_with_txt(
    instance: &str,
    host: &str,
    port: u16,
    txt_pairs: &[(String, String)],
    addr: Option<[u8; 4]>,
) -> Result<Vec<u8>, MdnsError> {
    // Same wire shape as `build_announce`, but with a real TXT payload.
    let instance_fqdn = format!("{instance}.{SERVICE_TYPE}");
    let host_fqdn = format!("{host}.");

    let mut msg = Vec::with_capacity(256);
    let answer_count = 3 + usize::from(addr.is_some());
    msg.extend_from_slice(&[0, 0]);
    msg.extend_from_slice(&[0x84, 0x00]);
    msg.extend_from_slice(&[0, 0]);
    msg.extend_from_slice(&(answer_count as u16).to_be_bytes());
    msg.extend_from_slice(&[0, 0]);
    msg.extend_from_slice(&[0, 0]);

    push_record_header(&mut msg, SERVICE_TYPE, 12, 120)?;
    let rdata_len_pos = msg.len();
    msg.extend_from_slice(&[0, 0]);
    encode_name(&instance_fqdn, &mut msg)?;
    patch_rdata_len(&mut msg, rdata_len_pos);

    push_record_header(&mut msg, &instance_fqdn, 33, 120)?;
    let rdata_len_pos = msg.len();
    msg.extend_from_slice(&[0, 0]);
    msg.extend_from_slice(&[0, 0]);
    msg.extend_from_slice(&[0, 0]);
    msg.extend_from_slice(&port.to_be_bytes());
    encode_name(&host_fqdn, &mut msg)?;
    patch_rdata_len(&mut msg, rdata_len_pos);

    push_record_header(&mut msg, &instance_fqdn, 16, 120)?;
    let rdata_len_pos = msg.len();
    msg.extend_from_slice(&[0, 0]);
    let mut rdata: Vec<u8> = Vec::new();
    for (k, v) in txt_pairs {
        let entry = format!("{k}={v}");
        // TXT entries cap at 255 bytes; drop (and log upstream) if longer.
        if entry.len() <= 255 {
            rdata.push(entry.len() as u8);
            rdata.extend_from_slice(entry.as_bytes());
        }
    }
    msg.extend_from_slice(&rdata);
    patch_rdata_len(&mut msg, rdata_len_pos);

    if let Some(addr) = addr {
        push_record_header(&mut msg, &host_fqdn, 1, 120)?;
        msg.extend_from_slice(&4u16.to_be_bytes());
        msg.extend_from_slice(&addr);
    }
    Ok(msg)
}

fn push_record_header(
    msg: &mut Vec<u8>,
    name: &str,
    rtype: u16,
    ttl: u32,
) -> Result<(), MdnsError> {
    encode_name(name, msg)?;
    msg.extend_from_slice(&rtype.to_be_bytes());
    msg.extend_from_slice(&0x8001u16.to_be_bytes()); // IN + cache flush
    msg.extend_from_slice(&ttl.to_be_bytes());
    Ok(())
}

fn patch_rdata_len(msg: &mut [u8], placeholder_pos: usize) {
    let rd_len = (msg.len() - placeholder_pos - 2) as u16;
    msg[placeholder_pos..placeholder_pos + 2].copy_from_slice(&rd_len.to_be_bytes());
}

/// Parse question + record sections into records we understand.
pub fn parse_message(packet: &[u8]) -> Result<Vec<Record>, MdnsError> {
    if packet.len() < 12 {
        return Err(MdnsError::TruncatedHeader);
    }
    let qd = u16::from_be_bytes([packet[4], packet[5]]) as usize;
    let an = u16::from_be_bytes([packet[6], packet[7]]) as usize;
    let ns = u16::from_be_bytes([packet[8], packet[9]]) as usize;
    let ar = u16::from_be_bytes([packet[10], packet[11]]) as usize;

    let mut cursor = 12usize;
    for _ in 0..qd {
        let (name, used) = decode_name(packet, cursor)?;
        cursor += used;
        if cursor + 4 > packet.len() {
            return Err(MdnsError::TruncatedRecord { section: "question" });
        }
        cursor += 4; // qtype + qclass
        let _ = name;
    }

    let mut records = Vec::new();
    for section in [("answer", an), ("authority", ns), ("additional", ar)] {
        let (label, count) = section;
        for _ in 0..count {
            let (name, used) = decode_name(packet, cursor)?;
            cursor += used;
            if cursor + 10 > packet.len() {
                return Err(MdnsError::TruncatedRecord { section: label });
            }
            let rtype = u16::from_be_bytes([packet[cursor], packet[cursor + 1]]);
            cursor += 8; // type + class + ttl(4)
            let rdlen = u16::from_be_bytes([packet[cursor], packet[cursor + 1]]) as usize;
            cursor += 2;
            let rdata = &packet
                .get(cursor..cursor + rdlen)
                .ok_or(MdnsError::TruncatedRecord { section: label })?;
            cursor += rdlen;

            match rtype {
                1 if rdlen == 4 => records.push(Record::A {
                    name,
                    addr: [rdata[0], rdata[1], rdata[2], rdata[3]],
                }),
                12 => {
                    let (target, _) = decode_name(packet, cursor - rdlen)?;
                    records.push(Record::Ptr { name, target });
                }
                33 if rdlen >= 6 => {
                    let port = u16::from_be_bytes([rdata[4], rdata[5]]);
                    let (host, _) = decode_name(packet, cursor - rdlen + 6)?;
                    records.push(Record::Srv { name, host, port });
                }
                16 => {
                    let pairs = parse_txt_rdata(rdata);
                    records.push(Record::Txt { name, pairs });
                }
                other => {
                    // Unknown types are skipped, not fatal (mDNS is chatty).
                    let _ = other;
                }
            }
        }
    }
    Ok(records)
}

/// Parse TXT RDATA into (key, value) pairs; entries without '=' become
/// ("key", ""). Malformed entries are skipped rather than rejected.
fn parse_txt_rdata(rdata: &[u8]) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    let mut cursor = 0usize;
    while cursor < rdata.len() {
        let len = rdata[cursor] as usize;
        cursor += 1;
        let end = (cursor + len).min(rdata.len());
        let entry = &rdata[cursor..end];
        cursor = end;
        if let Ok(text) = std::str::from_utf8(entry) {
            if let Some((k, v)) = text.split_once('=') {
                pairs.push((k.to_string(), v.to_string()));
            } else if !text.is_empty() {
                pairs.push((text.to_string(), String::new()));
            }
        }
    }
    pairs
}

/// Everything the control plane needs to reach a discovered peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerInfo {
    /// Instance label (e.g. "Pixel-8" or "desktop-abc").
    pub instance: String,
    /// Hostname (SRV target, trailing dot removed).
    pub host: String,
    /// Control-plane port.
    pub port: u16,
    /// Capability bits from the TXT record.
    pub caps: u64,
    /// Session token ("x11"/"wayland"/"headless") when present.
    pub session: Option<String>,
    /// Protocol version from the TXT record.
    pub protocol: Option<u32>,
    /// File data-plane port from the TXT record (M2).
    pub data_port: Option<u16>,
}

impl PeerInfo {
    /// Assemble peer info from parsed records of one instance.
    ///
    /// Returns `None` until the minimum (SRV) is known — TXT/A are optional.
    pub fn from_records(instance: &str, records: &[Record]) -> Option<Self> {
        let mut peer: Option<Self> = None;
        for record in records {
            match record {
                Record::Srv { name, host, port } if name == instance => {
                    peer = Some(Self {
                        instance: instance.to_string(),
                        host: host.clone(),
                        port: *port,
                        caps: 0,
                        session: None,
                        protocol: None,
                        data_port: None,
                    });
                }
                Record::Txt { name, pairs } if name == instance => {
                    let p = peer.get_or_insert(Self {
                        instance: instance.to_string(),
                        host: String::new(),
                        port: DEFAULT_CONTROL_PORT,
                        caps: 0,
                        session: None,
                        protocol: None,
                        data_port: None,
                    });
                    for (k, v) in pairs {
                        match k.as_str() {
                            txt::CAPS => p.caps = v.parse().unwrap_or(0),
                            txt::SESSION => p.session = Some(v.clone()),
                            txt::PROTOCOL => p.protocol = v.parse().ok(),
                            txt::DATA_PORT => p.data_port = v.parse().ok(),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        peer
    }
}

// ---------------------------------------------------------------------------
// Pairing link (QR / manual fallback)
// ---------------------------------------------------------------------------

/// `zypherknot://pair?h=<host>&p=<port>&fp=<fingerprint>&c=<code>`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingLink {
    /// Host to connect to (IP or hostname from the QR).
    pub host: String,
    /// Control-plane port.
    pub port: u16,
    /// Hex SHA-256 fingerprint of the host identity cert.
    pub fingerprint: String,
    /// 6-digit pairing code from the QR (out-of-band check).
    pub code: String,
}

/// Link parse failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    /// Scheme is not `zypherknot`.
    BadScheme,
    /// Path/action is not `pair`.
    BadAction,
    /// A required field is missing.
    MissingField(&'static str),
    /// Percent decoding failed.
    BadEscape,
    /// Non-numeric or out-of-range port.
    BadPort,
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadScheme => write!(f, "not a zypherknot:// link"),
            Self::BadAction => write!(f, "unknown link action (expected 'pair')"),
            Self::MissingField(field) => write!(f, "missing field '{field}'"),
            Self::BadEscape => write!(f, "invalid percent-escape in link"),
            Self::BadPort => write!(f, "port is not a number in 1..65535"),
        }
    }
}

impl std::error::Error for LinkError {}

impl PairingLink {
    /// Render the URI (used when showing a QR code).
    pub fn to_uri(&self) -> String {
        format!(
            "zypherknot://pair?h={}&p={}&fp={}&c={}",
            percent_encode(&self.host),
            self.port,
            percent_encode(&self.fingerprint),
            percent_encode(&self.code)
        )
    }

    /// Parse a `zypherknot://pair?...` URI.
    pub fn parse(uri: &str) -> Result<Self, LinkError> {
        let rest = uri
            .strip_prefix("zypherknot://")
            .ok_or(LinkError::BadScheme)?;
        let (action, query) = rest.split_once('?').ok_or(LinkError::BadAction)?;
        if action != "pair" {
            return Err(LinkError::BadAction);
        }

        let mut fields: HashMap<&str, &str> = HashMap::new();
        for part in query.split('&') {
            let (k, v) = part.split_once('=').unwrap_or((part, ""));
            fields.insert(k, v);
        }
        let get = |field: &'static str| -> Result<String, LinkError> {
            let raw = fields.get(field).copied().ok_or(LinkError::MissingField(field))?;
            if raw.is_empty() {
                return Err(LinkError::MissingField(field));
            }
            percent_decode(raw).ok_or(LinkError::BadEscape)
        };

        let port_str = get("p")?;
        let port: u16 = port_str
            .parse()
            .map_err(|_| LinkError::BadPort)
            .and_then(|p: u16| if p == 0 { Err(LinkError::BadPort) } else { Ok(p) })?;

        Ok(Self {
            host: get("h")?,
            port,
            fingerprint: get("fp")?.to_ascii_lowercase(),
            code: get("c")?,
        })
    }
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hi = bytes.get(i + 1).and_then(|b| char::from(*b).to_digit(16))?;
                let lo = bytes.get(i + 2).and_then(|b| char::from(*b).to_digit(16))?;
                out.push((hi * 16 + lo) as u8);
                i += 3;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_detection_precedence() {
        assert_eq!(
            detect_session_from(Some("wayland-0".into()), Some(":0".into())),
            SessionKind::Wayland
        );
        assert_eq!(detect_session_from(None, Some(":0".into())), SessionKind::X11);
        assert_eq!(detect_session_from(None, None), SessionKind::Headless);
        assert_eq!(detect_session_from(Some(String::new()), Some(":0".into())), SessionKind::X11);
        assert_eq!(detect_session_from(None, Some(String::new())), SessionKind::Headless);
    }

    #[test]
    fn query_roundtrips() {
        let query = build_ptr_query().expect("query builds");
        // Parses cleanly and carries no answers (it is a question).
        let records = parse_message(&query).expect("query parses");
        assert!(records.is_empty(), "query has no answer records");
        // Wire form is label-prefixed: \x0b"_zypherknot"\x04"_tcp"\x05"local"\x00
        assert_eq!(query[12], 11);
        assert_eq!(&query[13..24], b"_zypherknot");
        assert_eq!(&query[24..29], &[4, 95, 116, 99, 112]); // \x04 "_tcp"
        assert_eq!(&query[29..35], &[5, 108, 111, 99, 97, 108]); // \x05 "local"
        assert_eq!(query[35], 0); // root terminator
        assert_eq!(&query[36..38], &12u16.to_be_bytes()); // PTR qtype
    }

    #[test]
    fn announce_roundtrips_with_txt_and_a() {
        let txt_pairs = vec![
            (txt::CAPS.to_string(), "123456".to_string()),
            (txt::SESSION.to_string(), "wayland".to_string()),
            (txt::PROTOCOL.to_string(), "1".to_string()),
        ];
        let packet = build_announce_with_txt(
            "desktop-a1",
            "desktop.local",
            47891,
            &txt_pairs,
            Some([192, 168, 1, 42]),
        )
        .expect("announce builds");

        let records = parse_message(&packet).expect("announce parses");
        let peer = PeerInfo::from_records("desktop-a1._zypherknot._tcp.local", &records)
            .expect("peer info assembled");

        assert_eq!(peer.instance, "desktop-a1._zypherknot._tcp.local");
        assert_eq!(peer.host, "desktop.local");
        assert_eq!(peer.port, 47891);
        assert_eq!(peer.caps, 123456);
        assert_eq!(peer.session.as_deref(), Some("wayland"));
        assert_eq!(peer.protocol, Some(1));
        assert!(records.contains(&Record::A {
            name: "desktop.local".to_string(),
            addr: [192, 168, 1, 42],
        }));
    }

    #[test]
    fn srv_without_txt_still_yields_peer_with_defaults() {
        let packet =
            build_announce_with_txt("solo", "solo.local", 5000, &[], None).expect("builds");
        let records = parse_message(&packet).unwrap();
        let peer = PeerInfo::from_records("solo._zypherknot._tcp.local", &records).unwrap();
        assert_eq!(peer.port, 5000);
        assert_eq!(peer.caps, 0);
        assert!(peer.session.is_none());
    }

    #[test]
    fn txt_data_port_roundtrips() {
        let pairs = vec![
            (txt::CAPS.to_string(), "7".to_string()),
            (txt::DATA_PORT.to_string(), "47892".to_string()),
        ];
        let packet = build_announce_with_txt("host-a", "host-a.local", 47891, &pairs, None)
            .expect("builds");
        let records = parse_message(&packet).expect("parses");
        let peer = PeerInfo::from_records("host-a._zypherknot._tcp.local", &records).unwrap();
        assert_eq!(peer.data_port, Some(47892));
        assert_eq!(peer.caps, 7);
    }

    #[test]
    fn truncated_header_errors() {
        assert_eq!(parse_message(&[0u8; 8]), Err(MdnsError::TruncatedHeader));
    }

    #[test]
    fn truncated_body_errors() {
        // Header claims 1 answer but nothing follows.
        let mut packet = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0];
        packet.extend_from_slice(&[0]); // dangling zero byte
        assert!(matches!(
            parse_message(&packet),
            Err(MdnsError::TruncatedRecord { .. })
        ));
    }

    #[test]
    fn compression_pointer_is_followed() {
        // Hand-build: name at offset 12, then a pointer back to it.
        // 12-byte header + \x03www\x07example\x00 + PTR type/class/ttl/rdlen/ptr
        let mut packet = Vec::new();
        packet.extend_from_slice(&[0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
        packet.extend_from_slice(&[3]); // label len
        packet.extend_from_slice(b"www");
        packet.extend_from_slice(&[7]);
        packet.extend_from_slice(b"example");
        packet.push(0);
        let name_offset = 12u16; // where the name begins
        packet.extend_from_slice(&12u16.to_be_bytes()); // PTR
        packet.extend_from_slice(&0x8001u16.to_be_bytes());
        packet.extend_from_slice(&120u32.to_be_bytes());
        packet.extend_from_slice(&2u16.to_be_bytes()); // rdlength = pointer
        packet.extend_from_slice(&[0xC0, name_offset as u8]); // pointer

        let records = parse_message(&packet).expect("parses with pointer");
        match &records[0] {
            Record::Ptr { name, .. } => assert_eq!(name, "www.example"),
            other => panic!("expected PTR, got {other:?}"),
        }
    }

    #[test]
    fn pairing_link_roundtrip_and_parsing() {
        let link = PairingLink {
            host: "192.168.1.42".into(),
            port: 47891,
            fingerprint: "ABCDEF0123".into(),
            code: "123456".into(),
        };
        let uri = link.to_uri();
        assert!(uri.starts_with("zypherknot://pair?"));
        let parsed = PairingLink::parse(&uri).expect("parses");
        // Parse normalizes fingerprints to lowercase, so compare the rest
        // field-by-field and assert the normalization separately.
        assert_eq!(parsed.host, link.host);
        assert_eq!(parsed.port, link.port);
        assert_eq!(parsed.code, link.code);
        assert_eq!(parsed.fingerprint, "abcdef0123");
    }

    #[test]
    fn pairing_link_percent_encoding() {
        // Host with characters that must be escaped (e.g. IPv6 zone).
        let link = PairingLink {
            host: "fe80::1%eth0".into(),
            port: 47891,
            fingerprint: "aa".into(),
            code: "000000".into(),
        };
        let uri = link.to_uri();
        assert!(uri.contains("%3A"), "colons must be escaped: {uri}");
        assert_eq!(PairingLink::parse(&uri).unwrap().host, "fe80::1%eth0");
    }

    #[test]
    fn pairing_link_errors() {
        assert_eq!(PairingLink::parse("http://x"), Err(LinkError::BadScheme));
        assert_eq!(PairingLink::parse("zypherknot://pair"), Err(LinkError::BadAction));
        assert_eq!(PairingLink::parse("zypherknot://other?h=1"), Err(LinkError::BadAction));
        assert_eq!(
            PairingLink::parse("zypherknot://pair?h=1&p=0&fp=a&c=1"),
            Err(LinkError::BadPort)
        );
        assert!(matches!(
            PairingLink::parse("zypherknot://pair?p=1&fp=a&c=1"),
            Err(LinkError::MissingField(_))
        ));
        assert!(matches!(
            PairingLink::parse("zypherknot://pair?h=%zz&p=1&fp=a&c=1"),
            Err(LinkError::BadEscape)
        ));
    }

    #[test]
    fn an_overlong_label_is_an_error_not_a_wrapped_length() {
        // `label.len() as u8` used to wrap silently: a 300-byte label became a
        // 44-byte one, so the packet advertised a name no resolver can read.
        let long = "x".repeat(300);
        let err = build_announce_with_txt(&long, "host.local", 47891, &[], None)
            .expect_err("an over-long label must not be encoded");
        assert_eq!(err, MdnsError::BadName);
        assert!(build_ptr_query().is_ok());
    }

    #[test]
    fn txt_entries_over_255_are_dropped_not_split() {
        let long = "x".repeat(300);
        let packet = build_announce_with_txt(
            "big",
            "big.local",
            1,
            &[(txt::NAME.to_string(), long)],
            None,
        )
        .expect("builds");
        let records = parse_message(&packet).unwrap();
        let peer = PeerInfo::from_records("big._zypherknot._tcp.local", &records);
        // SRV exists, the oversized TXT entry is skipped, no crash, no huge alloc.
        assert!(peer.is_some());
        assert!(packet.len() < 400, "oversized TXT must not bloat the packet");
    }
}
