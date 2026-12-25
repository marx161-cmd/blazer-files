//! SFTP backend: `russh` + `russh-sftp`, driven from a private tokio runtime.
//!
//! Host-key checking is mandatory: an unknown host produces a typed
//! `HostKeyUnknown` carrying the SHA-256 fingerprint for the UI to ask about; a
//! changed key is a hard `HostKeyChanged` error.  The known-hosts path comes
//! from the credential provider (tests use a file inside the scratch dir, never
//! the user's real `~/.ssh`).
//!
//! `accept_host_key` records a manually accepted *unknown* key; a key that
//! changed for a known host is refused and needs an explicit
//! `replace_host_key`.  The session is kept alive by keepalives and is dropped
//! on a transport failure so the next call reconnects.  A handle never reports
//! `ErrorKind::Interrupted` for a cancel (it returns the `blazer-cancelled`
//! marker), so `std::io::Write::write_all` cannot retry a cancelled upload
//! forever.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fs_backend::{
    Backend, CancelToken, CopyOpts, DirEntry, NativeCopy, OpCtx, ReadHandle, RenameFlags, SetAttrs,
    WatchGuard, WatchSink, WriteHandle, WriteOpts,
};
use fs_types::{
    BPath, Caps, FsError, FsErrorKind, FsInfo, FileKey, FileKind, RootSpec, Stat,
};
use russh::client::Handler;
use russh::keys::{HashAlg, PublicKey};
use russh_sftp::client::rawsession::RawSftpSession;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use crate::known_hosts::{self, Verdict};
use crate::leftovers::{Leftover, LeftoverBook, LeftoverKind, SettleIo};
use crate::{CredentialProvider, NetConfig, Secret};

fn map_sftp(err: russh_sftp::client::error::Error) -> FsError {
    use russh_sftp::client::error::Error as E;
    match err {
        E::Status(s) => {
            let kind = match s.status_code {
                StatusCode::NoSuchFile => FsErrorKind::NotFound,
                StatusCode::PermissionDenied => FsErrorKind::AccessDenied,
                StatusCode::NoConnection | StatusCode::ConnectionLost => {
                    FsErrorKind::Disconnected
                }
                StatusCode::OpUnsupported => FsErrorKind::NotSupported,
                StatusCode::Failure => FsErrorKind::Protocol(s.error_message.clone()),
                _ => FsErrorKind::Protocol(format!("{:?}", s.status_code)),
            };
            FsError::with_message(kind, s.error_message)
        }
        E::Timeout => FsError::new(FsErrorKind::Timeout),
        E::IO(m) => FsError::with_message(FsErrorKind::Protocol(m), "SFTP I/O"),
        other => FsError::with_message(FsErrorKind::Protocol(other.to_string()), "SFTP error"),
    }
}

fn map_russh(err: russh::Error) -> FsError {
    match err {
        russh::Error::IO(e) => FsError::from_io(&e, None),
        russh::Error::Disconnect => {
            FsError::with_message(FsErrorKind::Disconnected, "SSH disconnected")
        }
        russh::Error::NotAuthenticated => {
            FsError::with_message(FsErrorKind::AuthFailed, "SSH authentication failed")
        }
        other => FsError::with_message(FsErrorKind::Protocol(other.to_string()), "SSH error"),
    }
}

/// One step of the SSH login sequence.  `none` is tried first: Tailscale SSH
/// accepts it for the owner's user on the phone, so a place there needs no
/// stored secret at all; a server that wants one simply refuses the attempt.
enum AuthAttempt<'a> {
    None,
    Password(&'a str),
    Key {
        path: &'a Path,
        passphrase: Option<&'a str>,
    },
}

// Never printed with the secret in it: it can reach a log through a panic
// message or a future `{:?}` site.
impl std::fmt::Debug for AuthAttempt<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuthAttempt::None => f.write_str("None"),
            AuthAttempt::Password(_) => f.write_str("Password(<redacted>)"),
            AuthAttempt::Key { path, passphrase } => f
                .debug_struct("Key")
                .field("path", path)
                .field("passphrase", &passphrase.is_some())
                .finish(),
        }
    }
}

/// The login order for a configured secret: `none` first, then the secret.
fn auth_order(secret: &Secret) -> [AuthAttempt<'_>; 2] {
    let configured = match secret {
        Secret::Password(p) => AuthAttempt::Password(p),
        Secret::KeyFile { path, passphrase } => AuthAttempt::Key {
            path,
            passphrase: passphrase.as_deref(),
        },
    };
    [AuthAttempt::None, configured]
}

/// Whether a failed `none` attempt may fall through to the configured secret.
///
/// Only a plain auth refusal means "this server wants a secret".  A timeout or
/// a dropped link is the transport's answer, and retrying the configured
/// method then would cost a second `op_timeout` for an answer we already have.
fn may_fall_through(err: &FsError) -> bool {
    matches!(err.kind, FsErrorKind::AuthFailed)
}

/// Whether a failure means the cached session is no longer usable.
fn session_lost(err: &FsError) -> bool {
    match &err.kind {
        FsErrorKind::Disconnected | FsErrorKind::Timeout => true,
        FsErrorKind::Protocol(m) => {
            let m = m.to_ascii_lowercase();
            m.contains("session closed")
                || m.contains("channel closed")
                || m.contains("sender dropped")
                || m.contains("write channel closed")
                || m.contains("broken pipe")
                || m.contains("connection reset")
                || m.contains("disconnected")
        }
        _ => false,
    }
}

/// The key the server offered during the last handshake, kept so the UI can
/// accept it.
struct OfferedKey {
    key: PublicKey,
    fingerprint: String,
    algorithm: String,
}

#[derive(Default)]
struct HostKeyState {
    offered: Option<OfferedKey>,
    changed: bool,
    revoked: bool,
    accepted: bool,
}

struct HostKeyHandler {
    host: String,
    port: u16,
    known_hosts: Option<PathBuf>,
    state: Arc<Mutex<HostKeyState>>,
}

impl Handler for HostKeyHandler {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &PublicKey) -> Result<bool, Self::Error> {
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        let algorithm = key.algorithm().to_string();
        let mut st = self.state.lock().unwrap();
        st.offered = Some(OfferedKey {
            key: key.clone(),
            fingerprint,
            algorithm,
        });
        let Some(path) = &self.known_hosts else {
            return Ok(false);
        };
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            // An unreadable known_hosts file must never silently accept.
            Err(_) => return Ok(false),
        };
        match known_hosts::check_text(&text, &self.host, self.port, key) {
            Verdict::Known => {
                st.accepted = true;
                Ok(true)
            }
            Verdict::Unknown => Ok(false),
            // A different key for a known host, of any algorithm, is a hard
            // failure (also for @revoked, which always denies).
            Verdict::Changed => {
                st.changed = true;
                st.revoked = false;
                Ok(false)
            }
            Verdict::Revoked => {
                st.changed = true;
                st.revoked = true;
                Ok(false)
            }
        }
    }
}

/// SSH ciphers, AES-GCM first: servers renew those keys after 64 GiB, the
/// ChaCha20 ones after 1 GiB (see `connect`).
const SFTP_CIPHERS: &[russh::cipher::Name] = &[
    russh::cipher::AES_256_GCM,
    russh::cipher::CHACHA20_POLY1305,
    russh::cipher::AES_256_CTR,
    russh::cipher::AES_192_CTR,
    russh::cipher::AES_128_CTR,
];
/// Our own key-renewal mark per direction: below the servers' 64 GiB for
/// AES-GCM, far above anything one session should carry.
const SFTP_REKEY_BYTES: usize = 48 << 30;
/// A session that moved this much file data is replaced by a fresh one
/// before the next file opens, so `SFTP_REKEY_BYTES` is never reached by a
/// file smaller than the difference (32 GiB).
const SFTP_RENEW_SESSION_AFTER: u64 = 16 << 30;

/// One live connection: the SSH handle keeps it alive, the SFTP session serves
/// normal calls and the optional second raw session serves `posix-rename`.
struct Conn {
    _handle: russh::client::Handle<HostKeyHandler>,
    sftp: SftpSession,
    posix: Option<RawSftpSession>,
    posix_rename: bool,
    /// File bytes read + written through this session (handles add to it).
    moved: std::sync::atomic::AtomicU64,
}

/// The cached connection, shared so a call can clone the `Arc` and release the
/// mutex before doing any I/O: a 30 s metadata call must not serialise every
/// other call on the same session (B4).
type SharedSession = Arc<Mutex<Option<Arc<Conn>>>>;

/// Drop the cached session, but only while it is still the one this caller
/// used: another thread may already have reconnected.
fn drop_session_if_current(slot: &SharedSession, used: &Arc<Conn>) {
    let mut guard = slot.lock().unwrap();
    if guard.as_ref().is_some_and(|c| Arc::ptr_eq(c, used)) {
        *guard = None;
    }
}

/// What the UI needs to decide what to do with a host key the server offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyOffer {
    pub fingerprint: String,
    pub algorithm: String,
    /// `true` when known_hosts has a different key for this host.  Such an
    /// offer may only be confirmed with [`SftpBackend::replace_host_key`]:
    /// [`SftpBackend::accept_host_key`] refuses it (H3).
    pub changed: bool,
    /// The host (or a matching pattern) is marked @revoked.  Neither accept
    /// nor replace may lift a revoked key.
    pub revoked: bool,
}

/// The three states a pending offer can be in, for a UI that must not offer
/// accept for anything but a genuinely unknown host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKeyOfferState {
    Unknown,
    Changed,
    Revoked,
}

impl HostKeyOffer {
    pub fn state(&self) -> HostKeyOfferState {
        if self.revoked {
            HostKeyOfferState::Revoked
        } else if self.changed {
            HostKeyOfferState::Changed
        } else {
            HostKeyOfferState::Unknown
        }
    }
}

pub struct SftpBackend {
    spec: RootSpec,
    host: String,
    port: u16,
    user: String,
    creds: Arc<dyn CredentialProvider>,
    config: NetConfig,
    runtime: Arc<tokio::runtime::Runtime>,
    session: SharedSession,
    host_key: Arc<Mutex<HostKeyState>>,
    last_used: Mutex<Instant>,
    /// Files an interrupted fallback replace or case rename left on the
    /// server (round-3 items 1 and 5), settled after the next successful call
    /// (see [`crate::leftovers`]).
    leftovers: LeftoverBook,
    /// The fast path (`fs-fast`) is not tried again before this instant
    /// (set when a knock found no listener, or was refused).
    fast_down_until: Mutex<Option<Instant>>,
}

/// After a knock without a usable listener, SFTP is used alone this long.
const FAST_RETRY_AFTER: Duration = Duration::from_secs(60);

