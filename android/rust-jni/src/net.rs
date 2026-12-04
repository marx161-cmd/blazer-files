//! Network places for the bridge (SFTP and SMB through `fs-net`).
//!
//! This module is additive: the local and root backends are untouched.  A
//! "place" is a number the app chooses (stable for the life of the app) plus a
//! root spec (`sftp://user@host:port` or `smb://[domain\]user@host:port`), the
//! private-key file the app can read (Termux's own identity), the known_hosts
//! file to check against, and - for a place that needs one - a password.
//!
//! Two things are deliberately *not* here:
//! - a secret never enters this crate's error text or any buffer, and
//!   `Place`'s `Debug` only says whether it holds one; `fs-net`'s
//!   `Secret::KeyFile`/`Secret::Password` is what reads it;
//! - no host-key decision is made on the app's behalf: `accept` only takes an
//!   *unknown* key, `replace` only a *changed* one (fs-net enforces both).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock, Weak};

use fs_backend::{Backend, Registry};
use fs_net::{Credentials, CredentialProvider, ImmichBackend, NetConfig, Secret, SftpBackend, SmbBackend};
use fs_types::{FsError, FsErrorKind, RootSpec};

/// Timeouts chosen for a Tailscale link: a handshake that takes longer than this
/// is refused instead of parking a pane.  Operations get the fs-net default.
pub const NET_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
pub const NET_OP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Default port when a spec names none: SMB on 445 (SFTP's default 22 lives in
/// `parse_sftp_spec`).
const SMB_PORT: u16 = 445;

/// What the app told us about one place.
#[derive(Clone)]
struct Place {
    root: RootSpec,
    identity: Option<PathBuf>,
    passphrase: Option<String>,
    known_hosts: Option<PathBuf>,
    /// A password (SMB, or an SFTP place that stores one).  Never printed.
    secret: Option<String>,
}

impl std::fmt::Debug for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Place")
            .field("root", &self.root)
            .field("identity", &self.identity)
            .field("passphrase", &self.passphrase.is_some())
            .field("known_hosts", &self.known_hosts)
            .field("secret", &self.secret.is_some())
            .finish()
    }
}

