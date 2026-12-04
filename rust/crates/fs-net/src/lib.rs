//! `fs-net`: SMB and SFTP backends behind the blocking [`Backend`](fs_backend::Backend) trait.
//!
//! Credentials never live in a URI: they come from a [`CredentialProvider`].
//! Every call checks the job's [`CancelToken`](fs_backend::CancelToken) and an
//! operation deadline; connection and per-operation timeouts are configurable.
//! SFTP owns an internal tokio runtime (this is the only async code in the
//! workspace); its public API is blocking.

pub mod immich;
pub mod smb;
pub mod sftp;
pub mod srvsvc;

mod known_hosts;

use std::collections::HashMap;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fs_backend::{OpCtx, Registry};
use fs_types::{FsError, FsErrorKind, RootSpec};

pub use immich::ImmichBackend;
pub use smb::SmbBackend;
pub use sftp::{HostKeyOffer, HostKeyOfferState, SftpBackend};

pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub const DEFAULT_OP_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_millis(350);
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
pub const DEFAULT_READ_CHUNK: usize = 1024 * 1024;
/// How often the SFTP transport sends a keepalive when idle.  Without it a
/// server-side idle timeout (or a roaming NAT) closes the session while the
/// backend still believes it is usable.
pub const DEFAULT_SFTP_KEEPALIVE: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub struct NetConfig {
    pub connect_timeout: Duration,
    pub op_timeout: Duration,
    pub probe_timeout: Duration,
    pub idle_timeout: Duration,
    pub read_chunk: usize,
    /// Use `posix-rename@openssh.com` to replace an existing target.
    /// `None` detects it once per session; `Some(false)` always uses the
    /// backup-and-restore fallback.
    pub sftp_posix_rename: Option<bool>,
}

impl Default for NetConfig {
    fn default() -> Self {
        NetConfig {
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            op_timeout: DEFAULT_OP_TIMEOUT,
            probe_timeout: DEFAULT_PROBE_TIMEOUT,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            read_chunk: DEFAULT_READ_CHUNK,
            sftp_posix_rename: None,
        }
    }
}

impl NetConfig {
    /// The effective deadline for one call: the configured operation timeout,
    /// shortened by the caller's deadline if it is sooner.
    pub fn deadline(&self, cx: &OpCtx<'_>) -> Instant {
        let own = Instant::now() + self.op_timeout;
        match cx.deadline {
            Some(d) if d < own => d,
            _ => own,
        }
    }
}

/// How to authenticate.  Secrets are never part of a URI or a `RootSpec`.
#[derive(Clone)]
pub enum Secret {
    Password(String),
    KeyFile {
        path: PathBuf,
        passphrase: Option<String>,
    },
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Secret::Password(_) => write!(f, "Password(<redacted>)"),
            Secret::KeyFile { path, .. } => write!(f, "KeyFile({})", path.display()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Credentials {
    pub username: String,
    pub secret: Secret,
}

pub trait CredentialProvider: Send + Sync {
    fn credentials(&self, root: &RootSpec) -> Result<Credentials, FsError>;
    /// Path to the known_hosts file used for SFTP host-key checking.
    fn known_hosts_path(&self) -> Option<PathBuf> {
        None
    }
}

/// A simple in-memory provider (tests, and the desktop app before a settings
/// store exists).
#[derive(Default)]
pub struct StaticCredentials {
    map: HashMap<RootSpec, Credentials>,
    known_hosts: Option<PathBuf>,
    default_key: Option<PathBuf>,
}

impl StaticCredentials {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, root: RootSpec, creds: Credentials) {
        self.map.insert(root, creds);
    }

    pub fn set_known_hosts(&mut self, path: PathBuf) {
        self.known_hosts = Some(path);
    }

    /// A key file used when a root has no explicit credentials.
    pub fn set_default_key(&mut self, path: PathBuf) {
        self.default_key = Some(path);
    }
}

impl CredentialProvider for StaticCredentials {
    fn credentials(&self, root: &RootSpec) -> Result<Credentials, FsError> {
        if let Some(c) = self.map.get(root) {
            return Ok(c.clone());
        }
        let user = match root {
            RootSpec::Smb { user, .. } | RootSpec::Sftp { user, .. } => user.clone(),
            _ => String::new(),
        };
        if let Some(path) = &self.default_key {
            return Ok(Credentials {
                username: user,
                secret: Secret::KeyFile { path: path.clone(), passphrase: None },
            });
        }
        Err(FsError::with_message(
            FsErrorKind::AuthFailed,
            "no credentials for this root",
        ))
    }