impl SftpBackend {
    pub fn new(
        spec: RootSpec,
        creds: Arc<dyn CredentialProvider>,
        config: NetConfig,
    ) -> Result<Self, FsError> {
        let (host, port, user) = match &spec {
            RootSpec::Sftp { host, port, user } => (host.clone(), *port, user.clone()),
            _ => {
                return Err(FsError::new(FsErrorKind::Protocol(
                    "SftpBackend needs RootSpec::Sftp".into(),
                )))
            }
        };
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| FsError::with_message(FsErrorKind::Io { errno: 0 }, e.to_string()))?;
        Ok(SftpBackend {
            spec,
            host,
            port,
            user,
            creds,
            config,
            runtime: Arc::new(runtime),
            session: Arc::new(Mutex::new(None)),
            host_key: Arc::new(Mutex::new(HostKeyState::default())),
            last_used: Mutex::new(Instant::now()),
            leftovers: LeftoverBook::default(),
            fast_down_until: Mutex::new(None),
        })
    }

    /// The key the last connect attempt was offered, if known_hosts did not
    /// accept it.  `changed` distinguishes "no entry for this host" from
    /// "known_hosts has a *different* key": only the first may be accepted.
    pub fn pending_host_offer(&self) -> Option<HostKeyOffer> {
        let st = self.host_key.lock().unwrap();
        st.offered
            .as_ref()
            .filter(|_| !st.accepted)
            .map(|k| HostKeyOffer {
                fingerprint: k.fingerprint.clone(),
                algorithm: k.algorithm.clone(),
                changed: st.changed,
                revoked: st.revoked,
            })
    }

    /// Compatibility view: just the fingerprint and algorithm.  New callers
    /// should use `pending_host_offer()` to see the `changed` state.
    pub fn pending_host_key(&self) -> Option<(String, String)> {
        self.pending_host_offer()
            .map(|o| (o.fingerprint, o.algorithm))
    }

    /// Record a pending *unknown* host key in known_hosts after the user
    /// confirmed `fingerprint`.  The fingerprint must match the key the server
    /// actually offered during the last attempt: a stale or forged value is
    /// refused.
    ///
    /// A **changed** key is always refused with `HostKeyChanged`: trusting it
    /// on the same confirmation as a new host would let one tap accept a
    /// man-in-the-middle.  Use [`Self::replace_host_key`] for that flow.
    pub fn accept_host_key(&self, fingerprint: &str) -> Result<(), FsError> {
        let (key, host, port, path) = {
            let st = self.host_key.lock().unwrap();
            let offered = st.offered.as_ref().ok_or_else(|| {
                FsError::with_message(
                    FsErrorKind::Protocol("no host key is pending acceptance".into()),
                    "accept_host_key",
                )
            })?;
            if st.revoked {
                return Err(FsError::with_message(
                    FsErrorKind::HostKeyChanged {
                        fingerprint: offered.fingerprint.clone(),
                    },
                    "the host key is revoked and cannot be accepted",
                ));
            }
            if st.changed {
                return Err(FsError::with_message(
                    FsErrorKind::HostKeyChanged {
                        fingerprint: offered.fingerprint.clone(),
                    },
                    "the host key changed; confirm the new key with replace_host_key",
                ));
            }
            if offered.fingerprint != fingerprint {
                return Err(FsError::with_message(
                    FsErrorKind::HostKeyChanged {
                        fingerprint: offered.fingerprint.clone(),
                    },
                    "the fingerprint does not match the key the server offered",
                ));
            }
            let path = self.creds.known_hosts_path().ok_or_else(|| {
                FsError::with_message(
                    FsErrorKind::Protocol("no known_hosts path is configured".into()),
                    "accept_host_key",
                )
            })?;
            (offered.key.clone(), self.host.clone(), self.port, path)
        };
        append_known_hosts(&path, &host, port, &key)?;
        {
            let mut st = self.host_key.lock().unwrap();
            if let Some(o) = st.offered.as_ref() {
                if o.fingerprint == fingerprint {
                    st.offered = None;
                    st.accepted = true;
                    st.revoked = false;
                }
            }
        }
        Ok(())
    }

    /// Replace a *changed* host key after the user confirmed the new
    /// fingerprint: every `[host]:port` line (all algorithms) is removed from
    /// known_hosts, the new key is appended, the file is fsynced and the
    /// pending offer is cleared.  The old key therefore stops being accepted.
    ///
    /// A fingerprint that does not match the key the server just offered is
    /// refused and nothing is written.
    pub fn replace_host_key(&self, fingerprint: &str) -> Result<(), FsError> {
        let (key, host, port, path) = {
            let st = self.host_key.lock().unwrap();
            let offered = st.offered.as_ref().ok_or_else(|| {
                FsError::with_message(
                    FsErrorKind::Protocol("no host key is pending replacement".into()),
                    "replace_host_key",
                )
            })?;
            if offered.fingerprint != fingerprint {
                return Err(FsError::with_message(
                    FsErrorKind::HostKeyChanged {
                        fingerprint: offered.fingerprint.clone(),
                    },
                    "the fingerprint does not match the key the server offered",
                ));
            }
            if st.revoked {
                return Err(FsError::with_message(
                    FsErrorKind::HostKeyChanged {
                        fingerprint: offered.fingerprint.clone(),
                    },
                    "the host key is revoked and cannot be replaced",
                ));
            }
            if !st.changed {
                return Err(FsError::with_message(
                    FsErrorKind::Protocol(
                        "the pending host key is not a changed key; use accept_host_key".into(),
                    ),
                    "replace_host_key",
                ));
            }
            let path = self.creds.known_hosts_path().ok_or_else(|| {
                FsError::with_message(
                    FsErrorKind::Protocol("no known_hosts path is configured".into()),
                    "replace_host_key",
                )
            })?;
            (offered.key.clone(), self.host.clone(), self.port, path)
        };
        replace_known_hosts(&path, &host, port, &key)?;
        {
            let mut st = self.host_key.lock().unwrap();
            if st.offered.as_ref().is_some_and(|o| o.fingerprint == fingerprint) {
                st.offered = None;
                st.changed = false;
                st.revoked = false;
                st.accepted = true;
            }
        }
        Ok(())
    }

    /// The fast-transfer client for this place, unless it is switched off
    /// or known to be absent right now.
    fn fast_client(&self) -> Option<fs_fast::client::Client> {
        let port = self.config.fast_port?;
        if let Some(until) = *self.fast_down_until.lock().unwrap() {
            if Instant::now() < until {
                return None;
            }
        }
        Some(fs_fast::client::Client::new(&self.host, port, Some(&self.user)))
    }

    /// Map a knock result: `Unavailable` = SFTP for this file (and for the
    /// next minute), logged once.
    fn fast_result<T>(&self, what: &str, path: &str, r: Result<T, fs_fast::client::KnockError>) -> Result<Option<T>, FsError> {
        match r {
            Ok(v) => {
                *self.fast_down_until.lock().unwrap() = None;
                Ok(Some(v))
            }
            Err(fs_fast::client::KnockError::Unavailable(why)) => {
                *self.fast_down_until.lock().unwrap() = Some(Instant::now() + FAST_RETRY_AFTER);
                fs_fast::log::line(&format!(
                    "{what} path={path} host={}: {why}; SFTP for the next {} s",
                    self.host,
                    FAST_RETRY_AFTER.as_secs()
                ));
                Ok(None)
            }
            Err(fs_fast::client::KnockError::Declined(why)) => {
                fs_fast::log::line(&format!("{what} path={path} host={}: {why}; SFTP for this file", self.host));
                Ok(None)
            }
            Err(fs_fast::client::KnockError::Failed(e)) => Err(e),
        }
    }

    /// Drop the cached connection; the next call reconnects.
    pub fn disconnect(&self) {
        *self.session.lock().unwrap() = None;
    }

    /// Between files: a session that carried `SFTP_RENEW_SESSION_AFTER` of
    /// file data is dropped while nobody uses it, so the next open connects
    /// afresh (new keys) instead of letting a key renewal land mid-write.
    fn retire_worn_session(&self) {
        let worn = {
            let guard = self.session.lock().unwrap();
            guard.as_ref().is_some_and(|c| {
                Arc::strong_count(c) == 1
                    && c.moved.load(std::sync::atomic::Ordering::Relaxed) >= SFTP_RENEW_SESSION_AFTER
            })
        };
        if worn {
            if let Some(c) = crate::take_unused(&self.session, || ()) {
                crate::drop_detached(c, "sftp-worn");
            }
        }
    }

    /// See [`Backend::close_idle_session`].  "Not in use" is exact here:
    /// every call and every open read/write handle holds a clone of the
    /// connection's `Arc`, so a count of one (the cache's own) means nobody.
    /// The check and the take happen under the cache lock, which every call
    /// also takes to clone the `Arc`.
    fn close_if_idle(&self, idle_for: Duration) -> bool {
        if self.last_used.lock().unwrap().elapsed() < idle_for {
            return false;
        }
        // `try_lock` (skip when busy) like SMB.  The drop itself does not
        // touch the network synchronously (checked in russh 0.52.1 /
        // russh-sftp 2.4.0): `Handle::drop` only logs, `RawSftpSession::drop`
        // queues an empty frame on an unbounded channel, and the channel
        // stream (whose `ChannelCloseOnDrop` spawns its CLOSE) lives inside
        // the runtime's session task.  It is still dropped on a detached
        // thread so a future dependency change cannot put a network wait on
        // the sweeping caller.
        let closed = crate::take_unused(&self.session, || ());
        let was = closed.is_some();
        if let Some(c) = closed {
            crate::drop_detached(c, "sftp");
        }
        was
    }

    fn ensure(&self, cx: &OpCtx<'_>) -> Result<(), FsError> {
        // Fast path: an existing session is enough, unless its transport is
        // known to be gone (the server closed the connection: russh's
        // session task ended).  Such a session is dropped *before* anything
        // is sent on it, so a non-idempotent call (mkdir, rename, write)
        // after a server-side drop reconnects instead of failing with
        // "session closed" (2026-12-16, the SMB phone regression checked for
        // SFTP).  Connecting happens outside the lock so a slow handshake
        // does not block other readers.
        {
            let mut guard = self.session.lock().unwrap();
            match guard.as_ref() {
                Some(c) if !c._handle.is_closed() => return Ok(()),
                Some(_) => *guard = None,
                None => {}
            }
        }
        cx.check()?;
        let conn = Arc::new(self.connect(cx)?);
        let mut guard = self.session.lock().unwrap();
        // Another thread may have connected while we were dialling.
        if guard.is_none() {
            *guard = Some(conn);
        }
        Ok(())
    }

    fn connect(&self, _cx: &OpCtx<'_>) -> Result<Conn, FsError> {
        let creds = self.creds.credentials(&self.spec)?;
        let username = if creds.username.is_empty() { self.user.clone() } else { creds.username };
        let known_hosts = self.creds.known_hosts_path();
        {
            let mut st = self.host_key.lock().unwrap();
            *st = HostKeyState::default();
        }
        let state = Arc::clone(&self.host_key);
        let handler = HostKeyHandler {
            host: self.host.clone(),
            port: self.port,
            known_hosts,
            state: Arc::clone(&state),
        };
        let cfg = russh::client::Config {
            // A keepalive keeps NAT/firewall state (and the server's own idle
            // timer) from dropping an otherwise idle session.
            keepalive_interval: Some(crate::DEFAULT_SFTP_KEEPALIVE),
            // No inactivity TTL: an idle session is still valid, and a dead
            // one is detected by the keepalive or on the next request.
            inactivity_timeout: None,
            // 2026-12-25: a 1 GiB+ upload died at 1023 MiB ("channel closed",
            // reproduced with `an_upload_past_one_gib_survives_the_key_renewal`
            // against OpenSSH).  The cause is russh 0.52's key renewal in the
            // middle of a running channel.  Who renews: with chacha20-poly1305
            // (russh's first choice) OpenSSH AND Tailscale's Go SSH server both
            // renew after 1 GiB per direction (RFC 4253's 1 GB, for ciphers
            // with a block under 16 bytes); with AES-GCM both wait 64 GiB
            // (RFC 4344: 2^32 blocks).  So AES-GCM goes first, our own limits
            // sit below the servers' 64 GiB, and a session that already moved
            // `SFTP_RENEW_SESSION_AFTER` is replaced by a fresh one between
            // files (`retire_worn_session`): a key renewal cannot hit a write.
            preferred: russh::Preferred {
                cipher: std::borrow::Cow::Borrowed(SFTP_CIPHERS),
                ..russh::Preferred::DEFAULT
            },
            limits: russh::Limits {
                rekey_write_limit: SFTP_REKEY_BYTES,
                rekey_read_limit: SFTP_REKEY_BYTES,
                rekey_time_limit: Duration::from_secs(7 * 24 * 3600),
            },
            ..Default::default()
        };
        let connect = russh::client::connect(
            Arc::new(cfg),
            (self.host.as_str(), self.port),
            handler,
        );
        let connected = self
            .runtime
            .block_on(async {
                tokio::time::timeout(self.config.connect_timeout, connect).await
            })
            .map_err(|_| FsError::with_message(FsErrorKind::Timeout, "SSH connect timed out"))?;
        let mut session = match connected {
            Ok(s) => s,
            Err(e) => return Err(host_key_error(&state).unwrap_or_else(|| map_russh(e))),
        };

        let [none, configured] = auth_order(&creds.secret);
        if let Err(e) = self.authenticate_once(&mut session, &username, none) {
            // A failed handshake may be a host-key refusal, which is not an
            // auth-method problem and must surface as itself.
            if let Some(e) = host_key_error(&state) {
                return Err(e);
            }
            if !may_fall_through(&e) {
                return Err(e);
            }
            // The configured method's error is what the user sees: the `none`
            // attempt only reports that the server wanted a secret.
            self.authenticate_once(&mut session, &username, configured)?;
        }

        let channel = self
            .runtime
            .block_on(async {
                tokio::time::timeout(self.config.op_timeout, session.channel_open_session()).await
            })
            .map_err(|_| FsError::with_message(FsErrorKind::Timeout, "SSH channel timed out"))?
            .map_err(map_russh)?;
        self.runtime
            .block_on(async {
                tokio::time::timeout(
                    self.config.op_timeout,
                    channel.request_subsystem(true, "sftp"),
                )
                .await
            })
            .map_err(|_| FsError::with_message(FsErrorKind::Timeout, "SFTP subsystem timed out"))?
            .map_err(map_russh)?;
        let sftp = self
            .runtime
            .block_on(async {
                tokio::time::timeout(
                    self.config.op_timeout,
                    SftpSession::new(channel.into_stream()),
                )
                .await
            })
            .map_err(|_| FsError::with_message(FsErrorKind::Timeout, "SFTP init timed out"))?
            .map_err(map_sftp)?;
        sftp.set_timeout(self.config.op_timeout.as_secs());

        // A second SFTP channel is used only to learn the server's extensions
        // and to issue `posix-rename@openssh.com` (russh-sftp's high-level
        // session does not expose either).  Failure here only disables the
        // fast replace path.
        let (posix, posix_rename) = match self.config.sftp_posix_rename {
            Some(false) => (None, false),
            force => match self.open_raw(&mut session) {
                Ok(raw) => (Some(raw), force.unwrap_or(true)),
                Err(_) => (None, false),
            },
        };
        Ok(Conn {
            _handle: session,
            sftp,
            posix,
            posix_rename,
            moved: std::sync::atomic::AtomicU64::new(0),
        })
    }

    /// Run one authentication method under the operation timeout.  `Err` means
    /// this method did not log in (refusal, timeout, or a key that cannot be
    /// read); the caller decides which error reaches the user.
    fn authenticate_once(
        &self,
        session: &mut russh::client::Handle<HostKeyHandler>,
        username: &str,
        attempt: AuthAttempt<'_>,
    ) -> Result<(), FsError> {
        let result = match attempt {
            AuthAttempt::None => self.runtime.block_on(async {
                tokio::time::timeout(
                    self.config.op_timeout,
                    session.authenticate_none(username.to_string()),
                )
                .await
            }),
            AuthAttempt::Password(password) => self.runtime.block_on(async {
                tokio::time::timeout(
                    self.config.op_timeout,
                    session.authenticate_password(username.to_string(), password.to_string()),
                )
                .await
            }),
            AuthAttempt::Key { path, passphrase } => {
                let key: russh::keys::PrivateKey = russh::keys::load_secret_key(path, passphrase)
                    .map_err(|e| {
                        FsError::with_message(FsErrorKind::AuthFailed, e.to_string())
                    })?;
                let key = russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key), None);
                self.runtime.block_on(async {
                    tokio::time::timeout(
                        self.config.op_timeout,
                        session.authenticate_publickey(username.to_string(), key),
                    )
                    .await
                })
            }
        };
        let auth = result
            .map_err(|_| FsError::with_message(FsErrorKind::Timeout, "SSH auth timed out"))?
            .map_err(map_russh)?;
        if auth.success() {
            Ok(())
        } else {
            Err(FsError::with_message(
                FsErrorKind::AuthFailed,
                "SSH authentication failed",
            ))
        }
    }

    fn open_raw(
        &self,
        handle: &mut russh::client::Handle<HostKeyHandler>,
    ) -> Result<RawSftpSession, FsError> {
        let timeout = self.config.op_timeout;
        let channel = self
            .runtime
            .block_on(async { tokio::time::timeout(timeout, handle.channel_open_session()).await })
            .map_err(|_| FsError::with_message(FsErrorKind::Timeout, "SSH channel timed out"))?
            .map_err(map_russh)?;
        self.runtime
            .block_on(async {
                tokio::time::timeout(timeout, channel.request_subsystem(true, "sftp")).await
            })
            .map_err(|_| FsError::with_message(FsErrorKind::Timeout, "SFTP subsystem timed out"))?
            .map_err(map_russh)?;
        let (raw, version) = self
            .runtime
            .block_on(async {
                let raw = RawSftpSession::new(channel.into_stream());
                let version = raw.init().await?;
                Ok::<_, russh_sftp::client::error::Error>((raw, version))
            })
            .map_err(map_sftp)?;
        if self.config.sftp_posix_rename.is_none()
            && !version.extensions.contains_key(POSIX_RENAME)
        {
            return Err(FsError::with_message(
                FsErrorKind::NotSupported,
                "posix-rename@openssh.com is not advertised",
            ));
        }
        Ok(raw)
    }

    /// Run one operation with the caller's deadline and cancel flag.
    fn run<T, F>(&self, cx: &OpCtx<'_>, fut: F) -> Result<T, FsError>
    where
        F: Future<Output = Result<T, FsError>>,
    {
        run_fut(&self.runtime, self.config.op_timeout, cx, fut)
    }

    /// Run `f` against the session, retrying an idempotent operation once if
    /// the cached session died.  The session `Arc` is cloned and the mutex is
    /// released before `f` runs, so a slow call never blocks other calls.
    fn with_session<T, F>(&self, cx: &OpCtx<'_>, idempotent: bool, mut f: F) -> Result<T, FsError>
    where
        F: FnMut(&Arc<Conn>) -> Result<T, FsError>,
    {
        let mut retried = false;
        loop {
            cx.check()?;
            self.ensure(cx)?;
            let conn = self.session.lock().unwrap().clone();
            let Some(conn) = conn else {
                // Another thread dropped the session between `ensure` and the
                // clone (a transport failure elsewhere, or the idle close of
                // round-3 item 4).  `f` has not run, so nothing was sent:
                // reconnecting is safe for every call, idempotent or not.
                if !retried {
                    retried = true;
                    continue;
                }
                return Err(FsError::with_message(
                    FsErrorKind::Disconnected,
                    "SFTP session is gone",
                ));
            };
            match f(&conn) {
                Ok(v) => {
                    *self.last_used.lock().unwrap() = Instant::now();
                    self.settle_leftovers(&conn);
                    return Ok(v);
                }
                Err(e) => {
                    // A failing call must not look "recently used": otherwise
                    // eviction never fires for a dead endpoint.
                    if session_lost(&e) {
                        drop_session_if_current(&self.session, &conn);
                        if idempotent && !retried {
                            retried = true;
                            continue;
                        }
                    }
                    return Err(e);
                }
            }
        }
    }

    fn path(p: &BPath) -> Result<String, FsError> {
        let raw = p.to_bytes();
        String::from_utf8(raw)
            .map_err(|_| FsError::at(FsErrorKind::InvalidName, Some(p.clone()))
                .message("SFTP paths must be valid UTF-8"))
    }

    fn stat_attrs(attrs: &FileAttributes, kind: FileKind, key: Option<FileKey>) -> Stat {
        Stat {
            kind,
            size: attrs.size.unwrap_or(0),
            blocks: None,
            mode: attrs.permissions,
            uid: attrs.uid,
            gid: attrs.gid,
            mtime_ns: attrs.mtime.map(|s| s as i64 * 1_000_000_000),
            atime_ns: attrs.atime.map(|s| s as i64 * 1_000_000_000),
            btime_ns: None,
            ctime_ns: None,
            key,
            nlink: None,
            flags: fs_types::StatFlags::empty(),
            selinux: None,
            mime_hint: None,
        }
    }

    fn kind_of(attrs: &FileAttributes) -> FileKind {
        use russh_sftp::protocol::FileType;
        match attrs.file_type() {
            FileType::Dir => FileKind::Dir,
            FileType::File => FileKind::File,
            FileType::Symlink => FileKind::Symlink,
            FileType::Other => FileKind::Unknown,
        }
    }

    /// `posix-rename@openssh.com`, when the connection has it: `None` when it
    /// does not, else the server's answer.
    fn posix_rename(&self, cx: &OpCtx<'_>, conn: &Conn, from: &str, to: &str) -> Option<Result<(), FsError>> {
        if !conn.posix_rename {
            return None;
        }
        let raw = conn.posix.as_ref()?;
        let answer = self.run(cx, async {
            raw.extended(POSIX_RENAME, extended_paths(from, to)).await.map_err(map_sftp)
        });
        Some(match answer {
            Err(e) => Err(e),
            Ok(russh_sftp::protocol::Packet::Status(s)) if s.status_code == StatusCode::Ok => Ok(()),
            Ok(russh_sftp::protocol::Packet::Status(s)) => {
                Err(map_sftp(russh_sftp::client::error::Error::Status(s)))
            }
            Ok(_) => Err(FsError::with_message(
                FsErrorKind::Protocol("posix-rename returned an unexpected packet".into()),
                "SFTP rename",
            )),
        })
    }

    /// Round-3 item 1: whether `from` -> `to` renames one entry to a case
    /// variant of its own name that the server's storage resolves to the
    /// **same** file (case-insensitive storage), so the existence check that
    /// guards a no-replace rename must not refuse it.
    ///
    /// All of these must hold, else it is not a case-only rename and the
    /// caller's normal rules apply (a genuinely different `to` stays refused):
    /// same folder; names equal ignoring case; `lstat` of both names gives the
    /// same type, size, mtime, owner and mode; and the folder's listing holds
    /// the old spelling exactly and the new one not at all.  The listing is
    /// what separates a second file `A` on case-sensitive storage (listed)
    /// from the old entry seen through a case-insensitive lookup (not listed).
    fn is_case_only_alias(&self, cx: &OpCtx<'_>, conn: &Conn, from: &str, to: &str) -> Result<bool, FsError> {
        let (Some((da, na)), Some((db, nb))) = (from.rsplit_once('/'), to.rsplit_once('/')) else {
            return Ok(false);
        };
        if da != db || !fs_backend::caseren::is_case_variant(na.as_bytes(), nb.as_bytes()) {
            return Ok(false);
        }
        let sa = self.run(cx, async { conn.sftp.symlink_metadata(from.to_string()).await.map_err(map_sftp) })?;
        let sb = match self.run(cx, async { conn.sftp.symlink_metadata(to.to_string()).await.map_err(map_sftp) }) {
            Ok(st) => st,
            Err(e) if e.is_not_found() => return Ok(false),
            Err(e) => return Err(e),
        };
        if !same_entry_attrs(&sa, &sb) {
            return Ok(false);
        }
        let names = self.dir_names(cx, conn, if da.is_empty() { "/" } else { da })?;
        Ok(names.iter().any(|n| n == na) && !names.iter().any(|n| n == nb))
    }

    fn dir_names(&self, cx: &OpCtx<'_>, conn: &Conn, dir: &str) -> Result<Vec<String>, FsError> {
        let rd = self.run(cx, async { conn.sftp.read_dir(dir.to_string()).await.map_err(map_sftp) })?;
        Ok(rd.map(|e| e.file_name()).collect())
    }

    /// Rename that may replace `to`, without a moment where the old target is
    /// gone and without ever deleting a target for an unrelated failure.
    fn replace(&self, cx: &OpCtx<'_>, conn: &Conn, from: String, to: String) -> Result<(), FsError> {
        if let Some(r) = self.posix_rename(cx, conn, &from, &to) {
            return r;
        }
        // Plain SFTP v3 rename: some servers replace, some refuse.
        match self.run(cx, async {
            conn.sftp.rename(from.clone(), to.clone()).await.map_err(map_sftp)
        }) {
            Ok(()) => return Ok(()),
            Err(e) => {
                // Only an "already exists" style refusal may take the slow
                // path.  A permission error, a missing source or anything else
                // is reported without touching the target.
                if !matches!(e.kind, FsErrorKind::Protocol(_) | FsErrorKind::Exists) {
                    return Err(e);
                }
                let target_exists = self.run(cx, async {
                    conn.sftp.try_exists(to.clone()).await.map_err(map_sftp)
                })?;
                if !target_exists {
                    return Err(e);
                }
            }
        }

        // Move the old target aside, publish the new one, then drop the
        // backup; restore the backup if the publish fails.
        let backup = backup_name(&to)?;
        let rename = |a: &str, b: &str| -> Result<(), FsError> {
            self.run(cx, async {
                conn.sftp
                    .rename(a.to_string(), b.to_string())
                    .await
                    .map_err(map_sftp)
            })
        };
        let rename_cleanup = |a: &str, b: &str| -> Result<(), FsError> {
            self.run_cleanup(async {
                conn.sftp
                    .rename(a.to_string(), b.to_string())
                    .await
                    .map_err(map_sftp)
            })
            .ok_or_else(FsError::interrupted)
        };
        let remove_cleanup = |p: &str| -> Result<(), FsError> {
            self.run_cleanup(async {
                conn.sftp.remove_file(p.to_string()).await.map_err(map_sftp)
            })
            .ok_or_else(FsError::interrupted)
        };
        // While the target is between its two renames no settle may act on
        // it (an older backup of it would be restored into the gap).
        let busy = self.leftovers.busy(&[&to, &backup]);
        let (result, left) = fallback_replace(&from, &to, &backup, rename, rename_cleanup, remove_cleanup);
        drop(busy);
        if let Some(superseded) = left {
            self.leftovers.note(Leftover { file: backup, target: to, kind: LeftoverKind::Backup { superseded } });
        }
        result
    }

    /// Round-3 item 5: resolve what an interrupted fallback replace or case
    /// rename left behind, on a session that just served a call.  Runs with
    /// its own cancel token (the user's cancel must not stop a restore).  The
    /// rules are [`crate::leftovers`]'s.
    fn settle_leftovers(&self, conn: &Conn) {
        if self.leftovers.is_empty() {
            return;
        }
        struct Io<'a> {
            b: &'a SftpBackend,
            conn: &'a Conn,
        }
        impl SettleIo for Io<'_> {
            fn exists(&mut self, p: &str) -> Option<bool> {
                let sftp = &self.conn.sftp;
                self.b.run_cleanup(async { sftp.try_exists(p.to_string()).await.map_err(map_sftp) })
            }
            fn rename(&mut self, a: &str, b: &str) -> bool {
                // Checked missing just before; posix-rename would replace, so
                // the plain (link-based on OpenSSH) rename is used.
                let sftp = &self.conn.sftp;
                self.b
                    .run_cleanup(async { sftp.rename(a.to_string(), b.to_string()).await.map_err(map_sftp) })
                    .is_some()
            }
            fn remove(&mut self, p: &str) -> bool {
                let sftp = &self.conn.sftp;
                self.b.run_cleanup(async { sftp.remove_file(p.to_string()).await.map_err(map_sftp) }).is_some()
            }
        }
        self.leftovers.settle(&mut Io { b: self, conn });
    }

    /// Test hook: record a leftover backup as an interrupted fallback replace
    /// would (the drop itself cannot be produced on demand against a real
    /// server).
    #[doc(hidden)]
    pub fn note_backup_leftover_for_test(&self, backup: &str, target: &str, superseded: bool) {
        self.leftovers.note(Leftover {
            file: backup.to_string(),
            target: target.to_string(),
            kind: LeftoverKind::Backup { superseded },
        });
    }

    /// The leftovers still waiting to be settled (tests, diagnostics).
    pub fn pending_backups(&self) -> Vec<String> {
        self.leftovers.pending()
    }

    /// Leftover files a settle kept on the server on purpose because neither
    /// restoring nor deleting them was provably right (tests, diagnostics).
    pub fn kept_leftovers(&self) -> Vec<String> {
        self.leftovers.kept()
    }

    /// Run cleanup work with a fresh token and deadline.
    fn run_cleanup<T, F>(&self, fut: F) -> Option<T>
    where
        F: Future<Output = Result<T, FsError>>,
    {
        let token = CancelToken::new();
        let cx = OpCtx::new(&token);
        self.run(&cx, fut).ok()
    }
}

