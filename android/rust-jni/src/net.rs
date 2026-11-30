//! Network places for the bridge (SFTP through `fs-net`).
//!
//! This module is additive: the local and root backends are untouched.  A
//! "place" is a number the app chooses (stable for the life of the app) plus an
//! SFTP root spec (`sftp://user@host:port`), the private-key file the app can
//! read (Termux's own identity), and the known_hosts file to check against.
//!
//! Two things are deliberately *not* here:
//! - key material never enters this crate's error text or any buffer; the
//!   identity is a path, and fs-net's `Secret::KeyFile` is what reads it;
//! - no host-key decision is made on the app's behalf: `accept` only takes an
//!   *unknown* key, `replace` only a *changed* one (fs-net enforces both).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock, Weak};

use fs_backend::{Backend, Registry};
use fs_net::{Credentials, CredentialProvider, NetConfig, Secret, SftpBackend};
use fs_types::{FsError, FsErrorKind, RootSpec};

/// Timeouts chosen for a Tailscale link: a handshake that takes longer than this
/// is refused instead of parking a pane.  Operations get the fs-net default.
pub const NET_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
pub const NET_OP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// What the app told us about one place.
#[derive(Clone)]
struct Place {
    root: RootSpec,
    identity: Option<PathBuf>,
    passphrase: Option<String>,
    known_hosts: Option<PathBuf>,
}

impl std::fmt::Debug for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Place")
            .field("root", &self.root)
            .field("identity", &self.identity)
            .field("passphrase", &self.passphrase.is_some())
            .field("known_hosts", &self.known_hosts)
            .finish()
    }
}

/// The place table.  Shared with the SFTP factory and the credential provider,
/// so a place added after the context exists is visible to both immediately.
#[derive(Default)]
pub struct NetPlaces {
    by_id: RwLock<HashMap<u32, Place>>,
    /// Live backend per root, so `pending_host_offer` / accept / replace can
    /// reach the instance that just failed a handshake.  Weak: the registry
    /// owns it; a place removed or evicted simply forgets it.
    backends: Mutex<HashMap<RootSpec, Weak<SftpBackend>>>,
}

impl NetPlaces {
    pub fn new() -> Self {
        Self::default()
    }

    fn set(&self, id: u32, place: Place) {
        self.by_id
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, place);
    }

    /// Deregister a place (the app removed it).  Its Weak is dropped too.
    pub fn forget(&self, id: u32) -> bool {
        let removed = self
            .by_id
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        if let Some(p) = &removed {
            self.backends
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&p.root);
        }
        removed.is_some()
    }

    fn spec(&self, id: u32) -> Result<RootSpec, FsError> {
        self.by_id
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .map(|p| p.root.clone())
            .ok_or_else(|| {
                FsError::with_message(
                    FsErrorKind::NotFound,
                    format!("unknown network place {id}"),
                )
            })
    }

    fn for_root(&self, root: &RootSpec) -> Option<Place> {
        self.by_id
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .find(|p| &p.root == root)
            .cloned()
    }

    fn note_backend(&self, root: &RootSpec, backend: &Arc<SftpBackend>) {
        self.backends
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(root.clone(), Arc::downgrade(backend));
    }

    fn backend(&self, root: &RootSpec) -> Option<Arc<SftpBackend>> {
        self.backends
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(root)
            .and_then(|w| w.upgrade())
    }

    /// The backend for a place, creating it (without connecting) if the registry
    /// has not made one yet.
    fn backend_for(&self, registry: &Registry, root: &RootSpec) -> Option<Arc<SftpBackend>> {
        if let Some(b) = self.backend(root) {
            return Some(b);
        }
        // `get` runs the factory, which records the Weak in `note_backend`.
        registry.get(root)?;
        self.backend(root)
    }
}

impl CredentialProvider for NetPlaces {
    fn credentials(&self, root: &RootSpec) -> Result<Credentials, FsError> {
        let place = self.for_root(root).ok_or_else(|| {
            FsError::with_message(
                FsErrorKind::AuthFailed,
                "no network place is configured for this location",
            )
        })?;
        let user = match &place.root {
            RootSpec::Sftp { user, .. } => user.clone(),
            _ => String::new(),
        };
        let Some(path) = place.identity.clone() else {
            return Err(FsError::with_message(
                FsErrorKind::AuthFailed,
                "no SSH identity is configured for this place",
            ));
        };
        Ok(Credentials {
            username: user,
            secret: Secret::KeyFile {
                path,
                passphrase: place.passphrase.clone(),
            },
        })
    }

    fn known_hosts_path(&self) -> Option<PathBuf> {
        // One known_hosts file for the context (Termux's own); places share it.
        self.by_id
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .find_map(|p| p.known_hosts.clone())
    }
}