/// The place table.  Shared with the backend factories and the credential
/// provider, so a place added after the context exists is visible to both
/// immediately.
#[derive(Default)]
pub struct NetPlaces {
    by_id: RwLock<HashMap<u32, Place>>,
    /// Live SFTP backend per root, so `pending_host_offer` / accept / replace
    /// can reach the instance that just failed a handshake.  Weak: the registry
    /// owns it; a place removed or evicted simply forgets it.
    backends: Mutex<HashMap<RootSpec, Weak<SftpBackend>>>,
    /// Live SMB backends, kept only so `disconnect` can drop a cached client.
    /// SMB has no host-key flow.
    smb_backends: Mutex<HashMap<RootSpec, Weak<SmbBackend>>>,
    /// Live Immich backends: thumbnails and `disconnect` (a changed key).
    immich_backends: Mutex<HashMap<RootSpec, Weak<ImmichBackend>>>,
    /// Where Immich uploads are staged (the app's cache folder), set by the
    /// app before the first upload.
    staging: Mutex<Option<PathBuf>>,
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
            self.smb_backends
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&p.root);
            self.immich_backends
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

    fn note_smb_backend(&self, root: &RootSpec, backend: &Arc<SmbBackend>) {
        self.smb_backends
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(root.clone(), Arc::downgrade(backend));
    }

    fn note_immich_backend(&self, root: &RootSpec, backend: &Arc<ImmichBackend>) {
        self.immich_backends
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(root.clone(), Arc::downgrade(backend));
    }

    /// The Immich backend for `root`, created through the registry when it
    /// does not exist yet.
    pub fn immich_backend(&self, registry: &Registry, root: &RootSpec) -> Option<Arc<ImmichBackend>> {
        let live = self
            .immich_backends
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(root)
            .and_then(|w| w.upgrade());
        if live.is_some() {
            return live;
        }
        registry.get(root)?;
        self.immich_backends
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(root)
            .and_then(|w| w.upgrade())
    }

    /// The folder Immich uploads are staged in.
    pub fn set_staging(&self, dir: PathBuf) {
        *self.staging.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir);
    }

    fn staging(&self) -> Option<PathBuf> {
        self.staging.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn smb_backend(&self, root: &RootSpec) -> Option<Arc<SmbBackend>> {
        self.smb_backends
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(root)
            .and_then(|w| w.upgrade())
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
        match &place.root {
            // SMB always logs in with a password; a key file is meaningless
            // there and a missing password is a typed auth error, never a
            // guess at guest access.  `smb-rs` has no separate domain
            // parameter: NTLM reads `DOMAIN\user` from the user name, so the
            // domain rides along there.
            RootSpec::Smb { user, domain, .. } => {
                let Some(password) = place.secret.clone() else {
                    return Err(FsError::with_message(
                        FsErrorKind::AuthFailed,
                        "no password is configured for this SMB place",
                    ));
                };
                let username = match domain {
                    Some(d) if !d.trim().is_empty() => format!("{}\\{}", d.trim(), user),
                    _ => user.clone(),
                };
                Ok(Credentials {
                    username,
                    secret: Secret::Password(password),
                })
            }
            // SFTP: `none` is tried first by fs-net; a stored password is the
            // fallback, otherwise the identity key.
            RootSpec::Sftp { user, .. } => {
                if let Some(password) = place.secret.clone() {
                    return Ok(Credentials {
                        username: user.clone(),
                        secret: Secret::Password(password),
                    });
                }
                let Some(path) = place.identity.clone() else {
                    return Err(FsError::with_message(
                        FsErrorKind::AuthFailed,
                        "no SSH identity is configured for this place",
                    ));
                };
                Ok(Credentials {
                    username: user.clone(),
                    secret: Secret::KeyFile {
                        path,
                        passphrase: place.passphrase.clone(),
                    },
                })
            }
            // Immich: the API key is the place's secret.
            RootSpec::Immich { .. } => match place.secret.clone() {
                Some(key) if !key.trim().is_empty() => Ok(Credentials {
                    username: "api".into(),
                    secret: Secret::Password(key),
                }),
                _ => Err(FsError::with_message(
                    FsErrorKind::AuthFailed,
                    "no API key is configured for this Immich place",
                )),
            },
            _ => Err(FsError::with_message(
                FsErrorKind::AuthFailed,
                "this place has no network credentials",
            )),
        }
    }

    fn known_hosts_path(&self) -> Option<PathBuf> {
        // One known_hosts file for the context (the app's own files dir);
        // places share it.  Host keys stay checked against it.
        self.by_id
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .find_map(|p| p.known_hosts.clone())
    }
}

/// Parse a place spec: `sftp://user@host:port` or
/// `smb://[domain\]user@host:port` (the scheme of each is also accepted
/// without `://` for SFTP, as before).  IPv6 literals are not needed for this
/// app and are refused instead of guessed.
pub fn parse_net_spec(spec: &str) -> Result<RootSpec, FsError> {
    let spec = spec.trim();
    if let Some(authority) = spec.strip_prefix("immich://") {
        return parse_immich_spec(authority);
    }
    match spec.strip_prefix("smb://") {
        Some(authority) => parse_smb_spec(authority),
        None => parse_sftp_spec(spec),
    }
}

/// Default Immich port when a spec names none.
const IMMICH_PORT: u16 = 2283;

/// `[api@]host[:port]` behind `immich://` (plain HTTP; the user part, which
/// the app writes as `api`, carries nothing).
pub fn parse_immich_spec(authority: &str) -> Result<RootSpec, FsError> {
    let hostport = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority).trim();
    let hostport = hostport.trim_end_matches('/');
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => {
            let port: u16 = p.trim().parse().map_err(|_| {
                FsError::with_message(FsErrorKind::InvalidName, "the Immich port is not a number")
            })?;
            (h.trim(), port)
        }
        None => (hostport, IMMICH_PORT),
    };
    if host.is_empty() || host.contains('/') || host.contains(':') || host.contains('\\') || port == 0 {
        return Err(FsError::with_message(
            FsErrorKind::InvalidName,
            "an Immich place needs host[:port]",
        ));
    }
    Ok(RootSpec::Immich { host: host.to_string(), port })
}