/// Whether two `lstat` answers describe the same entry, as far as SFTP v3
/// lets a client tell: same type, size, mtime, owner and mode, every one of
/// them present (a server that leaves one out proves nothing).
fn same_entry_attrs(a: &FileAttributes, b: &FileAttributes) -> bool {
    fn both<T: PartialEq>(x: Option<T>, y: Option<T>) -> bool {
        matches!((x, y), (Some(x), Some(y)) if x == y)
    }
    both(a.size, b.size)
        && both(a.mtime, b.mtime)
        && both(a.uid, b.uid)
        && both(a.gid, b.gid)
        && both(a.permissions, b.permissions)
}

/// `caseren`'s operations in one SFTP folder.
struct SftpCaseOps<'a> {
    backend: &'a SftpBackend,
    cx: &'a OpCtx<'a>,
    conn: &'a Conn,
    dir: String,
}

impl SftpCaseOps<'_> {
    fn full(&self, name: &[u8]) -> Result<String, FsError> {
        let name = std::str::from_utf8(name).map_err(|_| FsError::new(FsErrorKind::InvalidName))?;
        Ok(if self.dir == "/" { format!("/{name}") } else { format!("{}/{name}", self.dir) })
    }
}

impl fs_backend::caseren::CaseRenameOps for SftpCaseOps<'_> {
    type Error = FsError;

    fn rename(&mut self, from: &[u8], to: &[u8]) -> Result<(), FsError> {
        let (a, b) = (self.full(from)?, self.full(to)?);
        // posix-rename is rename(2) on the server, which changes the case of
        // an entry on case-insensitive storage; plain SFTP rename is
        // link + unlink on OpenSSH and refuses (the caller then goes through
        // the temp name).
        if let Some(r) = self.backend.posix_rename(self.cx, self.conn, &a, &b) {
            return r;
        }
        self.backend.run(self.cx, async { self.conn.sftp.rename(a.clone(), b.clone()).await.map_err(map_sftp) })
    }

    fn rename_noreplace(&mut self, from: &[u8], to: &[u8]) -> Result<(), FsError> {
        let (a, b) = (self.full(from)?, self.full(to)?);
        // Some servers' plain rename replaces: check first.  The names here
        // are a fresh temp and the old spelling, which nobody else creates.
        if self.backend.run(self.cx, async { self.conn.sftp.try_exists(b.clone()).await.map_err(map_sftp) })? {
            return Err(FsError::new(FsErrorKind::Exists));
        }
        self.backend.run(self.cx, async { self.conn.sftp.rename(a.clone(), b.clone()).await.map_err(map_sftp) })
    }

    fn has_exact(&mut self, name: &[u8]) -> Result<bool, FsError> {
        let names = self.backend.dir_names(self.cx, self.conn, &self.dir)?;
        Ok(names.iter().any(|n| n.as_bytes() == name))
    }
}