/// Parse `sftp://user@host:port` (also accepts `user@host:port`).  IPv6
/// literals are not needed for this app and are refused instead of guessed.
pub fn parse_sftp_spec(spec: &str) -> Result<RootSpec, FsError> {
    let rest = match spec.strip_prefix("sftp://") {
        Some(r) => r,
        None if spec.contains("://") => {
            return Err(FsError::with_message(
                FsErrorKind::NotSupported,
                "only sftp:// places are supported in this step",
            ))
        }
        None => spec,
    }
    .trim();
    let (user, hostport) = rest.split_once('@').ok_or_else(|| {
        FsError::with_message(FsErrorKind::InvalidName, "an SFTP place needs user@host:port")
    })?;
    if user.is_empty() {
        return Err(FsError::with_message(
            FsErrorKind::InvalidName,
            "an SFTP place needs a user name",
        ));
    }
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => {
            let port: u16 = p.parse().map_err(|_| {
                FsError::with_message(FsErrorKind::InvalidName, "the SFTP port is not a number")
            })?;
            (h, port)
        }
        None => (hostport, 22),
    };
    if host.is_empty() || host.contains('/') {
        return Err(FsError::with_message(
            FsErrorKind::InvalidName,
            "an SFTP place needs a host name",
        ));
    }
    Ok(RootSpec::Sftp { host: host.to_string(), port, user: user.to_string() })
}

impl NetPlaces {
    /// Register or replace a place.  `passphrase` is optional; an empty byte
    /// slice means "none".  None of these values are ever logged.
    pub fn configure(
        &self,
        id: u32,
        spec: &str,
        identity: Option<&str>,
        passphrase: Option<&str>,
        known_hosts: Option<&str>,
    ) -> Result<(), FsError> {
        let root = parse_sftp_spec(spec)?;
        self.set(
            id,
            Place {
                root,
                identity: identity.map(PathBuf::from),
                passphrase: passphrase.map(str::to_string),
                known_hosts: known_hosts.map(PathBuf::from),
            },
        );
        Ok(())
    }
}

/// The net config the bridge uses.  Kept small and explicit; the probe timeout
/// is only used by `probe`.
pub fn net_config() -> NetConfig {
    NetConfig {
        connect_timeout: NET_CONNECT_TIMEOUT,
        op_timeout: NET_OP_TIMEOUT,
        ..NetConfig::default()
    }
}

/// Register the SFTP factory.  Same shape as `fs_net::register_sftp`, plus the
/// Weak that host-key calls need.
pub fn register(registry: &Registry, places: Arc<NetPlaces>) {
    let config = net_config();
    registry.register_factory("sftp", move |spec| {
        let backend = Arc::new(
            SftpBackend::new(spec.clone(), Arc::clone(&places) as Arc<dyn CredentialProvider>, config.clone())
                .ok()?,
        );
        places.note_backend(spec, &backend);
        Some(backend as Arc<dyn Backend>)
    });
}

/// Binary offer record for the app:
/// `[present u8][changed u8][revoked u8][fp_len u16 LE][alg_len u16 LE][fp][alg]`.
pub fn offer_bytes(offer: Option<fs_net::HostKeyOffer>) -> Vec<u8> {
    match offer {
        None => vec![0, 0, 0, 0, 0],
        Some(o) => {
            let fp = o.fingerprint.as_bytes();
            let alg = o.algorithm.as_bytes();
            let mut out = Vec::with_capacity(7 + fp.len() + alg.len());
            out.push(1);
            out.push(u8::from(o.changed));
            out.push(u8::from(o.revoked));
            out.extend_from_slice(&(fp.len().min(u16::MAX as usize) as u16).to_le_bytes());
            out.extend_from_slice(&(alg.len().min(u16::MAX as usize) as u16).to_le_bytes());
            out.extend_from_slice(fp);
            out.extend_from_slice(alg);
            out
        }
    }
}

impl NetPlaces {
    pub fn probe(&self, id: u32, timeout: std::time::Duration) -> Result<bool, FsError> {
        let root = self.spec(id)?;
        Ok(fs_net::probe_root(&root, timeout))
    }

    pub fn offer(&self, id: u32) -> Result<Vec<u8>, FsError> {
        let root = self.spec(id)?;
        let offer = self.backend(&root).and_then(|b| b.pending_host_offer());
        Ok(offer_bytes(offer))
    }

    pub fn accept_key(&self, registry: &Registry, id: u32, fingerprint: &str) -> Result<(), FsError> {
        let root = self.spec(id)?;
        let backend = self.backend_for(registry, &root).ok_or_else(|| {
            FsError::with_message(FsErrorKind::NotFound, "the place has no SFTP backend")
        })?;
        backend.accept_host_key(fingerprint)
    }