/// `[domain\]user@host[:port]` behind `smb://`.  The domain is the Windows
/// domain in front of the user, as MaterialFiles writes it; the start folder
/// never belongs in the spec.  The user may itself contain `@` (a mail-style
/// login), so the host is what follows the *last* one.
pub fn parse_smb_spec(authority: &str) -> Result<RootSpec, FsError> {
    let (user_part, hostport) = authority.rsplit_once('@').ok_or_else(|| {
        FsError::with_message(
            FsErrorKind::InvalidName,
            "an SMB place needs [domain\\]user@host:port",
        )
    })?;
    let (domain, user) = match user_part.split_once('\\') {
        Some((domain, user)) => (Some(domain.trim()), user.trim()),
        None => (None, user_part.trim()),
    };
    if user.is_empty() {
        return Err(FsError::with_message(
            FsErrorKind::InvalidName,
            "an SMB place needs a user name",
        ));
    }
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => {
            let port: u16 = p.trim().parse().map_err(|_| {
                FsError::with_message(FsErrorKind::InvalidName, "the SMB port is not a number")
            })?;
            (h.trim(), port)
        }
        None => (hostport.trim(), SMB_PORT),
    };
    // A ':' left in the host means a bracketed IPv6 literal, which this app
    // does not speak: refusing it beats timing out on a string that is not an
    // address.
    if host.is_empty() || host.contains('/') || host.contains('\\') || host.contains(':') {
        return Err(FsError::with_message(
            FsErrorKind::InvalidName,
            "an SMB place needs a host name",
        ));
    }
    if port == 0 {
        return Err(FsError::with_message(
            FsErrorKind::InvalidName,
            "the SMB port is not a number",
        ));
    }
    Ok(RootSpec::Smb {
        host: host.to_string(),
        port,
        user: user.to_string(),
        domain: domain.filter(|d| !d.is_empty()).map(str::to_string),
    })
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
    /// Register or replace a place.  `identity`, `passphrase`, `known_hosts`
    /// and `secret` are optional.  None of these values are ever logged; the
    /// secret is kept only to hand it to `fs-net` as a `Secret`.
    pub fn configure(
        &self,
        id: u32,
        spec: &str,
        identity: Option<&str>,
        passphrase: Option<&str>,
        known_hosts: Option<&str>,
        secret: Option<&str>,
    ) -> Result<(), FsError> {
        let root = parse_net_spec(spec)?;
        self.set(
            id,
            Place {
                root,
                identity: identity.filter(|s| !s.is_empty()).map(PathBuf::from),
                passphrase: passphrase.filter(|s| !s.is_empty()).map(str::to_string),
                known_hosts: known_hosts.filter(|s| !s.is_empty()).map(PathBuf::from),
                secret: secret.filter(|s| !s.is_empty()).map(str::to_string),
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

/// Register the backend factories: SFTP (plus the Weak that host-key calls
/// need) and SMB (password places).  Both read the same place table.
pub fn register(registry: &Registry, places: Arc<NetPlaces>) {
    let config = net_config();
    {
        let places = Arc::clone(&places);
        let config = config.clone();
        registry.register_factory("sftp", move |spec| {
            let backend = Arc::new(
                SftpBackend::new(
                    spec.clone(),
                    Arc::clone(&places) as Arc<dyn CredentialProvider>,
                    config.clone(),
                )
                .ok()?,
            );
            places.note_backend(spec, &backend);
            Some(backend as Arc<dyn Backend>)
        });
    }
    {
        let places = Arc::clone(&places);
        let config = config.clone();
        registry.register_factory("immich", move |spec| {
            let backend = Arc::new(
                ImmichBackend::new(
                    spec.clone(),
                    Arc::clone(&places) as Arc<dyn CredentialProvider>,
                    config.clone(),
                    places.staging(),
                )
                .ok()?,
            );
            places.note_immich_backend(spec, &backend);
            Some(backend as Arc<dyn Backend>)
        });
    }
    registry.register_factory("smb", move |spec| {
        let backend = Arc::new(
            SmbBackend::new(
                spec.clone(),
                Arc::clone(&places) as Arc<dyn CredentialProvider>,
                config.clone(),
            )
            .ok()?,
        );
        places.note_smb_backend(spec, &backend);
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
        match &root {
            RootSpec::Smb { .. } => {
                if let Some(b) = self.smb_backend(&root) {
                    b.disconnect();
                }
            }
            RootSpec::Immich { .. } => {
                let live = self
                    .immich_backends
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&root)
                    .and_then(|w| w.upgrade());
                if let Some(b) = live {
                    b.disconnect();
                }
            }
            _ => {
                if let Some(b) = self.backend(&root) {
                    b.disconnect();
                }
            }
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
    let root = parse_net_spec(spec)?;
    Ok(fs_types::Location::new(
        root,
        fs_types::BPath::parse(&bytes[2 + len..])?,
    ))
}

/// The login name for an SMB spec: NTLM reads `DOMAIN\user`.
fn smb_login(user: &str, domain: &Option<String>) -> String {
    match domain {
        Some(d) if !d.trim().is_empty() => format!("{}\\{}", d.trim(), user),
        _ => user.to_string(),
    }
}

/// The disk shares of a server as JSON `[{"name":…,"remark":…}]`, in the
/// server's order.  Printers, IPC and administrative (`$`) shares are left
/// out: a place can only point at a disk share.
pub fn shares_json(shares: &[fs_net::srvsvc::ShareInfo]) -> serde_json::Value {
    serde_json::Value::Array(
        shares
            .iter()
            .filter(|s| s.is_disk() && !s.name.is_empty())
            .map(|s| serde_json::json!({ "name": s.name, "remark": s.remark }))
            .collect(),
    )
}

/// List the disk shares of the server in an `smb://[domain\]user@host:port`
/// spec, logging in with `secret`.  Blocking (network): off the main thread.
/// The secret is used for this one login only and never stored or logged.
pub fn smb_shares(spec: &str, secret: &str) -> Result<serde_json::Value, FsError> {
    let root = parse_net_spec(spec)?;
    let RootSpec::Smb { host, port, user, domain } = root else {
        return Err(FsError::with_message(
            FsErrorKind::InvalidName,
            "share discovery needs an smb:// address",
        ));
    };
    if secret.is_empty() {
        return Err(FsError::with_message(
            FsErrorKind::AuthFailed,
            "type the password first",
        ));
    }
    let shares = fs_net::srvsvc::list_shares(
        &host,
        port,
        &smb_login(&user, &domain),
        secret,
        NET_CONNECT_TIMEOUT,
        std::time::Duration::from_secs(15),
    )?;
    Ok(shares_json(&shares))
}

#[cfg(test)]
mod tests {
    #[test]
    fn share_discovery_keeps_only_disk_shares_in_server_order() {
        use fs_net::srvsvc::ShareInfo;
        let si = |n: &str, t: u32, r: &str| ShareInfo { name: n.into(), share_type: t, remark: r.into() };
        let v = shares_json(&[
            si("comrade", 0, ""),
            si("IPC$", 0x8000_0003, "IPC"),
            si("DDRXT4", 0, "disk"),
            si("laser", 1, "printer"),
            si("C$", 0x8000_0000, "admin"),
        ]);
        assert_eq!(v.to_string(), r#"[{"name":"comrade","remark":""},{"name":"DDRXT4","remark":"disk"}]"#);
    }

    #[test]
    fn share_discovery_refuses_sftp_and_a_missing_password_before_the_network() {
        assert!(smb_shares("sftp://u@h:22", "pw").is_err());
        let e = smb_shares("smb://u@192.0.2.1:445", "").unwrap_err();
        assert_eq!(e.kind, FsErrorKind::AuthFailed);
        assert_eq!(smb_login("u", &Some("WG".into())), "WG\\u");
        assert_eq!(smb_login("u", &Some(" ".into())), "u");
    }
    use super::*;

    #[test]
    fn immich_spec_parse() {
        let want = RootSpec::Immich { host: "100.109.55.11".into(), port: 2283 };
        assert_eq!(parse_net_spec("immich://api@100.109.55.11:2283").unwrap(), want);
        assert_eq!(parse_net_spec("immich://100.109.55.11").unwrap(), want);
        assert_eq!(parse_net_spec("immich://api@100.109.55.11:2283/").unwrap(), want);
        assert!(parse_net_spec("immich://api@").is_err());
        assert!(parse_net_spec("immich://h:x").is_err());
        assert!(parse_net_spec("immich://h:0").is_err());
        let loc = decode_net_location(&encode_net_location("immich://api@h:2283", b"/Albums/A")[1..]).unwrap();
        assert_eq!(loc.root, RootSpec::Immich { host: "h".into(), port: 2283 });
        assert_eq!(loc.path.to_bytes(), b"/Albums/A");
    }

    #[test]
    fn an_immich_place_uses_its_key_and_gets_an_immich_backend() {
        let places = Arc::new(NetPlaces::new());
        let registry = Registry::new();
        register(&registry, Arc::clone(&places));
        places
            .configure(20, "immich://api@127.0.0.1:1", None, None, None, Some("k3y"))
            .unwrap();
        let root = RootSpec::Immich { host: "127.0.0.1".into(), port: 1 };
        let c = places.credentials(&root).unwrap();
        assert!(matches!(c.secret, Secret::Password(ref k) if k == "k3y"));
        assert!(places.immich_backend(&registry, &root).is_some());
        assert!(places.disconnect(20).is_ok());
        places.configure(21, "immich://api@127.0.0.2:1", None, None, None, None).unwrap();
        let e = places.credentials(&RootSpec::Immich { host: "127.0.0.2".into(), port: 1 }).unwrap_err();
        assert_eq!(e.kind, FsErrorKind::AuthFailed);
    }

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
    fn net_spec_parse_accepts_sftp_and_smb() {
        assert_eq!(
            parse_net_spec("sftp://comrade@h:22").unwrap(),
            RootSpec::Sftp { host: "h".into(), port: 22, user: "comrade".into() }
        );
        assert_eq!(
            parse_net_spec("smb://WORKGROUP\\alice@nas:445").unwrap(),
            RootSpec::Smb {
                host: "nas".into(),
                port: 445,
                user: "alice".into(),
                domain: Some("WORKGROUP".into())
            }
        );
        assert_eq!(
            parse_net_spec("smb://bob@nas").unwrap(),
            RootSpec::Smb {
                host: "nas".into(),
                port: 445,
                user: "bob".into(),
                domain: None
            }
        );
        // Malformed input is refused, never guessed.
        assert!(parse_net_spec("smb://nas").is_err(), "a name is not a user");
        assert!(parse_net_spec("smb://u@").is_err(), "no host");
        assert!(parse_net_spec("smb://u@h:notaport").is_err());
        assert!(parse_net_spec("smb://u@h/sha re").is_err());
        assert!(parse_net_spec("ftp://u@h:21").is_err());
        assert!(parse_net_spec("sftp://nohostport").is_err());
        assert!(parse_sftp_spec("smb://u@h").is_err(), "the SFTP branch stays SFTP");
        // An address may itself contain `@`: the host is after the last one.
        assert_eq!(
            parse_net_spec("smb://user@example.com@nas:445").unwrap(),
            RootSpec::Smb {
                host: "nas".into(),
                port: 445,
                user: "user@example.com".into(),
                domain: None
            }
        );
        // A bracketed IPv6 host is refused instead of becoming a dead address.
        assert!(parse_net_spec("smb://u@[fe80::1]:445").is_err());
    }

    #[test]
    fn smb_places_use_a_password_and_refuse_without_one() {
        let places = NetPlaces::new();
        places
            .configure(
                2,
                "smb://WORKGROUP\\alice@nas:445",
                None,
                None,
                None,
                Some("test-secret"),
            )
            .unwrap();
        let root = places.spec(2).unwrap();
        assert_eq!(
            root,
            RootSpec::Smb {
                host: "nas".into(),
                port: 445,
                user: "alice".into(),
                domain: Some("WORKGROUP".into())
            }
        );
        let c = places.credentials(&root).unwrap();
        assert_eq!(c.username, "WORKGROUP\\alice", "the domain rides in the user name");
        assert!(matches!(c.secret, Secret::Password(_)));
        assert!(!format!("{:?}", c.secret).contains("test-secret"));
        assert!(!format!("{:?}", places.for_root(&root).unwrap()).contains("test-secret"));

        // No stored password is an auth error, and the text never names one.
        places
            .configure(3, "smb://alice@nas", None, None, None, None)
            .unwrap();
        let root = places.spec(3).unwrap();
        let err = places.credentials(&root).unwrap_err();
        assert!(matches!(err.kind, FsErrorKind::AuthFailed), "{err}");
        assert!(!err.to_string().contains("test-secret"));

        // A key file is never handed to SMB: an identity is ignored there.
        places
            .configure(4, "smb://alice@nas4", Some("/home/u/.ssh/id_ed25519"), None, None, None)
            .unwrap();
        let root = places.spec(4).unwrap();
        let err = places.credentials(&root).unwrap_err();
        assert!(matches!(err.kind, FsErrorKind::AuthFailed), "{err}");
    }

    #[test]
    fn an_sftp_place_with_a_stored_password_uses_it() {
        let places = NetPlaces::new();
        places
            .configure(
                5,
                "sftp://comrade@h:22",
                Some("/home/comrade/.ssh/id_ed25519"),
                None,
                Some("/files/known_hosts"),
                Some("test-secret"),
            )
            .unwrap();
        let root = places.spec(5).unwrap();
        let c = places.credentials(&root).unwrap();
        assert_eq!(c.username, "comrade");
        assert!(matches!(c.secret, Secret::Password(_)));
        assert!(!format!("{:?}", c.secret).contains("test-secret"));

        // Without one it is the key file, as before.  (A distinct host: the
        // place table resolves credentials by root, so two places with the
        // same authority would share one answer.)
        places
            .configure(6, "sftp://comrade@h6:22", Some("/k"), None, None, None)
            .unwrap();
        let root = places.spec(6).unwrap();
        assert!(matches!(
            places.credentials(&root).unwrap().secret,
            Secret::KeyFile { .. }
        ));
        // An SFTP place with neither is still refused.
        places.configure(7, "sftp://comrade@h7:22", None, None, None, None).unwrap();
        let root = places.spec(7).unwrap();
        assert!(places.credentials(&root).is_err());
    }

    #[test]
    fn a_smb_place_gets_an_smb_backend_and_no_host_key_flow() {
        let registry = Registry::new();
        let places = Arc::new(NetPlaces::new());
        register(&registry, Arc::clone(&places));
        places
            .configure(8, "smb://alice@nas:445", None, None, None, Some("test-secret"))
            .unwrap();
        let root = places.spec(8).unwrap();
        assert!(registry.get(&root).is_some(), "the smb factory must serve smb roots");
        // SMB has no host-key decision; the SFTP-only calls stay typed errors.
        assert!(places.accept_key(&registry, 8, "SHA256:x").is_err());
        assert!(places.replace_key(&registry, 8, "SHA256:x").is_err());
        places.disconnect(8).unwrap();
        assert!(places.forget(8));
        assert!(places.spec(8).is_err());
    }

    #[test]
    fn an_smb_domain_rides_along_in_the_login_name() {
        // smb-rs has no domain parameter: NTLM takes it in the user name.
        let places = NetPlaces::new();
        places
            .configure(
                11,
                "smb://WORKGROUP\\alice@nas:445",
                None,
                None,
                None,
                Some("test-secret"),
            )
            .unwrap();
        let c = places.credentials(&places.spec(11).unwrap()).unwrap();
        assert_eq!(c.username, "WORKGROUP\\alice");
        assert!(matches!(c.secret, Secret::Password(_)));
        assert!(!format!("{:?}", c).contains("test-secret"));

        // No domain keeps the bare user, as before.
        places
            .configure(12, "smb://bob@nas2:445", None, None, None, Some("test-secret"))
            .unwrap();
        let c = places.credentials(&places.spec(12).unwrap()).unwrap();
        assert_eq!(c.username, "bob");
        assert!(matches!(c.secret, Secret::Password(_)));
        assert!(!format!("{:?}", c).contains("test-secret"));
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
                None,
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