/// `posix-rename@openssh.com`: two SSH strings (`u32` length + bytes).
const POSIX_RENAME: &str = "posix-rename@openssh.com";

fn extended_paths(a: &str, b: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + a.len() + b.len());
    for part in [a, b] {
        out.extend_from_slice(&(part.len() as u32).to_be_bytes());
        out.extend_from_slice(part.as_bytes());
    }
    out
}

/// A hidden backup name next to `to`.
fn backup_name(to: &str) -> Result<String, FsError> {
    let name = String::from_utf8(fs_backend::transfer::temp_name())
        .map_err(|_| FsError::new(FsErrorKind::InvalidName))?;
    let name = name.replace(".blazer-tmp-", ".blazer-bak-");
    Ok(match to.rsplit_once('/') {
        Some((dir, _)) if !dir.is_empty() => format!("{dir}/{name}"),
        _ => name,
    })
}

/// Publish `from` as `to` without `posix-rename`: move the old target to
/// `backup`, publish, then drop the backup; restore the backup when the
/// publish fails.
///
/// If the connection dies before the last step, the backup stays on the
/// server; the second value says so: `Some(true)` = the publish succeeded
/// and only the drop failed (the backup is the superseded old version),
/// `Some(false)` = the restore failed (the backup may be the only copy).
/// This function never deletes a backup whose restore it could not confirm;
/// [`SftpBackend::settle_leftovers`] resolves the leftover later.
fn fallback_replace<R, C, D>(
    from: &str,
    to: &str,
    backup: &str,
    mut rename: R,
    mut rename_cleanup: C,
    mut remove_cleanup: D,
) -> (Result<(), FsError>, Option<bool>)
where
    R: FnMut(&str, &str) -> Result<(), FsError>,
    C: FnMut(&str, &str) -> Result<(), FsError>,
    D: FnMut(&str) -> Result<(), FsError>,
{
    if let Err(e) = rename(to, backup) {
        return (Err(e), None);
    }
    match rename(from, to) {
        Ok(()) => {
            // A leftover backup is not data loss; the rename succeeded.
            let left = remove_cleanup(backup).is_err().then_some(true);
            (Ok(()), left)
        }
        Err(e) => {
            // Restoring must not be aborted by the cancel that caused the
            // failure, or the old target would be lost.
            let left = rename_cleanup(backup, to).is_err().then_some(false);
            (Err(e), left)
        }
    }
}