    fn known_hosts_path(&self) -> Option<PathBuf> {
        self.known_hosts.clone()
    }
}

/// A fast "is anything listening" probe: a TCP connect with a short timeout.
pub fn probe_tcp(host: &str, port: u16, timeout: Duration) -> bool {
    let Ok(addrs) = (host, port).to_socket_addrs() else {
        return false;
    };
    for addr in addrs {
        if TcpStream::connect_timeout(&addr, timeout).is_ok() {
            return true;
        }
    }
    false
}

/// Probe a SMB/SFTP/Immich root's host.  Any other root returns `false`.
pub fn probe_root(root: &RootSpec, timeout: Duration) -> bool {
    match root {
        RootSpec::Smb { host, port, .. }
        | RootSpec::Sftp { host, port, .. }
        | RootSpec::Immich { host, port } => probe_tcp(host, *port, timeout),
        _ => false,
    }
}

/// Register a lazy SMB factory (`RootSpec::Smb`).
pub fn register_smb(
    registry: &Registry,
    creds: Arc<dyn CredentialProvider>,
    config: NetConfig,
) {
    registry.register_factory("smb", move |spec| {
        SmbBackend::new(spec.clone(), Arc::clone(&creds), config.clone())
            .ok()
            .map(|b| Arc::new(b) as Arc<dyn fs_backend::Backend>)
    });
}

/// Register a lazy SFTP factory (`RootSpec::Sftp`).
pub fn register_sftp(
    registry: &Registry,
    creds: Arc<dyn CredentialProvider>,
    config: NetConfig,
) {
    registry.register_factory("sftp", move |spec| {
        SftpBackend::new(spec.clone(), Arc::clone(&creds), config.clone())
            .ok()
            .map(|b| Arc::new(b) as Arc<dyn fs_backend::Backend>)
    });
}

/// Register a lazy Immich factory (`RootSpec::Immich`); uploads are staged
/// in `staging` (the app's cache folder).
pub fn register_immich(
    registry: &Registry,
    creds: Arc<dyn CredentialProvider>,
    config: NetConfig,
    staging: Option<PathBuf>,
) {
    registry.register_factory("immich", move |spec| {
        ImmichBackend::new(spec.clone(), Arc::clone(&creds), config.clone(), staging.clone())
            .ok()
            .map(|b| Arc::new(b) as Arc<dyn fs_backend::Backend>)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_debug_never_leaks() {
        let s = Secret::Password("hunter2".into());
        assert!(!format!("{s:?}").contains("hunter2"));
        let s = Secret::KeyFile {
            path: PathBuf::from("/k"),
            passphrase: Some("hunter2".into()),
        };
        assert!(!format!("{s:?}").contains("hunter2"));
    }

    #[test]
    fn probe_a_closed_port_is_false_and_fast() {
        let t = Instant::now();
        // Port 1 on localhost is almost certainly closed.
        assert!(!probe_tcp("127.0.0.1", 1, Duration::from_millis(100)));
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn static_credentials_and_default_key() {
        let mut p = StaticCredentials::new();
        let root = RootSpec::Sftp { host: "h".into(), port: 22, user: "u".into() };
        assert!(p.credentials(&root).is_err());
        p.set_default_key(PathBuf::from("/home/u/.ssh/id_ed25519"));
        let c = p.credentials(&root).unwrap();
        assert_eq!(c.username, "u");
        assert!(matches!(c.secret, Secret::KeyFile { .. }));
    }
}
