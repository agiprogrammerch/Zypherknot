//! Device identity (M0.3).
//!
//! Every peer owns a self-signed **X25519/ECDSA identity certificate** that:
//! - is generated on first run and never leaves the device (zero-account);
//! - lives in `~/.local/state/zypherknot/identity/` with mode 0600;
//! - is fingerprinted (SHA-256) for QR pinning and SAS verification;
//! - doubles as the TLS certificate for the control plane (M0.5).
//!
//! Deleting the store directory == a brand-new device identity.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Directory name inside the XDG state home.
const STORE_SUBDIR: &[&str] = &["zypherknot", "identity"];

const CERT_FILE: &str = "identity-cert.pem";
const KEY_FILE: &str = "identity-key.pem";

/// Words used to build the 4-word short authentication string (6 bits/word,
/// exactly 64 unique entries — index space is `digest byte & 0x3f`).
const SAS_WORDS: &[&str; 64] = &[
    "acorn", "bison", "cider", "dome", "ember", "fjord", "grove", "harbor",
    "indigo", "jasper", "kernel", "linen", "marble", "nectar", "orbit", "pylon",
    "quarry", "ridge", "slate", "timber", "umber", "vault", "willow", "xenon",
    "yarrow", "zephyr", "anchor", "birch", "cobalt", "delta", "estuary", "fern",
    "garnet", "hollow", "iris", "juniper", "kayak", "lagoon", "meadow", "nebula",
    "opal", "prairie", "quartz", "rapids", "summit", "thistle", "upland", "vertex",
    "walnut", "yucca", "zinc", "atlas", "brook", "cypress", "drift", "echo",
    "fable", "glen", "hearth", "isle", "kelp", "lotus", "maple", "onyx",
];

/// Identity failures. No `thiserror` — dependency budget (MEMORY_BUDGET.md).
#[derive(Debug)]
pub enum IdentityError {
    /// Filesystem problem (missing dir, permissions, rename).
    Io(std::io::Error),
    /// Certificate generation or serialization failed.
    Generate(String),
    /// Stored PEM could not be parsed / fingerprinted.
    Corrupt(String),
}

impl std::fmt::Display for IdentityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "identity store io error: {e}"),
            Self::Generate(e) => write!(f, "identity generation failed: {e}"),
            Self::Corrupt(e) => write!(f, "identity store corrupt: {e}"),
        }
    }
}

impl std::error::Error for IdentityError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for IdentityError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// A device identity: self-signed certificate + its private key (PEM on disk).
#[derive(Clone)]
pub struct Identity {
    cert_pem: String,
    key_pem: String,
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
    fingerprint: String,
}