fn host_key_error(state: &Mutex<HostKeyState>) -> Option<FsError> {
    let st = state.lock().unwrap();
    let offered = st.offered.as_ref()?;
    if st.changed {
        return Some(FsError::new(FsErrorKind::HostKeyChanged {
            fingerprint: offered.fingerprint.clone(),
        }));
    }
    if !st.accepted {
        return Some(FsError::new(FsErrorKind::HostKeyUnknown {
            fingerprint: offered.fingerprint.clone(),
        }));
    }
    None
}

/// Append one `host keytype base64` line and fsync the file.
///
/// `russh::keys::known_hosts::learn_known_hosts_path` does the same write but
/// does not fsync, and writes a stray blank line into an empty file; this is
/// the equivalent with both fixed.
/// R19-8: one known_hosts update at a time in this process, held across the
/// whole read-modify-write, so two places accepting keys at the same moment
/// cannot lose each other's line.
static KNOWN_HOSTS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn known_hosts_lock() -> std::sync::MutexGuard<'static, ()> {
    KNOWN_HOSTS_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Caller holds `known_hosts_lock()`.
fn write_known_hosts_atomic(path: &Path, text: &[u8]) -> Result<(), FsError> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| FsError::from_io(&e, None))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = parent.join(format!(
        ".{}.tmp-{}-{}",
        name,
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let result = (|| -> Result<(), FsError> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| FsError::from_io(&e, None))?;
        f.write_all(text).map_err(|e| FsError::from_io(&e, None))?;
        f.sync_all().map_err(|e| FsError::from_io(&e, None))?;
        drop(f);
        std::fs::rename(&tmp, path).map_err(|e| FsError::from_io(&e, None))?;
        // Persist the directory entry too.
        if let Ok(d) = std::fs::File::open(parent) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn append_known_hosts(
    path: &Path,
    host: &str,
    port: u16,
    key: &PublicKey,
) -> Result<(), FsError> {
    let openssh = key.to_openssh().map_err(|e| {
        FsError::with_message(FsErrorKind::Protocol(e.to_string()), "host key encoding")
    })?;
    let _guard = known_hosts_lock();
    let mut text = match std::fs::read(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(FsError::from_io(&e, None)),
    };
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&known_hosts::host_port(host, port));
    text.push(' ');
    text.push_str(&openssh);
    text.push('\n');
    write_known_hosts_atomic(path, text.as_bytes())
}

fn replace_known_hosts(
    path: &Path,
    host: &str,
    port: u16,
    key: &PublicKey,
) -> Result<(), FsError> {
    let _guard = known_hosts_lock();
    let old = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(FsError::from_io(&e, None)),
    };
    let openssh = key.to_openssh().map_err(|e| {
        FsError::with_message(FsErrorKind::Protocol(e.to_string()), "host key encoding")
    })?;
    let mut text = known_hosts::remove_host(&old, host, port);
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&known_hosts::host_port(host, port));
    text.push(' ');
    text.push_str(&openssh);
    text.push('\n');
    write_known_hosts_atomic(path, text.as_bytes())
}

fn run_fut<T, F>(
    rt: &tokio::runtime::Runtime,
    op_timeout: Duration,
    cx: &OpCtx<'_>,
    fut: F,
) -> Result<T, FsError>
where
    F: Future<Output = Result<T, FsError>>,
{
    let own = Instant::now() + op_timeout;
    let deadline = match cx.deadline {
        Some(d) if d < own => d,
        _ => own,
    };
    rt.block_on(async {
        tokio::select! {
            r = tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), fut) => {
                match r {
                    Ok(v) => v,
                    Err(_) => Err(FsError::new(FsErrorKind::Timeout)),
                }
            }
            _ = cancel_watch(cx.cancel) => Err(FsError::interrupted()),
        }
    })
}