    pub fn replace_key(&self, registry: &Registry, id: u32, fingerprint: &str) -> Result<(), FsError> {
        let root = self.spec(id)?;
        let backend = self.backend_for(registry, &root).ok_or_else(|| {
            FsError::with_message(FsErrorKind::NotFound, "the place has no SFTP backend")
        })?;
        backend.replace_host_key(fingerprint)
    }

    pub fn disconnect(&self, id: u32) -> Result<(), FsError> {
        let root = self.spec(id)?;
        if let Some(b) = self.backend(&root) {
            b.disconnect();
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Location tag 3

/// `tag 3` payload: `spec_len u16 LE | spec UTF-8 | path bytes`.
/// The spec is the place's URI, so a location is self-describing and the core
/// never needs a place table to decode it.
pub fn encode_net_location(spec: &str, path: &[u8]) -> Vec<u8> {
    let s = spec.as_bytes();
    let mut out = Vec::with_capacity(2 + s.len() + path.len());
    out.push(3);
    out.extend_from_slice(&(s.len().min(u16::MAX as usize) as u16).to_le_bytes());
    out.extend_from_slice(s);
    out.extend_from_slice(path);
    out
}

pub fn decode_net_location(bytes: &[u8]) -> Result<fs_types::Location, FsError> {
    if bytes.len() < 2 {
        return Err(FsError::with_message(
            FsErrorKind::InvalidName,
            "truncated network location",
        ));
    }
    let len = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
    if bytes.len() < 2 + len {
        return Err(FsError::with_message(
            FsErrorKind::InvalidName,
            "truncated network location",
        ));
    }
    let spec = std::str::from_utf8(&bytes[2..2 + len]).map_err(|_| {
        FsError::with_message(FsErrorKind::InvalidName, "the place spec is not UTF-8")
    })?;
    let root = parse_sftp_spec(spec)?;
    Ok(fs_types::Location::new(
        root,
        fs_types::BPath::parse(&bytes[2 + len..])?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sftp_spec_parse() {
        let r = parse_sftp_spec("sftp://comrade@comrade.taile6163a.ts.net:22").unwrap();
        assert_eq!(
            r,
            RootSpec::Sftp {
                host: "comrade.taile6163a.ts.net".into(),
                port: 22,
                user: "comrade".into()
            }
        );
        assert!(matches!(
            parse_sftp_spec("comrade@100.108.8.60"),
            Ok(RootSpec::Sftp { port: 22, .. })
        ));
        assert!(parse_sftp_spec("sftp://nohostport").is_err());
        assert!(parse_sftp_spec("sftp://u@h:notaport").is_err());
        assert!(parse_sftp_spec("smb://u@h").is_err());
    }

    #[test]
    fn net_location_roundtrip() {
        let enc = encode_net_location("sftp://comrade@h:22", b"/home/comrade");
        let loc = decode_net_location(&enc[1..]).unwrap();
        assert_eq!(loc.path.to_bytes(), b"/home/comrade");
        assert_eq!(
            loc.root,
            RootSpec::Sftp { host: "h".into(), port: 22, user: "comrade".into() }
        );
        assert!(decode_net_location(&[]).is_err());
        assert!(decode_net_location(&[0, 2, b'/']).is_err());
        // A path that is not absolute is refused by BPath, not guessed.
        let bad = encode_net_location("sftp://u@h:22", b"relative");
        assert!(decode_net_location(&bad[1..]).is_err());
    }

    #[test]
    fn offer_record_shape() {
        assert_eq!(offer_bytes(None), vec![0, 0, 0, 0, 0]);
        let o = fs_net::HostKeyOffer {
            fingerprint: "SHA256:abc".into(),
            algorithm: "ssh-ed25519".into(),
            changed: true,
            revoked: false,
        };
        let b = offer_bytes(Some(o));
        assert_eq!(b[0], 1);
        assert_eq!(b[1], 1);
        assert_eq!(b.len(), 7 + "SHA256:abc".len() + "ssh-ed25519".len());
    }

    #[test]
    fn a_place_is_a_credential_source() {
        let places = NetPlaces::new();
        places
            .configure(
                1,
                "sftp://comrade@h:22",
                Some("/home/comrade/.ssh/id_ed25519"),
                None,
                Some("/home/comrade/.ssh/known_hosts"),
            )
            .unwrap();
        let root = places.spec(1).unwrap();
        let c = places.credentials(&root).unwrap();
        assert_eq!(c.username, "comrade");
        assert!(matches!(c.secret, Secret::KeyFile { .. }));
        // The Debug of the secret never shows anything but the path.
        assert!(!format!("{:?}", c.secret).contains("PRIVATE"));
        assert!(places.credentials(&RootSpec::Sftp { host: "x".into(), port: 22, user: "u".into() }).is_err());
    }
}