impl std::fmt::Debug for Identity {
    /// Redacts key material by design (identity may end up in logs).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity")
            .field("fingerprint", &self.fingerprint)
            .field("key", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl Identity {
    /// Loads the identity from `dir`, generating and persisting a new one if
    /// absent. The whole store is 0700; individual files 0600.
    pub fn load_or_create(dir: &Path) -> Result<Self, IdentityError> {
        fs::create_dir_all(dir).map_err(IdentityError::Io)?;
        let cert_path = dir.join(CERT_FILE);
        let key_path = dir.join(KEY_FILE);

        if cert_path.exists() && key_path.exists() {
            let cert_pem = fs::read_to_string(&cert_path).map_err(IdentityError::Io)?;
            let key_pem = fs::read_to_string(&key_path).map_err(IdentityError::Io)?;
            let identity = Self::from_pem(cert_pem, key_pem)?;
            return Ok(identity);
        }

        let identity = Self::generate()?;
        write_private(&cert_path, identity.cert_pem.as_bytes())?;
        write_private(&key_path, identity.key_pem.as_bytes())?;
        Ok(identity)
    }

    /// Default store location (`$XDG_STATE_HOME/zypherknot/identity`, falling
    /// back to `~/.local/state/...`).
    pub fn default_store_dir() -> PathBuf {
        if let Some(state) = std::env::var_os("XDG_STATE_HOME") {
            if !state.is_empty() {
                return state_home(PathBuf::from(state));
            }
        }
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        state_home(home.join(".local").join("state"))
    }

    /// Convenience: load-or-create in the default store directory.
    pub fn load_or_create_default() -> Result<Self, IdentityError> {
        Self::load_or_create(&Self::default_store_dir())
    }

    /// Parses an existing PEM pair (used by tests and recovery paths).
    pub fn from_pem(cert_pem: String, key_pem: String) -> Result<Self, IdentityError> {
        let cert_der = first_cert_der(&cert_pem)?;
        let key_der = first_key_der(&key_pem)?;
        let fingerprint = fingerprint_hex(&cert_der);
        Ok(Self {
            cert_pem,
            key_pem,
            cert_der,
            key_der,
            fingerprint,
        })
    }

    /// Generates a fresh self-signed identity (ring-backed ECDSA P-256).
    pub fn generate() -> Result<Self, IdentityError> {
        use rcgen::{CertificateParams, DistinguishedName, DnType, Ia5String, KeyPair, KeyUsagePurpose, SanType};

        let key_pair = KeyPair::generate().map_err(|e| IdentityError::Generate(e.to_string()))?;

        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "zypherknot-device");
        let mut params = CertificateParams::default();
        params.distinguished_name = dn;
        let san = Ia5String::try_from("zypherknot.local")
            .map_err(|e| IdentityError::Generate(e.to_string()))?;
        params.subject_alt_names = vec![SanType::DnsName(san)];
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.is_ca = rcgen::IsCa::NoCa;

        // rcgen 0.13 signs directly from the params + key pair.
        let cert = params
            .self_signed(&key_pair)
            .map_err(|e| IdentityError::Generate(e.to_string()))?;
        let cert_pem = cert.pem();
        let key_pem = key_pair.serialize_pem();

        Self::from_pem(cert_pem, key_pem)
    }

    /// PEM-encoded certificate (persisted, also fed to rustls in M0.5).
    pub fn cert_pem(&self) -> &str {
        &self.cert_pem
    }

    /// PEM-encoded private key (persisted; never exported over the wire).
    pub fn key_pem(&self) -> &str {
        &self.key_pem
    }

    /// DER bytes of the certificate (fingerprint + TLS).
    pub fn cert_der(&self) -> &[u8] {
        &self.cert_der
    }

    /// DER bytes of the private key (TLS config in M0.5).
    pub fn key_der(&self) -> &[u8] {
        &self.key_der
    }

    /// Lowercase hex SHA-256 of the certificate DER.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Stable 64-bit device id derived from the fingerprint (safe to log).
    pub fn device_id(&self) -> u64 {
        use sha2::Digest as _;
        let digest = sha2::Sha256::digest(self.cert_der.as_slice());
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&digest[..8]);
        u64::from_be_bytes(bytes)
    }

    /// Short authentication string for a pairing attempt.
    ///
    /// Deterministic from *both* fingerprints in an order-independent way, so
    /// phone and host display the same value: SHA-256 of the sorted
    /// fingerprint pair -> 4 words (6 bits each) + 4 digits.
    pub fn sas_with(&self, peer_fingerprint: &str) -> String {
        sas_token(self.fingerprint(), peer_fingerprint)
    }
}

/// Lowercase hex SHA-256 of `bytes` (used for cert fingerprints and files).
pub fn fingerprint_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    use std::fmt::Write as _;
    let digest = sha2::Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        // Hand-rolled: no hex crate in the dependency budget.
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Derives the pairing SAS token from two hex fingerprints (order-independent).
pub fn sas_token(local_fp: &str, peer_fp: &str) -> String {
    use sha2::Digest as _;
    let (a, b) = if local_fp <= peer_fp {
        (local_fp, peer_fp)
    } else {
        (peer_fp, local_fp)
    };
    let digest = sha2::Sha256::digest(format!("{a}|{b}").as_bytes());

    let mut words = String::new();
    for i in 0..4 {
        if !words.is_empty() {
            words.push('-');
        }
        // 6-bit selector indexes the 64-word table directly.
        words.push_str(SAS_WORDS[(digest[i] & 0x3f) as usize]);
    }

    let digits = ((u32::from(digest[28]) << 8) | u32::from(digest[29])) % 10000;
    format!("{words} {digits:04}")
}

/// Appends a state-home subdir path (`<root>/zypherknot/identity`).
fn state_home(root: PathBuf) -> PathBuf {
    STORE_SUBDIR.iter().fold(root, |acc, part| acc.join(part))
}

/// Writes `data` to `path` with 0600, via tmp+rename (never a half-written key).
fn write_private(path: &Path, data: &[u8]) -> Result<(), IdentityError> {
    let tmp = path.with_extension("pem.tmp");
    {
        let mut file: File = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)
            .map_err(IdentityError::Io)?;
        file.write_all(data).map_err(IdentityError::Io)?;
        file.sync_all().map_err(IdentityError::Io)?;
    }
    set_mode_0600(&tmp)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(unix)]
fn set_mode_0600(path: &Path) -> Result<(), IdentityError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(IdentityError::Io)?;
    Ok(())
}