async fn cancel_watch(cancel: &CancelToken) {
    while !cancel.is_cancelled() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

impl Backend for SftpBackend {
    fn caps(&self, _at: &BPath) -> Caps {
        Caps::SYMLINKS
            | Caps::POSIX_MODE
            | Caps::OWNERSHIP
            | Caps::SET_MTIME
            | Caps::SET_ATIME
            | Caps::RANDOM_READ
            | Caps::RANDOM_WRITE
            | Caps::RENAME_REPLACES
            | Caps::RENAME_NOREPLACE
            | Caps::SEEKABLE
    }

    fn stat(&self, p: &BPath, follow: bool, cx: &OpCtx<'_>) -> Result<Stat, FsError> {
        let path = Self::path(p)?;
        self.with_session(cx, true, |conn| {
            let sftp = &conn.sftp;
            let fut = async {
                let attrs = if follow {
                    sftp.metadata(path.clone()).await
                } else {
                    sftp.symlink_metadata(path.clone()).await
                }
                .map_err(map_sftp)?;
                Ok(Self::stat_attrs(&attrs, Self::kind_of(&attrs), None))
            };
            self.run(cx, fut)
        })
    }

    fn list(
        &self,
        dir: &BPath,
        cx: &OpCtx<'_>,
        sink: &mut dyn FnMut(DirEntry) -> std::ops::ControlFlow<()>,
    ) -> Result<(), FsError> {
        let path = Self::path(dir)?;
        self.with_session(cx, true, |conn| {
            let sftp = &conn.sftp;
            let entries = self.run(cx, async { sftp.read_dir(path.clone()).await.map_err(map_sftp) })?;
            for entry in entries {
                cx.check()?;
                let name = entry.file_name();
                let attrs = entry.metadata();
                let kind = Self::kind_of(&attrs);
                let mut de = DirEntry::new(
                    name.clone().into_bytes(),
                    Self::stat_attrs(&attrs, kind, None),
                );
                if kind == FileKind::Symlink {
                    let full = dir.join(name.as_bytes()).ok();
                    if let Some(full) = full {
                        if let Ok(fp) = Self::path(&full) {
                            let link = self.run(cx, async {
                                sftp.read_link(fp.clone()).await.map_err(map_sftp)
                            });
                            if let Ok(target) = link {
                                de.link_target = Some(target.into_bytes());
                            }
                            let target = self.run(cx, async {
                                sftp.metadata(fp).await.map_err(map_sftp)
                            });
                            if let Ok(t) = target {
                                de.target_stat =
                                    Some(Self::stat_attrs(&t, Self::kind_of(&t), None));
                            }
                        }
                    }
                }
                if sink(de).is_break() {
                    break;
                }
            }
            Ok(())
        })
    }

    fn read_link(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Vec<u8>, FsError> {
        let path = Self::path(p)?;
        self.with_session(cx, true, |conn| {
            let r = self.run(cx, async {
                conn.sftp.read_link(path.clone()).await.map_err(map_sftp)
            })?;
            Ok(r.into_bytes())
        })
    }

    fn open_read(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Box<dyn ReadHandle>, FsError> {
        let path = Self::path(p)?;
        self.retire_worn_session();
        self.with_session(cx, true, |conn| {
            let sftp = &conn.sftp;
            let file = self.run(cx, async {
                sftp.open_with_flags(path.clone(), OpenFlags::READ)
                    .await
                    .map_err(map_sftp)
            })?;
            let size = self.run(cx, async { file.metadata().await.map_err(map_sftp) })?;
            Ok(Box::new(SftpRead {
                rt: Arc::clone(&self.runtime),
                session: Arc::clone(&self.session),
                conn: Arc::clone(conn),
                file: Some(file),
                size: size.size.unwrap_or(0),
                pos: 0,
                op_timeout: self.config.op_timeout,
                cancel: cx.cancel.clone(),
                deadline: cx.deadline,
            }) as Box<dyn ReadHandle>)
        })
    }

    fn open_write(
        &self,
        p: &BPath,
        o: WriteOpts,
        cx: &OpCtx<'_>,
    ) -> Result<Box<dyn WriteHandle>, FsError> {
        let path = Self::path(p)?;
        self.retire_worn_session();
        let mut flags = OpenFlags::WRITE;
        match o.create {
            fs_backend::Create::Never => {}
            fs_backend::Create::IfMissing => flags |= OpenFlags::CREATE,
            fs_backend::Create::Exclusive => flags |= OpenFlags::CREATE | OpenFlags::EXCLUDE,
        }
        if o.truncate {
            flags |= OpenFlags::TRUNCATE;
        }
        // Round-3 item 7: append.  SSH_FXF_APPEND makes OpenSSH open with
        // O_APPEND, but the protocol addresses every WRITE by offset and
        // russh-sftp's cursor starts at 0, so a server that ignores the flag
        // would overwrite the start of the file.  The cursor is therefore also
        // moved to the size the open handle reports: both kinds of server
        // append.  A server that does not report the size is refused rather
        // than guessed at.
        //
        // Limit: on a server that IGNORES `APPEND`, the end is read once at
        // open and every write goes to an explicit offset from there, so two
        // writers appending to the same file at the same time (two handles,
        // two apps, two devices) write to the same offsets and overwrite each
        // other's data.  Only a server honouring `APPEND` (OpenSSH:
        // O_APPEND) makes concurrent appends safe.
        if o.append {
            flags |= OpenFlags::APPEND;
        }
        self.with_session(cx, false, |conn| {
            let mut file = self.run(cx, async {
                conn.sftp
                    .open_with_flags(path.clone(), flags)
                    .await
                    .map_err(map_sftp)
            })?;
            if o.append {
                let end = self
                    .run(cx, async { file.metadata().await.map_err(map_sftp) })?
                    .size
                    .ok_or_else(|| {
                        FsError::at(FsErrorKind::NotSupported, Some(p.clone()))
                            .message("the SFTP server does not report the file size needed to append")
                    })?;
                self.run(cx, async {
                    file.seek(std::io::SeekFrom::Start(end))
                        .await
                        .map_err(|e| FsError::from_io(&e, Some(p.clone())))
                })?;
            }
            Ok(Box::new(SftpWrite {
                rt: Arc::clone(&self.runtime),
                session: Arc::clone(&self.session),
                conn: Arc::clone(conn),
                file: Some(file),
                op_timeout: self.config.op_timeout,
                cancel: cx.cancel.clone(),
                deadline: cx.deadline,
            }) as Box<dyn WriteHandle>)
        })
    }

    fn mkdir(&self, p: &BPath, _mode: Option<u32>, cx: &OpCtx<'_>) -> Result<(), FsError> {
        let path = Self::path(p)?;
        self.with_session(cx, false, |conn| {
            self.run(cx, async {
                conn.sftp.create_dir(path.clone()).await.map_err(map_sftp)
            })
        })
    }

    fn remove(&self, p: &BPath, is_dir: bool, cx: &OpCtx<'_>) -> Result<(), FsError> {
        let path = Self::path(p)?;
        self.with_session(cx, false, |conn| {
            if is_dir {
                self.run(cx, async {
                    conn.sftp.remove_dir(path.clone()).await.map_err(map_sftp)
                })
            } else {
                self.run(cx, async {
                    conn.sftp.remove_file(path.clone()).await.map_err(map_sftp)
                })
            }
        })
    }

    fn rename(
        &self,
        from: &BPath,
        to: &BPath,
        f: RenameFlags,
        cx: &OpCtx<'_>,
    ) -> Result<(), FsError> {
        let a = Self::path(from)?;
        let b = Self::path(to)?;
        self.with_session(cx, false, |conn| {
            if self.is_case_only_alias(cx, conn, &a, &b)? {
                // Round-3 item 1: `a` -> `A` on case-insensitive storage.
                // Replacing the entry with itself replaces nothing, so both
                // flags take this path.
                let (dir, na) = a.rsplit_once('/').unwrap_or(("", a.as_str()));
                let nb = b.rsplit_once('/').map(|(_, n)| n).unwrap_or(b.as_str());
                let mut ops = SftpCaseOps {
                    backend: self,
                    cx,
                    conn,
                    dir: if dir.is_empty() { "/".to_string() } else { dir.to_string() },
                };
                // The temp carries the original name (see `caseren`).  While
                // the rename runs no settle may act on these names; if it
                // fails in any way the temp is recorded, so a temp a dropped
                // link stranded (or whose step reply was lost) goes back
                // under the ORIGINAL name once neither spelling exists.
                let tmp = fs_backend::caseren::case_temp_name(na.as_bytes());
                let tmp_full = ops.full(&tmp)?;
                let busy = self.leftovers.busy(&[&a, &b, &tmp_full]);
                let r = fs_backend::caseren::case_only_rename(&mut ops, na.as_bytes(), nb.as_bytes(), &tmp);
                drop(busy);
                if r.is_err() {
                    self.leftovers.note(Leftover {
                        file: tmp_full,
                        target: b.clone(),
                        kind: LeftoverKind::CaseTemp { old: a.clone() },
                    });
                }
                return r
                    .map_err(|e| {
                        use fs_backend::caseren::CaseRenameError as E;
                        match e {
                            E::Failed(e) => e,
                            E::StrandedAs { tmp, error } => FsError::at(error.kind, Some(to.clone()))
                                .message(format!(
                                    "case-only rename failed half way; the file is kept as {}",
                                    String::from_utf8_lossy(&tmp)
                                )),
                            E::StorageKeptOldName => FsError::at(FsErrorKind::NotSupported, Some(to.clone()))
                                .message("the server keeps the old letter case of the name"),
                        }
                    });
            }
            if f.no_replace {
                let exists = self.run(cx, async {
                    conn.sftp.try_exists(b.clone()).await.map_err(map_sftp)
                })?;
                if exists {
                    return Err(FsError::at(FsErrorKind::Exists, Some(to.clone())));
                }
                return self.run(cx, async {
                    conn.sftp.rename(a.clone(), b.clone()).await.map_err(map_sftp)
                });
            }
            self.replace(cx, conn, a.clone(), b.clone())
        })
    }

    fn copy_native(
        &self,
        _from: &BPath,
        _to: &BPath,
        _o: &CopyOpts,
        _cx: &OpCtx<'_>,
        _prog: &mut dyn FnMut(u64),
    ) -> Result<NativeCopy, FsError> {
        Ok(NativeCopy::Unsupported)
    }

    /// 2026-12-25: the file's bytes through the host's `blazer-fastd` when it
    /// answers the knock (TLS straight to it, home network first); listing,
    /// rename, metadata stay on SFTP.
    fn fast_fetch(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Option<Box<dyn fs_backend::FastIncoming>>, FsError> {
        let Some(client) = self.fast_client() else { return Ok(None) };
        let path = Self::path(p)?;
        let r = client.fetch(&path, 0, cx.cancel, cx.deadline);
        Ok(self.fast_result("fetch", &path, r)?.map(|v| Box::new(v) as Box<dyn fs_backend::FastIncoming>))
    }

    fn fast_store(&self, p: &BPath, size: u64, cx: &OpCtx<'_>) -> Result<Option<Box<dyn fs_backend::FastOutgoing>>, FsError> {
        let Some(client) = self.fast_client() else { return Ok(None) };
        let path = Self::path(p)?;
        let r = client.store(&path, size, cx.cancel, cx.deadline);
        Ok(self.fast_result("send", &path, r)?.map(|v| Box::new(v) as Box<dyn fs_backend::FastOutgoing>))
    }

    fn set_attrs(
        &self,
        p: &BPath,
        a: &SetAttrs,
        _follow: bool,
        cx: &OpCtx<'_>,
    ) -> Result<(), FsError> {
        let path = Self::path(p)?;
        self.with_session(cx, false, |conn| {
            let mut attrs = FileAttributes::default();
            if let Some(t) = a.mtime {
                attrs.mtime = Some(t.sec.clamp(0, u32::MAX as i64) as u32);
            }
            if let Some(t) = a.atime {
                attrs.atime = Some(t.sec.clamp(0, u32::MAX as i64) as u32);
            }
            if let Some(mode) = a.mode {
                attrs.permissions = Some(mode & 0o7777);
            }
            if let Some(uid) = a.uid {
                attrs.uid = Some(uid);
            }
            if let Some(gid) = a.gid {
                attrs.gid = Some(gid);
            }
            self.run(cx, async {
                conn.sftp.set_metadata(path.clone(), attrs).await.map_err(map_sftp)
            })
        })
    }

    fn symlink(&self, target: &[u8], link: &BPath, cx: &OpCtx<'_>) -> Result<(), FsError> {
        let t = String::from_utf8(target.to_vec()).map_err(|_| {
            FsError::at(FsErrorKind::InvalidName, Some(link.clone()))
                .message("SFTP symlink targets must be valid UTF-8")
        })?;
        let l = Self::path(link)?;
        self.with_session(cx, false, |conn| {
            // russh-sftp follows OpenSSH's argument order: (target, link).
            self.run(cx, async {
                conn.sftp
                    .symlink(t.clone(), l.clone())
                    .await
                    .map_err(map_sftp)
            })
        })
    }

    fn statfs(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<FsInfo, FsError> {
        let path = Self::path(p)?;
        self.with_session(cx, true, |conn| {
            let info = self.run(cx, async {
                conn.sftp.fs_info(path.clone()).await.map_err(map_sftp)
            })?;
            match info {
                Some(v) => Ok(FsInfo {
                    block_size: v.fragment_size.max(1),
                    total_bytes: v.blocks.saturating_mul(v.fragment_size),
                    free_bytes: v.blocks_free.saturating_mul(v.fragment_size),
                    available_bytes: v.blocks_avail.saturating_mul(v.fragment_size),
                    total_inodes: v.inodes,
                    free_inodes: v.inodes_free,
                    read_only: false,
                }),
                None => Err(FsError::not_supported()),
            }
        })
    }

    fn watch(&self, _dir: &BPath, _sink: WatchSink) -> Result<Box<dyn WatchGuard>, FsError> {
        Err(FsError::not_supported())
    }

    fn last_used(&self) -> Option<Instant> {
        Some(*self.last_used.lock().unwrap())
    }

    fn close_idle_session(&self, idle_for: Duration) -> bool {
        self.close_if_idle(idle_for)
    }
}

/// The exact marker a cancelled handle returns instead of
/// `ErrorKind::Interrupted`: `std::io::Write::write_all` silently retries
/// `Interrupted` forever, which is how a cancelled upload on a silent link used
/// to burn a core (H1).  `io_to_fs` maps it back to `FsErrorKind::Interrupted`.
const CANCEL_MARKER: &str = "blazer-cancelled";

fn cancelled_io() -> std::io::Error {
    std::io::Error::other(CANCEL_MARKER)
}

fn is_cancelled_io(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::Other && e.to_string() == CANCEL_MARKER
}

/// Chunk I/O for an open handle: same deadline + cancel rules as a backend
/// call, so a cancel is seen within the 50 ms poll interval instead of after
/// one 30 s timeout.
fn run_chunk<T, F>(
    rt: &tokio::runtime::Runtime,
    op_timeout: Duration,
    cancel: &CancelToken,
    deadline: Option<Instant>,
    fut: F,
) -> std::io::Result<T>
where
    F: Future<Output = std::io::Result<T>>,
{
    let own = Instant::now() + op_timeout;
    let deadline = match deadline {
        Some(d) if d < own => d,
        _ => own,
    };
    rt.block_on(async {
        tokio::select! {
            r = tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), fut) => {
                match r {
                    Ok(v) => v,
                    Err(_) => Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "SFTP operation timed out",
                    )),
                }
            }
            _ = cancel_watch(cancel) => Err(cancelled_io()),
        }
    })
}

/// A failed chunk leaves pipelined requests whose acknowledgements will never
/// arrive (russh-sftp does not fail them when the stream closes), so the
/// session must not be used again: cancel and transport errors drop it.
fn abort_handle(file: &mut Option<russh_sftp::client::fs::File>, slot: &SharedSession, conn: &Arc<Conn>) {
    *file = None;
    drop_session_if_current(slot, conn);
}

struct SftpRead {
    rt: Arc<tokio::runtime::Runtime>,
    session: SharedSession,
    conn: Arc<Conn>,
    file: Option<russh_sftp::client::fs::File>,
    size: u64,
    pos: u64,
    op_timeout: Duration,
    cancel: CancelToken,
    deadline: Option<Instant>,
}

impl SftpRead {
    fn read_at_inner(&mut self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        let Some(file) = self.file.as_mut() else {
            return Err(std::io::Error::other("closed"));
        };
        let r = run_chunk(
            &self.rt,
            self.op_timeout,
            &self.cancel,
            self.deadline,
            async {
                file.seek(std::io::SeekFrom::Start(offset)).await?;
                file.read(buf).await
            },
        );
        match &r {
            Ok(n) => {
                self.conn.moved.fetch_add(*n as u64, std::sync::atomic::Ordering::Relaxed);
            }
            Err(_) => abort_handle(&mut self.file, &self.session, &self.conn),
        }
        r
    }
}

impl std::io::Read for SftpRead {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.size {
            return Ok(0);
        }
        let n = self.read_at_inner(self.pos, buf)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl ReadHandle for SftpRead {
    fn size(&self) -> Option<u64> {
        Some(self.size)
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        self.read_at_inner(offset, buf)
    }
}

struct SftpWrite {
    rt: Arc<tokio::runtime::Runtime>,
    session: SharedSession,
    conn: Arc<Conn>,
    file: Option<russh_sftp::client::fs::File>,
    op_timeout: Duration,
    cancel: CancelToken,
    deadline: Option<Instant>,
}

fn io_to_fs(e: std::io::Error) -> FsError {
    // A cancel never surfaces as `Interrupted` from a handle (see
    // CANCEL_MARKER); it is rewritten here to the shared error model.
    if is_cancelled_io(&e) {
        return FsError::interrupted();
    }
    match e.kind() {
        std::io::ErrorKind::Interrupted => FsError::interrupted(),
        std::io::ErrorKind::TimedOut => FsError::new(FsErrorKind::Timeout),
        _ => FsError::from_io(&e, None),
    }
}

impl std::io::Write for SftpWrite {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let Some(file) = self.file.as_mut() else {
            return Err(std::io::Error::other("closed"));
        };
        let r = run_chunk(
            &self.rt,
            self.op_timeout,
            &self.cancel,
            self.deadline,
            async { file.write(buf).await },
        );
        match &r {
            Ok(n) => {
                self.conn.moved.fetch_add(*n as u64, std::sync::atomic::Ordering::Relaxed);
            }
            Err(_) => abort_handle(&mut self.file, &self.session, &self.conn),
        }
        r
    }

    /// Drains the pipelined write acknowledgements: `poll_write` only queues
    /// them, so this is where a failed write is actually reported.
    fn flush(&mut self) -> std::io::Result<()> {
        let Some(file) = self.file.as_mut() else {
            return Ok(());
        };
        let r = run_chunk(
            &self.rt,
            self.op_timeout,
            &self.cancel,
            self.deadline,
            async { file.flush().await },
        );
        if r.is_err() {
            abort_handle(&mut self.file, &self.session, &self.conn);
        }
        r
    }
}

impl WriteHandle for SftpWrite {
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> std::io::Result<usize> {
        let Some(file) = self.file.as_mut() else {
            return Err(std::io::Error::other("closed"));
        };
        // SFTP's WRITE packet is addressed by offset; `russh-sftp`'s `File`
        // keeps that offset in its own position field, so `seek` here is a
        // local assignment (a Start seek needs no round trip), not a seek on
        // a sequential stream.  Writes already queued by `poll_write` captured
        // their offsets, so restoring the cursor afterwards cannot move them.
        let r = run_chunk(
            &self.rt,
            self.op_timeout,
            &self.cancel,
            self.deadline,
            async {
                let cursor = file.stream_position().await?;
                file.seek(std::io::SeekFrom::Start(offset)).await?;
                let n = file.write(buf).await?;
                file.seek(std::io::SeekFrom::Start(cursor)).await?;
                Ok::<usize, std::io::Error>(n)
            },
        );
        match &r {
            Ok(n) => {
                self.conn.moved.fetch_add(*n as u64, std::sync::atomic::Ordering::Relaxed);
            }
            Err(_) => abort_handle(&mut self.file, &self.session, &self.conn),
        }
        r
    }

    fn finish(mut self: Box<Self>) -> Result<(), FsError> {
        if let Some(mut file) = self.file.take() {
            let rt = Arc::clone(&self.rt);
            let op_timeout = self.op_timeout;
            let cancel = self.cancel.clone();
            let deadline = self.deadline;
            // Every queued write is acknowledged by these two calls, so a
            // failed pipelined write and a failed close are both fatal here.
            let r = run_chunk(&rt, op_timeout, &cancel, deadline, async {
                file.sync_all()
                    .await
                    .map_err(|e| std::io::Error::other(e.to_string()))
            })
            .and_then(|()| {
                run_chunk(&rt, op_timeout, &cancel, deadline, async {
                    AsyncWriteExt::shutdown(&mut file).await
                })
            });
            if r.is_err() {
                drop_session_if_current(&self.session, &self.conn);
            }
            r.map_err(io_to_fs)?;
        }
        Ok(())
    }

    fn sync(&mut self) -> Result<(), FsError> {
        if let Some(file) = self.file.as_mut() {
            let r = run_chunk(
                &self.rt,
                self.op_timeout,
                &self.cancel,
                self.deadline,
                async {
                    file.sync_all()
                        .await
                        .map_err(|e| std::io::Error::other(e.to_string()))
                },
            );
            if r.is_err() {
                abort_handle(&mut self.file, &self.session, &self.conn);
            }
            r.map_err(io_to_fs)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StaticCredentials;

    #[test]
    fn same_entry_attrs_needs_every_field_present_and_equal() {
        // Round-3 item 1: the attributes are one of the checks that a
        // case-variant target is the source itself; a missing field proves
        // nothing and must not count as "equal".
        let full = FileAttributes {
            size: Some(4),
            uid: Some(1000),
            gid: Some(1000),
            permissions: Some(0o100644),
            mtime: Some(1_700_000_000),
            ..Default::default()
        };
        assert!(same_entry_attrs(&full, &full.clone()));
        let other_size = FileAttributes { size: Some(5), ..full.clone() };
        assert!(!same_entry_attrs(&full, &other_size));
        let other_mtime = FileAttributes { mtime: Some(1), ..full.clone() };
        assert!(!same_entry_attrs(&full, &other_mtime));
        let no_uid = FileAttributes { uid: None, ..full.clone() };
        assert!(!same_entry_attrs(&no_uid, &no_uid.clone()));
    }

    const ED_B64: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";

    /// R19-8: many places accepting keys at the same moment lose no line.
    #[test]
    fn concurrent_known_hosts_appends_keep_every_line() {
        let dir = std::env::temp_dir().join(format!("blazer-r19-8-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("known_hosts");
        let key = russh::keys::parse_public_key_base64(ED_B64).unwrap();
        let threads: Vec<_> = (0..16)
            .map(|i| {
                let path = path.clone();
                let key = key.clone();
                std::thread::spawn(move || {
                    for j in 0..8 {
                        append_known_hosts(&path, &format!("h{i}-{j}.example"), 22, &key).unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let lines = text.lines().filter(|l| !l.trim().is_empty()).count();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(lines, 16 * 8, "lost known_hosts lines");
    }
    const ED_OTHER_B64: &str =
        "AAAAC3NzaC1lZDI1NTE5AAAAIA6rWI3G2sz07DnfFlrouTcysQlj2P+jpNSOEWD9OJ3X";

    /// A temp directory removed even when the test panics.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new(port: u16) -> TestDir {
            let dir = std::env::temp_dir().join(format!(
                "fs-net-accept-{}-{}-{}",
                std::process::id(),
                port,
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .subsec_nanos()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            TestDir(dir)
        }
    }

    impl std::ops::Deref for TestDir {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fixture(port: u16) -> (SftpBackend, TestDir, PublicKey) {
        let dir = TestDir::new(port);
        let path = dir.join("known_hosts");
        std::fs::write(&path, "").unwrap();
        let root = RootSpec::Sftp {
            host: "example.com".into(),
            port,
            user: "u".into(),
        };
        let mut creds = StaticCredentials::new();
        creds.set_known_hosts(path.clone());
        let backend = SftpBackend::new(root, Arc::new(creds), NetConfig::default()).unwrap();
        let key = russh::keys::parse_public_key_base64(ED_B64).unwrap();
        (backend, dir, key)
    }

    fn offer(backend: &SftpBackend, key: &PublicKey) -> String {
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        backend.host_key.lock().unwrap().offered = Some(OfferedKey {
            key: key.clone(),
            fingerprint: fingerprint.clone(),
            algorithm: key.algorithm().to_string(),
        });
        fingerprint
    }

    /// Offer `key` as a *changed* host key, as a connect against a known_hosts
    /// entry for a different key would leave the state.
    fn offer_changed(backend: &SftpBackend, key: &PublicKey) -> String {
        let fp = offer(backend, key);
        backend.host_key.lock().unwrap().changed = true;
        fp
    }

    #[test]
    fn accept_host_key_writes_a_known_hosts_line_and_clears_the_pending_key() {
        let (backend, dir, key) = fixture(22);
        let fingerprint = offer(&backend, &key);
        assert_eq!(
            backend.pending_host_offer(),
            Some(HostKeyOffer {
                fingerprint: fingerprint.clone(),
                algorithm: key.algorithm().to_string(),
                changed: false,
                revoked: false,
            })
        );

        // A stale or forged fingerprint must not write anything.
        let err = backend.accept_host_key("SHA256:not-the-key").unwrap_err();
        assert!(matches!(err.kind, FsErrorKind::HostKeyChanged { .. }));

        backend.accept_host_key(&fingerprint).unwrap();
        assert!(backend.pending_host_key().is_none());

        let text = std::fs::read_to_string(dir.join("known_hosts")).unwrap();
        assert!(text.starts_with("example.com "), "{text:?}");
        assert!(text.contains("ssh-ed25519 "), "{text:?}");
        assert_eq!(
            crate::known_hosts::check_text(&text, "example.com", 22, &key),
            crate::known_hosts::Verdict::Known
        );

        // The write is atomic: no temp sibling remains.
        let leftovers: Vec<String> = std::fs::read_dir(&dir.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");

        // Accepting again with no pending key is an error, not a silent write.
        assert!(backend.accept_host_key(&fingerprint).is_err());
    }

    #[test]
    fn a_changed_key_cannot_be_accepted_and_replace_drops_the_old_line() {
        let (backend, dir, old) = fixture(22);
        let path = dir.join("known_hosts");
        std::fs::write(
            &path,
            format!("example.com ssh-ed25519 {ED_B64}\nother.example ssh-ed25519 {ED_B64}\n"),
        )
        .unwrap();

        let new_key = russh::keys::parse_public_key_base64(ED_OTHER_B64).unwrap();
        let new_fp = offer_changed(&backend, &new_key);
        let offer = backend.pending_host_offer().expect("pending key");
        assert!(offer.changed, "a changed key must be reported as changed");
        assert_eq!(offer.fingerprint, new_fp);

        // Trusting a changed key is refused with the typed error, and nothing
        // is written.
        for fp in [&new_fp, "SHA256:the-old-key"] {
            let err = backend.accept_host_key(fp).unwrap_err();
            assert!(matches!(err.kind, FsErrorKind::HostKeyChanged { .. }), "{err}");
        }
        let before = std::fs::read_to_string(&path).unwrap();
        assert!(before.contains(&format!("example.com ssh-ed25519 {ED_B64}")), "{before:?}");
        assert!(before.contains(&format!("other.example ssh-ed25519 {ED_B64}")), "{before:?}");

        // replace with anything but the offered key is refused.
        let err = backend.replace_host_key("SHA256:not-the-pending-key").unwrap_err();
        assert!(matches!(err.kind, FsErrorKind::HostKeyChanged { .. }), "{err}");
        assert_eq!(backend.pending_host_offer().unwrap().fingerprint, new_fp);

        backend.replace_host_key(&new_fp).unwrap();
        assert!(backend.pending_host_key().is_none(), "the offer must be cleared");

        let text = std::fs::read_to_string(&path).unwrap();
        // The old key survives only under the unrelated host's line.
        assert_eq!(text.matches(ED_B64).count(), 1, "{text:?}");
        assert_eq!(
            text.matches(&format!("example.com ssh-ed25519 {ED_OTHER_B64}")).count(),
            1,
            "{text:?}"
        );
        assert!(text.contains(&format!("other.example ssh-ed25519 {ED_B64}")), "{text:?}");
        assert_eq!(
            crate::known_hosts::check_text(&text, "example.com", 22, &new_key),
            crate::known_hosts::Verdict::Known
        );
        // The old key is no longer accepted for this host.
        assert_ne!(
            crate::known_hosts::check_text(&text, "example.com", 22, &old),
            crate::known_hosts::Verdict::Known
        );
        // And a second replace with no pending key is an error.
        assert!(backend.replace_host_key(&new_fp).is_err());
    }

    #[test]
    fn replace_host_key_refuses_an_unknown_offer() {
        let (backend, _dir, key) = fixture(22);
        let fp = offer(&backend, &key);
        let err = backend.replace_host_key(&fp).unwrap_err();
        assert!(matches!(err.kind, FsErrorKind::Protocol(_)), "{err}");
    }

    #[test]
    fn accepted_key_is_written_for_a_nonstandard_port() {
        let (backend, dir, key) = fixture(2222);
        let fingerprint = offer(&backend, &key);
        backend.accept_host_key(&fingerprint).unwrap();
        let text = std::fs::read_to_string(dir.join("known_hosts")).unwrap();
        assert!(text.starts_with("[example.com]:2222 "), "{text:?}");
        assert_eq!(
            crate::known_hosts::check_text(&text, "example.com", 2222, &key),
            crate::known_hosts::Verdict::Known
        );
    }

    #[test]
    fn the_login_order_tries_none_before_the_configured_secret() {
        // A server that accepts `none` (Tailscale SSH for the owner's user)
        // must be logged into without a secret; a server that wants one simply
        // refuses the first attempt.
        let password = Secret::Password("test-secret".into());
        let order = auth_order(&password);
        assert_eq!(order.len(), 2);
        assert!(matches!(order[0], AuthAttempt::None));
        assert!(matches!(order[1], AuthAttempt::Password(p) if p == "test-secret"));

        let key = Secret::KeyFile {
            path: PathBuf::from("/home/u/.ssh/id_ed25519"),
            passphrase: None,
        };
        let order = auth_order(&key);
        assert!(matches!(order[0], AuthAttempt::None));
        assert!(matches!(
            order[1],
            AuthAttempt::Key { path, passphrase: None }
                if path == Path::new("/home/u/.ssh/id_ed25519")
        ));

        let key = Secret::KeyFile {
            path: PathBuf::from("/k"),
            passphrase: Some("test-passphrase".into()),
        };
        let order = auth_order(&key);
        assert!(matches!(
            order[1],
            AuthAttempt::Key { passphrase: Some(p), .. } if p == "test-passphrase"
        ));
        // Nothing prints a secret, even through the attempt record.
        assert!(!format!("{:?}", order[1]).contains("test-passphrase"));
    }

    #[test]
    fn only_an_auth_refusal_falls_through_to_the_secret() {
        // A server asking for a password is a plain auth refusal.  A timeout or
        // a dropped link is the transport's answer, and trying the configured
        // secret then would cost a second `op_timeout` for nothing.
        assert!(may_fall_through(&FsError::new(FsErrorKind::AuthFailed)));
        assert!(!may_fall_through(&FsError::new(FsErrorKind::Timeout)));
        assert!(!may_fall_through(&FsError::new(FsErrorKind::Disconnected)));
        assert!(!may_fall_through(&FsError::with_message(
            FsErrorKind::Protocol("odd reply".into()),
            "none"
        )));
    }

    #[test]
    fn backup_name_stays_in_the_same_directory_and_is_hidden() {
        let b = backup_name("/a/b/c.txt").unwrap();
        assert!(b.starts_with("/a/b/.blazer-bak-"), "{b}");
        let b = backup_name("c.txt").unwrap();
        assert!(b.starts_with(".blazer-bak-"), "{b}");
    }

    #[test]
    fn extended_paths_are_ssh_strings() {
        let p = extended_paths("/a", "/bb");
        // u32 length + bytes, twice
        assert_eq!(&p[..4], &2u32.to_be_bytes());
        assert_eq!(&p[4..6], b"/a");
        assert_eq!(&p[6..10], &3u32.to_be_bytes());
        assert_eq!(&p[10..13], b"/bb");
    }

    /// A record of what the fallback sequence did, for the tests below.
    #[derive(Default)]
    struct FallbackLog {
        ops: Vec<String>,
        fail_publish: bool,
        fail_cleanup: bool,
    }

    fn run_fallback_full(log: &std::cell::RefCell<FallbackLog>) -> (Result<(), FsError>, Option<bool>) {
        let rename = |a: &str, b: &str| {
            let mut l = log.borrow_mut();
            if a == "/src" && b == "/dst" && l.fail_publish {
                return Err(FsError::with_message(FsErrorKind::Disconnected, "injected"));
            }
            l.ops.push(format!("rename {a} {b}"));
            Ok(())
        };
        let cleanup_rename = |a: &str, b: &str| {
            let mut l = log.borrow_mut();
            if l.fail_cleanup {
                return Err(FsError::with_message(FsErrorKind::Disconnected, "link gone"));
            }
            l.ops.push(format!("restore {a} {b}"));
            Ok(())
        };
        let cleanup_remove = |p: &str| {
            let mut l = log.borrow_mut();
            if l.fail_cleanup {
                return Err(FsError::with_message(FsErrorKind::Disconnected, "link gone"));
            }
            l.ops.push(format!("remove {p}"));
            Ok(())
        };
        fallback_replace("/src", "/dst", "/dst.bak", rename, cleanup_rename, cleanup_remove)
    }

    fn run_fallback(log: &std::cell::RefCell<FallbackLog>) -> Result<(), FsError> {
        let (r, left) = run_fallback_full(log);
        assert_eq!(left, None, "no cleanup failed, so nothing is left over");
        r
    }

    #[test]
    fn a_dropped_cleanup_reports_what_it_left_behind() {
        // Round-3 item 5: the publish worked and the backup drop failed ->
        // the backup is the superseded old version.
        let log = std::cell::RefCell::new(FallbackLog { fail_cleanup: true, ..Default::default() });
        let (r, left) = run_fallback_full(&log);
        assert!(r.is_ok());
        assert_eq!(left, Some(true));
        // The publish failed and so did the restore -> the backup may be the
        // only copy of the user's file.
        let log = std::cell::RefCell::new(FallbackLog {
            fail_publish: true,
            fail_cleanup: true,
            ..Default::default()
        });
        let (r, left) = run_fallback_full(&log);
        assert!(r.is_err());
        assert_eq!(left, Some(false));
    }

    #[test]
    fn fallback_replace_publishes_then_drops_the_backup() {
        let log = std::cell::RefCell::new(FallbackLog::default());
        run_fallback(&log).unwrap();
        assert_eq!(
            log.borrow().ops,
            ["rename /dst /dst.bak", "rename /src /dst", "remove /dst.bak"]
        );
    }

    #[test]
    fn fallback_replace_restores_the_backup_when_publish_fails() {
        let log = std::cell::RefCell::new(FallbackLog { fail_publish: true, ..Default::default() });
        let err = run_fallback(&log).unwrap_err();
        assert!(matches!(err.kind, FsErrorKind::Disconnected), "{err}");
        // The old target is restored through the *cleanup* rename, and the
        // backup is never deleted while it holds the user's only copy.
        assert_eq!(
            log.borrow().ops,
            ["rename /dst /dst.bak", "restore /dst.bak /dst"]
        );
    }
}