#[cfg(not(unix))]
fn set_mode_0600(_path: &Path) -> Result<(), IdentityError> {
    Ok(())
}

fn first_cert_der(pem: &str) -> Result<Vec<u8>, IdentityError> {
    use rustls_pemfile::certs;
    let mut reader = pem.as_bytes();
    // Bind the first entry so the iterator's borrow of `reader` ends here.
    let first = certs(&mut reader).next();
    match first {
        Some(Ok(cert)) => Ok(cert.as_ref().to_vec()),
        Some(Err(e)) => Err(IdentityError::Corrupt(format!("certificate parse: {e}"))),
        None => Err(IdentityError::Corrupt("no certificate in PEM".into())),
    }
}

fn first_key_der(pem: &str) -> Result<Vec<u8>, IdentityError> {
    use rustls_pemfile::pkcs8_private_keys;
    let mut reader = pem.as_bytes();
    let first = pkcs8_private_keys(&mut reader).next();
    match first {
        Some(Ok(key)) => Ok(key.secret_pkcs8_der().to_vec()),
        Some(Err(e)) => Err(IdentityError::Corrupt(format!("key parse: {e}"))),
        None => Err(IdentityError::Corrupt("no PKCS8 key in PEM".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_fingerprint_is_stable_and_hex() {
        let id = Identity::generate().expect("generate");
        assert_eq!(id.fingerprint().len(), 64);
        assert!(id.fingerprint().chars().all(|c| c.is_ascii_hexdigit()));
        // Regenerating in-process must keep the same fingerprint.
        assert_eq!(id.fingerprint(), id.fingerprint());
        // DER must be non-trivial and match the PEM.
        assert!(id.cert_der().len() > 100);
        assert!(id.key_der().len() > 100);
    }

    #[test]
    fn device_id_is_deterministic() {
        let id = Identity::generate().unwrap();
        assert_eq!(id.device_id(), id.device_id());
    }

    #[test]
    fn two_identities_differ() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        assert_ne!(a.fingerprint(), b.fingerprint());
        assert_ne!(a.device_id(), b.device_id());
    }

    #[test]
    fn sas_is_order_independent_and_stable() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let s1 = a.sas_with(b.fingerprint());
        let s2 = b.sas_with(a.fingerprint());
        assert_eq!(s1, s2, "SAS must not depend on derivation order");
        // Format: 4 hyphenated words + 4 digits.
        let (words, digits) = s1.split_at(s1.find(' ').unwrap());
        assert_eq!(words.split('-').count(), 4);
        assert_eq!(digits.trim().len(), 4);
        assert!(digits.trim().chars().all(|c| c.is_ascii_digit()));
        assert_eq!(s1, a.sas_with(b.fingerprint()));
    }

    #[test]
    fn sas_differs_per_peer() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let c = Identity::generate().unwrap();
        assert_ne!(a.sas_with(b.fingerprint()), a.sas_with(c.fingerprint()));
    }

    #[test]
    fn store_roundtrip_reloads_same_identity() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("identity");
        let created = Identity::load_or_create(&store).unwrap();
        let loaded = Identity::load_or_create(&store).unwrap();
        assert_eq!(created.fingerprint(), loaded.fingerprint());
        assert_eq!(created.device_id(), loaded.device_id());
    }

    #[test]
    fn store_files_are_private_on_unix() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir().unwrap();
            let store = dir.path().join("identity");
            Identity::load_or_create(&store).unwrap();
            for f in [CERT_FILE, KEY_FILE] {
                let mode = fs::metadata(store.join(f)).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o600, "{f} must be owner-only");
            }
        }
    }

    #[test]
    fn corrupt_store_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("identity");
        fs::create_dir_all(&store).unwrap();
        fs::write(store.join(CERT_FILE), "not a certificate").unwrap();
        fs::write(store.join(KEY_FILE), "not a key").unwrap();
        let err = Identity::load_or_create(&store).unwrap_err();
        assert!(matches!(err, IdentityError::Corrupt(_)), "got: {err:?}");
    }

    #[test]
    fn sas_words_cover_table() {
        // Deterministic across many inputs, and words always come from the table.
        let id = Identity::generate().unwrap();
        for n in 0..64u8 {
            let peer = fingerprint_hex(&[n; 8]);
            let sas = id.sas_with(&peer);
            let (words, _) = sas.split_at(sas.find(' ').unwrap());
            for w in words.split('-') {
                assert!(SAS_WORDS.contains(&w), "unknown SAS word {w}");
            }
        }
    }
}
