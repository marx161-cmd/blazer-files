//! SMB2/3 backend on `smb` 0.12.1 (blocking `multi_threaded` mode).
//!
//! Listings carry a full stat per entry (`FileBothDirectoryInformation`), so one
//! round trip per directory.  The crate is used exactly as proven on this
//! machine; the only patch is the vendored `smb-transport` setting
//! `TCP_NODELAY` (see `vendor/smb-transport/PATCH.md`).
//!
//! Handles are always owned by a guard that sends CLOSE on drop, and a
//! transport failure drops the cached client so the next call reconnects.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use fs_backend::{
    Backend, CopyOpts, DirEntry, NativeCopy, OpCtx, ReadHandle, RenameFlags,
    SetAttrs, WatchGuard, WatchSink, WriteHandle, WriteOpts,
};
use fs_types::{
    BPath, Caps, FsError, FsErrorKind, FsInfo, FileKey, FileKind, RootSpec, Stat,
};
use smb::binrw_util::prelude::{FileTime, SizedWideString};
use smb::{
    Client, ClientConfig, ConnectionConfig, CreateDisposition, CreateOptions, DirAccessMask,
    Directory, File, FileAccessMask, FileAllInformation, FileAttributes, FileBasicInformation,
    FileBothDirectoryInformation, FileCreateArgs, FileFsFullSizeInformation,
    FileRenameInformation, GetLen, ReadAt, Resource, Status, UncPath, WriteAt,
};

use crate::{CredentialProvider, NetConfig, Secret};

/// Largest payload of one SMB read or write request.
///
/// smb-rs applies `ConnectionConfig::timeout` to *every* request, not just to
/// connecting, so a 1 MiB write on a slow link would time out; 256 KiB keeps a
/// single request well inside the operation budget.
pub const SMB_CHUNK: usize = 256 * 1024;

/// `STATUS_DELETE_PENDING`: the name stays until the last handle closes.
const STATUS_DELETE_PENDING: u32 = 0xC000_0056;

/// What a failed/complete stat says about a name that should be gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GoneState {
    /// The name is really gone.
    Gone,
    /// The name is delete-pending: still visible until the last handle closes.
    DeletePending,
    /// The name is still there.
    Present,
}

/// Classify a status code for `wait_gone`.  Pure so the delete-pending rule is
/// unit-tested without a server.
fn gone_state(code: u32) -> GoneState {
    if code == STATUS_DELETE_PENDING {
        return GoneState::DeletePending;
    }
    match map_status(code) {
        FsErrorKind::NotFound => GoneState::Gone,
        _ => GoneState::Present,
    }
}

/// Classify a probe: `None` means the open succeeded (the object is still
/// there), `Some(code)` is the status the open failed with.  Only `NotFound`
/// means gone; `DELETE_PENDING` stays pending, everything else is present.
fn classify_probe(open_status: Option<u32>) -> GoneState {
    match open_status {
        None => GoneState::Present,
        Some(code) => gone_state(code),
    }
}

/// Raw status code of an SMB error, when it carries one.
fn status_code(err: &smb::Error) -> Option<u32> {
    match err {
        smb::Error::ReceivedErrorMessage(code, _)
        | smb::Error::UnexpectedMessageStatus(code) => Some(*code),
        _ => None,
    }
}

/// Cap one read/write request.
fn chunk_limit(len: usize) -> usize {
    len.min(SMB_CHUNK)
}

/// Connection parameters.  The request timeout is the operation timeout; the
/// TCP connect itself is bounded by `probe_tcp(connect_timeout)` before the
/// client is created.
fn connection_config(config: &NetConfig, port: u16) -> ConnectionConfig {
    ConnectionConfig {
        port: Some(port),
        timeout: Some(config.op_timeout),
        ..Default::default()
    }
}

fn map_status(code: u32) -> FsErrorKind {
    if code == STATUS_DELETE_PENDING {
        return FsErrorKind::Busy;
    }
    match Status::try_from(code) {
        Ok(Status::ObjectNameNotFound)
        | Ok(Status::ObjectPathNotFound)
        | Ok(Status::EndOfFile) => FsErrorKind::NotFound,
        Ok(Status::ObjectNameCollision) => FsErrorKind::Exists,
        Ok(Status::AccessDenied) | Ok(Status::SharingViolation) => FsErrorKind::AccessDenied,
        Ok(Status::NotSupported) | Ok(Status::NotImplemented) => FsErrorKind::NotSupported,
        Ok(Status::DirectoryNotEmpty) => FsErrorKind::NotEmpty,
        Ok(Status::FileIsADirectory) => FsErrorKind::IsDir,
        Ok(Status::ObjectNameInvalid) | Ok(Status::InvalidParameter) => FsErrorKind::InvalidName,
        Ok(Status::UserSessionDeleted)
        | Ok(Status::NetworkNameDeleted)
        | Ok(Status::NetworkSessionExpired) => FsErrorKind::Disconnected,
        Ok(Status::IoTimeout) => FsErrorKind::Timeout,
        _ => FsErrorKind::Io { errno: code as i32 },
    }
}

pub(crate) fn map_err(err: smb::Error) -> FsError {
    match err {
        smb::Error::ReceivedErrorMessage(code, _) | smb::Error::UnexpectedMessageStatus(code) => {
            let kind = map_status(code);
            let message = smb::Status::try_display_as_status(code);
            FsError::with_message(kind, message)
        }
        smb::Error::IoError(e) => FsError::from_io(&e, None),
        smb::Error::ConnectionStopped => {
            FsError::with_message(FsErrorKind::Disconnected, "SMB connection stopped")
        }
        // 2026-12-16 phone regression: these fell through to `Protocol`, which
        // `is_transport` did not count, so a dead connection stayed cached and
        // every later call waited the whole op timeout again.
        smb::Error::OperationTimeout(_, took) => FsError::with_message(
            FsErrorKind::Timeout,
            format!("the SMB server did not answer within {}s", took.as_secs()),
        ),
        smb::Error::TransportError(t) => match t {
            smb::transport::TransportError::IoError(e) => FsError::from_io(&e, None),
            smb::transport::TransportError::Timeout(_) => {
                FsError::with_message(FsErrorKind::Timeout, "SMB connect timed out")
            }
            smb::transport::TransportError::NotConnected => {
                FsError::with_message(FsErrorKind::Disconnected, "SMB connection closed")
            }
            other => FsError::with_message(
                FsErrorKind::Protocol(other.to_string()),
                "SMB transport error",
            ),
        },
        // The worker's send loop or a reply channel is gone: the connection
        // is dead (smb 0.12 reports it as a message-processing failure).
        smb::Error::MessageProcessingError(m)
            if m.starts_with("Failed to send message to worker")
                || m.starts_with("Failed to receive message") =>
        {
            FsError::with_message(FsErrorKind::Disconnected, "SMB connection closed")
        }
        smb::Error::SspiError(e) => {
            let text = e.to_string();
            if text.contains("SSPI authentication completed") {
                // Proven on this machine: Samba's "map to guest" produces this
                // from smb-rs and no guest session is usable.
                FsError::with_message(
                    FsErrorKind::AuthFailed,
                    "the SMB server mapped the login to guest; smb-rs cannot use guest \
                     sessions. Use a real account.",
                )
            } else {
                FsError::with_message(FsErrorKind::AuthFailed, text)
            }
        }
        smb::Error::NegotiationError(m) => {
            FsError::with_message(FsErrorKind::Protocol(m), "SMB negotiation failed")
        }
        smb::Error::MissingPermissions(m) => FsError::with_message(FsErrorKind::AccessDenied, m),
        other => FsError::with_message(FsErrorKind::Protocol(other.to_string()), "SMB error"),
    }
}

/// Whether the cached client/shares are unusable after this failure.
fn is_transport(err: &FsError) -> bool {
    match err.kind {
        FsErrorKind::Disconnected | FsErrorKind::Timeout => true,
        // EPIPE, ECONNRESET, ENOTCONN, ETIMEDOUT, ECONNREFUSED, EHOSTUNREACH, EBADF
        FsErrorKind::Io { errno } => matches!(errno, 9 | 32 | 104 | 107 | 110 | 111 | 113),
        FsErrorKind::Protocol(ref m) => {
            let m = m.to_ascii_lowercase();
            m.contains("connection stopped")
                || m.contains("connection reset")
                || m.contains("not connected")
                || m.contains("timed out")
        }
        _ => false,
    }
}

/// A read/write handle's error: a transport failure marks the session the
/// handle was opened on as broken, so the next backend call replaces it
/// instead of queueing on the same dead connection.
fn handle_err(e: smb::Error, broken: &AtomicBool) -> std::io::Error {
    let mapped = map_err(e);
    if is_transport(&mapped) {
        broken.store(true, Ordering::SeqCst);
    }
    std::io::Error::other(mapped.to_string())
}

/// The entry flags an SMB attribute word carries.  `FILE_ATTRIBUTE_HIDDEN`
/// becomes [`fs_types::StatFlags::HIDDEN`], so the pane's "Hidden" toggle
/// covers Windows-hidden names (`desktop.ini`, `Thumbs.db`, `$RECYCLE.BIN`)
/// as well as dot-names, which the listing hides by name for every backend.
fn stat_flags(attrs: FileAttributes) -> fs_types::StatFlags {
    let mut flags = fs_types::StatFlags::empty();
    if attrs.hidden() {
        flags.insert(fs_types::StatFlags::HIDDEN);
    }
    flags
}

fn filetime_ns(t: FileTime) -> Option<i64> {
    if t.is_zero() {
        return None;
    }
    Some(t.date_time().assume_utc().unix_timestamp_nanos() as i64)
}

fn filetime_from_ns(ns: i64) -> FileTime {
    let odt = time::OffsetDateTime::from_unix_timestamp_nanos(ns as i128)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    time::PrimitiveDateTime::new(odt.date(), odt.time()).into()
}

// ---------------------------------------------------------------------------
// RAII handles

/// A `File` that is CLOSEd on drop; an explicit `close` reports the error.
struct FileGuard(Option<File>);

impl FileGuard {
    fn new(file: File) -> Self {
        FileGuard(Some(file))
    }

    fn get(&self) -> &File {
        self.0.as_ref().expect("file guard")
    }

    fn close(mut self) -> Result<(), FsError> {
        match self.0.take() {
            Some(f) => f.close().map_err(map_err),
            None => Ok(()),
        }
    }

    fn into_inner(mut self) -> File {
        self.0.take().expect("file guard")
    }
}

impl Drop for FileGuard {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            // smb-rs in sync mode only logs when a handle is dropped without a
            // CLOSE; an unclosed handle keeps a delete-pending file alive.
            let _ = f.close();
        }
    }
}

/// A `Directory` that is CLOSEd on drop.
struct DirGuard(Option<Directory>);

impl DirGuard {
    fn new(dir: Directory) -> Self {
        DirGuard(Some(dir))
    }

    fn get(&self) -> &Directory {
        self.0.as_ref().expect("dir guard")
    }

    fn close(mut self) -> Result<(), FsError> {
        match self.0.take() {
            Some(d) => d.close().map_err(map_err),
            None => Ok(()),
        }
    }
}

impl Drop for DirGuard {
    fn drop(&mut self) {
        if let Some(d) = self.0.take() {
            let _ = d.close();
        }
    }
}

/// One created resource, always guarded.
enum Open {
    File(FileGuard),
    Dir(DirGuard),
    Other,
}

impl Open {
    fn new(res: Resource) -> Self {
        match res {
            Resource::File(f) => Open::File(FileGuard::new(f)),
            Resource::Directory(d) => Open::Dir(DirGuard::new(d)),
            Resource::Pipe(_) => Open::Other,
        }
    }

    fn file(&self) -> Option<&File> {
        match self {
            Open::File(f) => Some(f.get()),
            _ => None,
        }
    }

    fn dir(&self) -> Option<&Directory> {
        match self {
            Open::Dir(d) => Some(d.get()),
            _ => None,
        }
    }

    fn into_file(self) -> Option<File> {
        match self {
            Open::File(f) => Some(f.into_inner()),
            _ => None,
        }
    }

    fn close(self) -> Result<(), FsError> {
        match self {
            Open::File(f) => f.close(),
            Open::Dir(d) => d.close(),
            Open::Other => Ok(()),
        }
    }

    fn set_delete_pending(&self) -> Result<(), FsError> {
        let info = smb::FileDispositionInformation { delete_pending: true.into() };
        match self {
            Open::File(f) => f.get().set_info(info).map_err(map_err),
            Open::Dir(d) => d.get().set_info(info).map_err(map_err),
            Open::Other => Ok(()),
        }
    }
}

/// One cached SMB client and what is known about it.
///
/// The connected-share set lives *with* its client (it used to be a field of
/// the backend), so a replaced client can never inherit another client's
/// "already connected".
struct SmbSession {
    /// Always `Some` until `Drop`, which moves it to a detached thread.
    client: Option<Client>,
    shares: Mutex<HashSet<String>>,
    /// The client's TCP connection, recorded after the first share connect.
    conn: OnceLock<Arc<smb::Connection>>,
    /// Set when a request on this session failed like a dead link (also by
    /// an open read/write handle); the next call replaces the session.
    broken: Arc<AtomicBool>,
}

impl SmbSession {
    fn new(client: Client) -> Self {
        SmbSession {
            client: Some(client),
            shares: Mutex::new(HashSet::new()),
            conn: OnceLock::new(),
            broken: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Whether a request may be sent on this session.  `false` once the
    /// connection is known to be gone: the server closed or reset it (the
    /// vendored smb marks the worker stopped, see vendor/smb/PATCH.md), or a
    /// request on it failed like a dead link.  Checked before every call, so
    /// nothing, idempotent or not, is ever sent on a known-dead connection.
    fn usable(&self) -> bool {
        !self.broken.load(Ordering::SeqCst) && self.conn.get().is_none_or(|c| c.is_alive())
    }
}

impl std::ops::Deref for SmbSession {
    type Target = Client;
    fn deref(&self) -> &Client {
        self.client.as_ref().expect("smb client")
    }
}

impl Drop for SmbSession {
    /// smb 0.12's `Drop` is NOT free: with `multi_threaded` every
    /// `TreeMessageHandler` drop sends a blocking TREE DISCONNECT (smb
    /// tree.rs) and the `SessionMessageHandler` drop a blocking LOGOFF
    /// (session.rs), each waiting up to the receive timeout (op_timeout) on
    /// a silent link.  Whoever drops the last reference (the idle sweep
    /// inside another call's `Registry::get`, a failing call, a call that
    /// still held a clone) must not wait for that, so the client always
    /// closes on a detached thread.  It owns nothing the backend uses: a new
    /// session never waits for an old one's close.
    fn drop(&mut self) {
        if let Some(client) = self.client.take() {
            let conn = self.conn.take();
            crate::drop_detached((client, conn), "smb");
        }
    }
}

pub struct SmbBackend {
    spec: RootSpec,
    host: String,
    port: u16,
    user: String,
    creds: Arc<dyn CredentialProvider>,
    config: NetConfig,
    client: Mutex<Option<Arc<SmbSession>>>,
    last_used: Mutex<Instant>,
    /// Open read/write handles.  smb-rs file handles live on the client's
    /// connection, so the session must not be closed under one.
    open_handles: Arc<AtomicUsize>,
}

/// Counts one open handle for as long as it lives.
struct HandleCount(Arc<AtomicUsize>);

impl HandleCount {
    fn new(n: &Arc<AtomicUsize>) -> Self {
        n.fetch_add(1, Ordering::SeqCst);
        HandleCount(Arc::clone(n))
    }
}

impl Drop for HandleCount {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl SmbBackend {
    pub fn new(
        spec: RootSpec,
        creds: Arc<dyn CredentialProvider>,
        config: NetConfig,
    ) -> Result<Self, FsError> {
        let (host, port, user) = match &spec {
            RootSpec::Smb { host, port, user, .. } => (host.clone(), *port, user.clone()),
            _ => {
                return Err(FsError::new(FsErrorKind::Protocol(
                    "SmbBackend needs RootSpec::Smb".into(),
                )))
            }
        };
        Ok(SmbBackend {
            spec,
            host,
            port,
            user,
            creds,
            config,
            client: Mutex::new(None),
            last_used: Mutex::new(Instant::now()),
            open_handles: Arc::new(AtomicUsize::new(0)),
        })
    }

    /// See [`Backend::close_idle_session`]: idle for `idle_for`, no open
    /// handle, and no call holding the client (a call clones the `Arc` from
    /// under the same lock this takes).
    fn close_if_idle(&self, idle_for: Duration) -> bool {
        if self.last_used.lock().unwrap().elapsed() < idle_for
            || self.open_handles.load(Ordering::SeqCst) != 0
        {
            return false;
        }
        // Never waits: a busy slot (a call connecting holds it across
        // `probe_tcp`) is skipped, and the session closes on a detached
        // thread (`SmbSession`'s `Drop`).  This runs inside another call's
        // `Registry::get`; that call must not wait for it.
        crate::take_unused(&self.client, || ()).is_some()
    }

    /// Drop the cached session; the next call connects a new one.
    ///
    /// Called after a transport failure, i.e. usually on a dead link.  The
    /// session's own `Drop` closes it on a detached thread, so the failing
    /// call does not wait another op_timeout per share for the TREE
    /// DISCONNECT / LOGOFF; a call still holding a clone finishes on the old
    /// connection and its last drop is detached too.
    pub fn disconnect(&self) {
        let old = self.client.lock().unwrap().take();
        if let Some(s) = old {
            s.broken.store(true, Ordering::SeqCst);
        }
    }

    /// Drop `session` if it is still the cached one (a concurrent call may
    /// already have replaced it with a fresh session, which must stay).
    fn discard(&self, session: &Arc<SmbSession>) {
        session.broken.store(true, Ordering::SeqCst);
        let mut guard = self.client.lock().unwrap();
        if guard.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, session)) {
            guard.take();
        }
    }

    fn touch(&self) {
        *self.last_used.lock().unwrap() = Instant::now();
    }

    /// Run one backend operation.  A transport failure drops the cached client
    /// and retries an idempotent operation once.  `last_used` only moves on
    /// success, so eviction still sees a dead endpoint.
    fn call<T>(
        &self,
        cx: &OpCtx<'_>,
        idempotent: bool,
        mut f: impl FnMut(&Self) -> Result<T, FsError>,
    ) -> Result<T, FsError> {
        match f(self) {
            Ok(v) => {
                self.touch();
                Ok(v)
            }
            Err(e) if is_transport(&e) => {
                self.disconnect();
                if !idempotent {
                    return Err(e);
                }
                cx.check()?;
                let r = f(self);
                if r.is_ok() {
                    self.touch();
                }
                r
            }
            Err(e) => Err(e),
        }
    }

    fn split(&self, p: &BPath) -> Result<(String, String), FsError> {
        let Some(first) = p.segments().first() else {
            return Err(FsError::with_message(
                FsErrorKind::NotSupported,
                "list SMB shares from the server entry, not from a share root",
            ));
        };
        let share = String::from_utf8_lossy(first).into_owned();
        let rest: Vec<String> = p.segments()[1..]
            .iter()
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        Ok((share, rest.join("\\")))
    }

    fn client_for(&self, share: &str) -> Result<Arc<SmbSession>, FsError> {
        let session = {
            let mut guard = self.client.lock().unwrap();
            // A session whose connection is known to be gone is replaced
            // before anything is sent on it (2026-12-16: the server had
            // closed the connection; every call then waited op_timeout on it
            // and the cache never let go).
            if guard.as_ref().is_some_and(|s| !s.usable()) {
                guard.take();
            }
            if guard.is_none() {
                // The TCP connect is bounded by connect_timeout; the client's
                // own request timeout is the operation timeout.
                if !crate::probe_tcp(&self.host, self.port, self.config.connect_timeout) {
                    return Err(FsError::with_message(
                        FsErrorKind::Timeout,
                        "SMB host is not reachable",
                    ));
                }
                let cfg = ClientConfig {
                    connection: connection_config(&self.config, self.port),
                    ..Default::default()
                };
                *guard = Some(Arc::new(SmbSession::new(Client::new(cfg))));
            }
            guard.clone().expect("client")
        };
        let already = session.shares.lock().unwrap().contains(share);
        if !already {
            let creds = self.creds.credentials(&self.spec)?;
            let password = match creds.secret {
                Secret::Password(p) => p,
                Secret::KeyFile { .. } => {
                    return Err(FsError::with_message(
                        FsErrorKind::AuthFailed,
                        "SMB needs a password, not a key file",
                    ))
                }
            };
            let username = if creds.username.is_empty() {
                self.user.clone()
            } else {
                creds.username
            };
            let unc = UncPath::new(&self.host)
                .map_err(map_err)?
                .with_share(share)
                .map_err(map_err)?;
            match session.share_connect(&unc, &username, password) {
                Ok(()) => {
                    session.shares.lock().unwrap().insert(share.to_string());
                    if session.conn.get().is_none() {
                        if let Ok(conn) = session.get_connection(&self.host) {
                            let _ = session.conn.set(conn);
                        }
                    }
                }
                Err(e) => {
                    let mapped = map_err(e);
                    if is_transport(&mapped) {
                        self.discard(&session);
                    }
                    return Err(mapped);
                }
            }
        }
        Ok(session)
    }

    /// Poll until `p` is really gone.  A delete-pending name is *not* gone: it
    /// stays visible while a handle is open, so reporting success would lie.
    /// A successful open means the object is still there too (L-smb1).
    fn wait_gone(&self, p: &BPath, timeout: Duration) -> Result<(), FsError> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.probe_gone(p)? {
                GoneState::Gone => return Ok(()),
                GoneState::DeletePending => {
                    if Instant::now() >= deadline {
                        return Err(FsError::at(FsErrorKind::Busy, Some(p.clone())).message(
                            "object is delete-pending; a handle is still open",
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                GoneState::Present => {
                    // The delete did not take effect. Reporting success here
                    // would be a silent data-loss lie.
                    return Err(FsError::at(FsErrorKind::Busy, Some(p.clone())).message(
                        "the delete did not take effect; the object is still present",
                    ));
                }
            }
        }
    }

    /// One stat for `wait_gone`.  `Gone` only for `NotFound`: a *successful*
    /// open means the name is still there, so the handle is closed and
    /// `Present` is returned.
    fn probe_gone(&self, p: &BPath) -> Result<GoneState, FsError> {
        let (share, rel) = self.split(p)?;
        let client = self.client_for(&share)?;
        let unc = self.unc(&share, &rel)?;
        let args = FileCreateArgs::make_open_existing(
            FileAccessMask::new()
                .with_generic_read(true)
                .with_file_read_attributes(true),
        );
        match client.create_file(&unc, &args) {
            Ok(res) => {
                let _ = Open::new(res).close();
                Ok(classify_probe(None))
            }
            Err(e) => match status_code(&e) {
                Some(code) => Ok(classify_probe(Some(code))),
                None => Err(map_err(e)),
            },
        }
    }

    /// Collect the entries of one directory.  Ran inside the retrying `call`
    /// so a transport retry can start over without side effects.
    fn collect_dir(
        &self,
        share: &str,
        rel: &str,
        cx: &OpCtx<'_>,
    ) -> Result<Vec<DirEntry>, FsError> {
        let directory = self.open_dir(share, rel)?;
        let entries = directory
            .get()
            .query::<FileBothDirectoryInformation>("*")
            .map_err(map_err)?;
        let mut out = Vec::new();
        for item in entries {
            cx.check()?;
            let item = item.map_err(map_err)?;
            let name = item.file_name.to_string();
            if name == "." || name == ".." || name.is_empty() {
                continue;
            }
            let attrs = item.file_attributes;
            let stat = Stat {
                kind: if attrs.directory() { FileKind::Dir } else { FileKind::File },
                size: item.end_of_file,
                blocks: Some(item.allocation_size),
                mode: None,
                uid: None,
                gid: None,
                mtime_ns: filetime_ns(item.last_write_time),
                atime_ns: filetime_ns(item.last_access_time),
                btime_ns: filetime_ns(item.creation_time),
                ctime_ns: filetime_ns(item.change_time),
                // W11: FileBothDirectoryInformation's file_index is not the
                // index_number stat returns (servers usually leave it 0), so
                // offering it would make "unchanged" checks wrong.
                key: None,
                nlink: None,
                flags: stat_flags(attrs),
                selinux: None,
                mime_hint: None,
            };
            out.push(DirEntry::new(name.into_bytes(), stat));
        }
        directory.close()?;
        Ok(out)
    }

    fn unc(&self, share: &str, rel: &str) -> Result<UncPath, FsError> {
        let root = UncPath::new(&self.host)
            .map_err(map_err)?
            .with_share(share)
            .map_err(map_err)?;
        Ok(if rel.is_empty() { root } else { root.with_path(rel) })
    }

    fn open_dir(&self, share: &str, rel: &str) -> Result<DirGuard, FsError> {
        let client = self.client_for(share)?;
        let unc = self.unc(share, rel)?;
        // Read-only: listing a read-only share must work.  GENERIC_READ plus
        // the explicit directory bits `file_list_directory` needs.
        let access: FileAccessMask = DirAccessMask::new()
            .with_list_directory(true)
            .with_read_attributes(true)
            .into();
        let args = FileCreateArgs {
            disposition: CreateDisposition::Open,
            attributes: FileAttributes::new().with_directory(true),
            options: CreateOptions::new().with_directory_file(true),
            desired_access: access,
        };
        match client.create_file(&unc, &args).map_err(map_err)? {
            Resource::Directory(d) => Ok(DirGuard::new(d)),
            _ => Err(FsError::at(
                FsErrorKind::NotDir,
                Some(BPath::root().join(share.as_bytes()).unwrap_or_else(|_| BPath::root())),
            )),
        }
    }

    fn stat_of(all: &FileAllInformation) -> Stat {
        let attrs = all.basic.file_attributes;
        let kind = if attrs.directory() { FileKind::Dir } else { FileKind::File };
        Stat {
            kind,
            size: all.standard.end_of_file,
            blocks: Some(all.standard.allocation_size),
            mode: None,
            uid: None,
            gid: None,
            mtime_ns: filetime_ns(all.basic.last_write_time),
            atime_ns: filetime_ns(all.basic.last_access_time),
            btime_ns: filetime_ns(all.basic.creation_time),
            ctime_ns: filetime_ns(all.basic.change_time),
            key: Some(FileKey::new(0, all.internal.index_number)),
            nlink: Some(all.standard.number_of_links),
            flags: stat_flags(attrs),
            selinux: None,
            mime_hint: None,
        }
    }

    fn stat_via(&self, p: &BPath) -> Result<Stat, FsError> {
        let (share, rel) = self.split(p)?;
        let client = self.client_for(&share)?;
        let unc = self.unc(&share, &rel)?;
        let args = FileCreateArgs::make_open_existing(
            FileAccessMask::new()
                .with_generic_read(true)
                .with_file_read_attributes(true),
        );
        let res = Open::new(client.create_file(&unc, &args).map_err(map_err)?);
        let all = match (&res.file(), &res.dir()) {
            (Some(f), _) => f.query_info::<FileAllInformation>().map_err(map_err)?,
            (_, Some(d)) => d.query_info::<FileAllInformation>().map_err(map_err)?,
            _ => {
                return Err(FsError::with_message(
                    FsErrorKind::NotSupported,
                    "SMB pipe cannot be stat-ed",
                ))
            }
        };
        res.close()?;
        Ok(Self::stat_of(&all))
    }

    fn remove_inner(&self, p: &BPath, is_dir: bool) -> Result<(), FsError> {
        let (share, rel) = self.split(p)?;
        let client = self.client_for(&share)?;
        let unc = self.unc(&share, &rel)?;
        let mut args = FileCreateArgs::make_open_existing(
            FileAccessMask::new()
                .with_delete(true)
                .with_file_read_attributes(true),
        );
        if is_dir {
            args.attributes = FileAttributes::new().with_directory(true);
            args.options = CreateOptions::new().with_directory_file(true);
        }
        let res = match client.create_file(&unc, &args) {
            Ok(r) => Open::new(r),
            Err(smb::Error::ReceivedErrorMessage(STATUS_DELETE_PENDING, _)) => {
                // An earlier delete is still settling; success only once the
                // name is really gone.
                self.wait_gone(p, self.config.op_timeout)?;
                return Ok(());
            }
            Err(e) => return Err(map_err(e)),
        };
        res.set_delete_pending()?;
        res.close()?;
        // Delete-on-close is applied by the server after the CLOSE reply; make
        // sure a cancelled copy does not leave the name visible.  This cleanup
        // must not be aborted by the cancel token that caused it.
        self.wait_gone(p, self.config.op_timeout)
    }
}

/// Collect a listing inside a retried call, then deliver it.  `sink` runs only
/// after `call` returned successfully, so a transport retry cannot replay rows
/// the first attempt partly pushed (M7).
fn call_list<C>(
    backend: &SmbBackend,
    cx: &OpCtx<'_>,
    mut collect: C,
    sink: &mut dyn FnMut(DirEntry) -> std::ops::ControlFlow<()>,
) -> Result<(), FsError>
where
    C: FnMut(&SmbBackend) -> Result<Vec<DirEntry>, FsError>,
{
    let entries = backend.call(cx, true, |b| collect(b))?;
    for entry in entries {
        cx.check()?;
        if sink(entry).is_break() {
            break;
        }
    }
    Ok(())
}

impl Backend for SmbBackend {
    fn caps(&self, _at: &BPath) -> Caps {
        Caps::SET_MTIME
            | Caps::SET_ATIME
            | Caps::RANDOM_READ
            | Caps::RANDOM_WRITE
            | Caps::TRUNCATE_NONZERO
            | Caps::RENAME_REPLACES
            | Caps::RENAME_NOREPLACE
            | Caps::SEEKABLE
            | Caps::CASE_INSENSITIVE
    }

    fn stat(&self, p: &BPath, _follow: bool, cx: &OpCtx<'_>) -> Result<Stat, FsError> {
        cx.check()?;
        self.call(cx, true, |b| b.stat_via(p))
    }

    fn list(
        &self,
        dir: &BPath,
        cx: &OpCtx<'_>,
        sink: &mut dyn FnMut(DirEntry) -> std::ops::ControlFlow<()>,
    ) -> Result<(), FsError> {
        cx.check()?;
        let (share, rel) = self.split(dir)?;
        // M7: the complete listing is collected inside the retrying call;
        // `sink` only sees it once, after the call succeeded.
        call_list(self, cx, |b| b.collect_dir(&share, &rel, cx), sink)
    }

    fn read_link(&self, p: &BPath, _cx: &OpCtx<'_>) -> Result<Vec<u8>, FsError> {
        Err(FsError::at(FsErrorKind::NotSupported, Some(p.clone()))
            .message("SMB reparse points are not exposed as symlinks in this step"))
    }

    fn open_read(
        &self,
        p: &BPath,
        cx: &OpCtx<'_>,
    ) -> Result<Box<dyn ReadHandle>, FsError> {
        cx.check()?;
        let (share, rel) = self.split(p)?;
        self.call(cx, true, |b| {
            let client = b.client_for(&share)?;
            let unc = b.unc(&share, &rel)?;
            let args = FileCreateArgs::make_open_existing(
                FileAccessMask::new()
                    .with_generic_read(true)
                    .with_file_read_attributes(true),
            );
            let res = Open::new(client.create_file(&unc, &args).map_err(map_err)?);
            let file = match res.into_file() {
                Some(f) => f,
                None => return Err(FsError::at(FsErrorKind::IsDir, Some(p.clone()))),
            };
            // Guard the handle before any fallible call, so a failing get_len
            // still sends CLOSE (B2 nit).
            let file = FileGuard::new(file);
            let size = file.get().get_len().map_err(map_err)?;
            Ok(Box::new(SmbRead {
                file: Some(file),
                size,
                pos: 0,
                broken: Arc::clone(&client.broken),
                _open: HandleCount::new(&b.open_handles),
            }) as Box<dyn ReadHandle>)
        })
    }

    fn open_write(
        &self,
        p: &BPath,
        o: WriteOpts,
        cx: &OpCtx<'_>,
    ) -> Result<Box<dyn WriteHandle>, FsError> {
        cx.check()?;
        let (share, rel) = self.split(p)?;
        self.call(cx, false, |b| {
            let client = b.client_for(&share)?;
            let unc = b.unc(&share, &rel)?;
            let disposition = match (o.create, o.truncate) {
                (fs_backend::Create::Exclusive, _) => CreateDisposition::Create,
                (fs_backend::Create::Never, false) => CreateDisposition::Open,
                (fs_backend::Create::Never, true) => CreateDisposition::Overwrite,
                (fs_backend::Create::IfMissing, false) => CreateDisposition::OpenIf,
                (fs_backend::Create::IfMissing, true) => CreateDisposition::OverwriteIf,
            };
            let args = FileCreateArgs {
                disposition,
                attributes: FileAttributes::new().with_archive(true),
                options: CreateOptions::new(),
                desired_access: FileAccessMask::new()
                    .with_generic_read(true)
                    .with_generic_write(true)
                    .with_file_read_attributes(true),
            };
            let res = Open::new(client.create_file(&unc, &args).map_err(map_err)?);
            let file = match res.into_file() {
                Some(f) => f,
                None => return Err(FsError::at(FsErrorKind::IsDir, Some(p.clone()))),
            };
            let file = FileGuard::new(file);
            // Round-3 item 7: append.  Every SMB WRITE carries its offset, so
            // the sequential cursor starts at the end of the file as the open
            // handle reports it.  (Concurrent writers are not serialised: SMB2
            // has no "write at end" for a plain file handle.)
            let pos = if o.append { file.get().get_len().map_err(map_err)? } else { 0 };
            Ok(Box::new(SmbWrite {
                file: Some(file),
                pos,
                broken: Arc::clone(&client.broken),
                _open: HandleCount::new(&b.open_handles),
            }) as Box<dyn WriteHandle>)
        })
    }

    fn mkdir(&self, p: &BPath, _mode: Option<u32>, cx: &OpCtx<'_>) -> Result<(), FsError> {
        cx.check()?;
        let (share, rel) = self.split(p)?;
        self.call(cx, false, |b| {
            let client = b.client_for(&share)?;
            let unc = b.unc(&share, &rel)?;
            let args = FileCreateArgs {
                disposition: CreateDisposition::Create,
                attributes: FileAttributes::new().with_directory(true),
                options: CreateOptions::new().with_directory_file(true),
                desired_access: FileAccessMask::new().with_generic_all(true),
            };
            Open::new(client.create_file(&unc, &args).map_err(map_err)?).close()
        })
    }

    fn remove(&self, p: &BPath, is_dir: bool, cx: &OpCtx<'_>) -> Result<(), FsError> {
        cx.check()?;
        // Deleting is idempotent for this purpose: a retry after a transport
        // failure only ever finds the object already gone.
        self.call(cx, true, |b| b.remove_inner(p, is_dir))
    }

    fn rename(
        &self,
        from: &BPath,
        to: &BPath,
        f: RenameFlags,
        cx: &OpCtx<'_>,
    ) -> Result<(), FsError> {
        cx.check()?;
        let (share_a, rel_a) = self.split(from)?;
        let (share_b, rel_b) = self.split(to)?;
        if share_a != share_b {
            return Err(FsError::at(FsErrorKind::CrossDevice, Some(from.clone()))
                .other(to.clone())
                .message("SMB rename cannot cross shares"));
        }
        self.call(cx, false, |b| {
            let client = b.client_for(&share_a)?;
            let unc = b.unc(&share_a, &rel_a)?;
            let args = FileCreateArgs::make_open_existing(
                FileAccessMask::new()
                    .with_delete(true)
                    .with_file_read_attributes(true),
            );
            let res = Open::new(client.create_file(&unc, &args).map_err(map_err)?);
            let info = FileRenameInformation {
                replace_if_exists: (!f.no_replace).into(),
                root_directory: 0,
                file_name: SizedWideString::from(rel_b.clone()),
            };
            match (&res.file(), &res.dir()) {
                (Some(file), _) => file.set_info(info).map_err(map_err)?,
                (_, Some(dir)) => dir.set_info(info).map_err(map_err)?,
                _ => return Err(FsError::at(FsErrorKind::NotSupported, Some(from.clone()))),
            }
            res.close()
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
        // Server-side copy (FSCTL_SRV_COPYCHUNK) is not exposed by smb 0.12.1.
        Ok(NativeCopy::Unsupported)
    }

    fn set_attrs(
        &self,
        p: &BPath,
        a: &SetAttrs,
        _follow: bool,
        cx: &OpCtx<'_>,
    ) -> Result<(), FsError> {
        cx.check()?;
        if a.uid.is_some() || a.gid.is_some() || a.mode.is_some() || !a.xattrs.is_empty() {
            return Err(FsError::at(FsErrorKind::NotSupported, Some(p.clone()))
                .message("SMB supports times only"));
        }
        let (share, rel) = self.split(p)?;
        self.call(cx, false, |b| {
            let client = b.client_for(&share)?;
            let unc = b.unc(&share, &rel)?;
            let args = FileCreateArgs::make_open_existing(
                FileAccessMask::new()
                    .with_file_write_attributes(true)
                    .with_file_read_attributes(true),
            );
            let res = Open::new(client.create_file(&unc, &args).map_err(map_err)?);
            let mut basic: FileBasicInformation = match (&res.file(), &res.dir()) {
                (Some(f), _) => f.query_info().map_err(map_err)?,
                (_, Some(d)) => d.query_info().map_err(map_err)?,
                _ => return Err(FsError::not_supported()),
            };
            if let Some(t) = a.mtime {
                basic.last_write_time = filetime_from_ns(t.to_nanos());
            }
            if let Some(t) = a.atime {
                basic.last_access_time = filetime_from_ns(t.to_nanos());
            }
            match (&res.file(), &res.dir()) {
                (Some(f), _) => f.set_info(basic).map_err(map_err)?,
                (_, Some(d)) => d.set_info(basic).map_err(map_err)?,
                _ => {}
            }
            res.close()
        })
    }

    fn statfs(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<FsInfo, FsError> {
        cx.check()?;
        let (share, rel) = self.split(p)?;
        self.call(cx, true, |b| {
            let client = b.client_for(&share)?;
            let unc = b.unc(&share, &rel)?;
            let args = FileCreateArgs {
                disposition: CreateDisposition::Open,
                attributes: FileAttributes::new().with_directory(true),
                options: CreateOptions::new()
                    .with_directory_file(true)
                    .with_open_for_free_space_query(true),
                desired_access: FileAccessMask::new().with_generic_read(true),
            };
            let res = Open::new(client.create_file(&unc, &args).map_err(map_err)?);
            let info: FileFsFullSizeInformation = match (&res.file(), &res.dir()) {
                (Some(f), _) => f.query_fs_info().map_err(map_err)?,
                (_, Some(d)) => d.query_fs_info().map_err(map_err)?,
                _ => return Err(FsError::not_supported()),
            };
            res.close()?;
            let unit = info.sectors_per_allocation_unit as u64 * info.bytes_per_sector as u64;
            Ok(FsInfo {
                block_size: unit.max(1),
                total_bytes: info.total_allocation_units * unit,
                free_bytes: info.actual_available_allocation_units * unit,
                available_bytes: info.actual_available_allocation_units * unit,
                total_inodes: 0,
                free_inodes: 0,
                read_only: false,
            })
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

// Field order matters: `file` (its CLOSE) drops before the handle count, so
// the session cannot be closed between the two.
struct SmbRead {
    file: Option<FileGuard>,
    size: u64,
    pos: u64,
    /// The session's broken flag: a transport failure here retires it.
    broken: Arc<AtomicBool>,
    _open: HandleCount,
}

impl std::io::Read for SmbRead {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let file = self.file.as_ref().ok_or_else(|| std::io::Error::other("closed"))?;
        if self.pos >= self.size {
            return Ok(0);
        }
        let len = chunk_limit(buf.len());
        let n = file
            .get()
            .read_at(&mut buf[..len], self.pos)
            .map_err(|e| handle_err(e, &self.broken))?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl ReadHandle for SmbRead {
    fn size(&self) -> Option<u64> {
        Some(self.size)
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        let file = self.file.as_ref().ok_or_else(|| std::io::Error::other("closed"))?;
        let len = chunk_limit(buf.len());
        file.get()
            .read_at(&mut buf[..len], offset)
            .map_err(|e| handle_err(e, &self.broken))
    }
}

struct SmbWrite {
    file: Option<FileGuard>,
    pos: u64,
    /// The session's broken flag: a transport failure here retires it.
    broken: Arc<AtomicBool>,
    _open: HandleCount,
}

impl std::io::Write for SmbWrite {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let file = self.file.as_ref().ok_or_else(|| std::io::Error::other("closed"))?;
        let len = chunk_limit(buf.len());
        let n = file
            .get()
            .write_at(&buf[..len], self.pos)
            .map_err(|e| handle_err(e, &self.broken))?;
        self.pos += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl WriteHandle for SmbWrite {
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> std::io::Result<usize> {
        let file = self.file.as_ref().ok_or_else(|| std::io::Error::other("closed"))?;
        let len = chunk_limit(buf.len());
        // The SMB WRITE request carries its own offset; `pos` stays put.
        file.get()
            .write_at(&buf[..len], offset)
            .map_err(|e| handle_err(e, &self.broken))
    }

    fn finish(mut self: Box<Self>) -> Result<(), FsError> {
        if let Some(guard) = self.file.take() {
            guard.get().flush().map_err(|e| FsError::from_io(&e, None))?;
            if let Err(e) = guard.close() {
                if is_transport(&e) {
                    self.broken.store(true, Ordering::SeqCst);
                }
                return Err(e);
            }
        }
        Ok(())
    }

    fn sync(&mut self) -> Result<(), FsError> {
        if let Some(file) = &self.file {
            file.get().flush().map_err(|e| FsError::from_io(&e, None))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_config_uses_the_operation_timeout() {
        let c = NetConfig {
            connect_timeout: Duration::from_secs(5),
            op_timeout: Duration::from_secs(30),
            ..Default::default()
        };
        let cc = connection_config(&c, 445);
        assert_eq!(cc.port, Some(445));
        // Not the 5 s connect timeout: this value is also the receive timeout
        // of every request, and a 256 KiB write must fit inside it.
        assert_eq!(cc.timeout, Some(Duration::from_secs(30)));
    }

    #[test]
    fn the_hidden_attribute_sets_the_hidden_flag() {
        // Round-3 item 3: every SMB entry used to get StatFlags::empty(), so
        // a Windows-hidden file showed with "Hidden" off.
        let hidden = FileAttributes::new().with_hidden(true).with_archive(true);
        assert!(stat_flags(hidden).contains(fs_types::StatFlags::HIDDEN));
        let plain = FileAttributes::new().with_archive(true);
        assert!(!stat_flags(plain).contains(fs_types::StatFlags::HIDDEN));
        let dir = FileAttributes::new().with_directory(true).with_hidden(true);
        assert!(stat_flags(dir).contains(fs_types::StatFlags::HIDDEN));
    }

    #[test]
    fn smb_chunks_are_256_kib_and_capped() {
        assert_eq!(SMB_CHUNK, 256 * 1024);
        assert_eq!(chunk_limit(SMB_CHUNK), SMB_CHUNK);
        assert_eq!(chunk_limit(usize::MAX), SMB_CHUNK);
        assert_eq!(chunk_limit(10), 10);
    }

    #[test]
    fn delete_pending_is_not_gone() {
        // STATUS_DELETE_PENDING must never be reported as a successful remove.
        assert_eq!(gone_state(STATUS_DELETE_PENDING), GoneState::DeletePending);
        assert_eq!(gone_state(0xC000_0034), GoneState::Gone); // ObjectNameNotFound
        assert_eq!(gone_state(0xC000_003A), GoneState::Gone); // ObjectPathNotFound
        assert_eq!(gone_state(0), GoneState::Present);
        assert_eq!(map_status(STATUS_DELETE_PENDING), FsErrorKind::Busy);
    }

    #[test]
    fn a_dead_connection_is_a_transport_failure() {
        // 2026-12-16 phone regression: the receive timeout was mapped to
        // `Protocol` and not counted as a transport failure, so the dead
        // client stayed cached and every later call waited op_timeout again.
        let t = map_err(smb::Error::OperationTimeout(
            smb::error::TimedOutTask::ReceiveNextMessage,
            Duration::from_secs(30),
        ));
        assert_eq!(t.kind, FsErrorKind::Timeout);
        assert!(is_transport(&t));
        let nc = map_err(smb::Error::TransportError(smb::transport::TransportError::NotConnected));
        assert_eq!(nc.kind, FsErrorKind::Disconnected);
        assert!(is_transport(&nc));
        let gone = map_err(smb::Error::MessageProcessingError(
            "Failed to send message to worker!".into(),
        ));
        assert!(is_transport(&gone));
        assert!(is_transport(&map_err(smb::Error::ConnectionStopped)));
        // A server refusal is not.
        assert!(!is_transport(&map_err(smb::Error::UnexpectedMessageStatus(0xC000_0022))));
    }

    #[test]
    fn a_broken_session_is_replaced_before_the_next_request() {
        let s = SmbSession::new(Client::new(ClientConfig::default()));
        assert!(s.usable(), "a session that has not connected yet is usable");
        let broken = std::io::Error::from(handle_err(
            smb::Error::OperationTimeout(smb::error::TimedOutTask::ReceiveNextMessage, Duration::from_secs(1)),
            &s.broken,
        ));
        assert!(broken.to_string().contains("did not answer"));
        assert!(!s.usable(), "a handle's transport failure retires the session");
        // A non-transport handle error does not.
        let fine = SmbSession::new(Client::new(ClientConfig::default()));
        let _ = handle_err(smb::Error::UnexpectedMessageStatus(0xC000_0022), &fine.broken);
        assert!(fine.usable());
    }

    #[test]
    fn dropping_a_session_never_blocks() {
        // The session's Drop moves the client to a detached thread.
        let t = Instant::now();
        drop(SmbSession::new(Client::new(ClientConfig::default())));
        assert!(t.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn a_successful_probe_means_the_object_is_still_present() {
        // L-smb1: an open that succeeds proves the name is still there; only
        // NotFound means gone, and DELETE_PENDING stays pending.
        assert_eq!(classify_probe(None), GoneState::Present);
        assert_eq!(classify_probe(Some(0xC000_0034)), GoneState::Gone);
        assert_eq!(classify_probe(Some(0xC000_003A)), GoneState::Gone);
        assert_eq!(classify_probe(Some(STATUS_DELETE_PENDING)), GoneState::DeletePending);
        // Any other refusal is "present" rather than a false success.
        assert_eq!(classify_probe(Some(0xC000_0022)), GoneState::Present); // AccessDenied
    }

    fn test_backend() -> SmbBackend {
        let root = RootSpec::Smb {
            host: "127.0.0.1".into(),
            port: 445,
            user: "u".into(),
            domain: None,
        };
        SmbBackend::new(root, Arc::new(crate::StaticCredentials::new()), NetConfig::default())
            .unwrap()
    }

    fn named(name: &str) -> DirEntry {
        DirEntry::new(
            name.as_bytes().to_vec(),
            Stat {
                kind: FileKind::File,
                size: 1,
                blocks: None,
                mode: None,
                uid: None,
                gid: None,
                mtime_ns: None,
                atime_ns: None,
                btime_ns: None,
                ctime_ns: None,
                key: None,
                nlink: None,
                flags: fs_types::StatFlags::empty(),
                selinux: None,
                mime_hint: None,
            },
        )
    }

    #[test]
    fn an_idle_session_closes_only_when_nothing_uses_it() {
        // Round-3 item 4.  A client that never connected stands in for the
        // cached one (Client::new does not dial).
        let backend = test_backend();
        assert!(!backend.close_idle_session(Duration::ZERO), "no session, nothing to close");
        let cached = || Some(Arc::new(SmbSession::new(Client::new(ClientConfig::default()))));
        *backend.client.lock().unwrap() = cached();
        // Recently used: kept.
        assert!(!backend.close_idle_session(Duration::from_secs(3600)));
        // An open handle: kept (its CLOSE needs the connection).
        {
            let _open = HandleCount::new(&backend.open_handles);
            assert!(!backend.close_idle_session(Duration::ZERO));
        }
        // A call in flight holds the client: kept.
        let in_flight = backend.client.lock().unwrap().clone();
        assert!(!backend.close_idle_session(Duration::ZERO));
        drop(in_flight);
        // A call connecting holds the client lock across `probe_tcp`: the
        // sweep skips at once instead of waiting for it.
        std::thread::scope(|sc| {
            let (held_tx, held_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
            let b = &backend;
            sc.spawn(move || {
                let _g = b.client.lock().unwrap();
                held_tx.send(()).unwrap();
                let _ = release_rx.recv();
            });
            held_rx.recv().unwrap();
            let t = Instant::now();
            assert!(!backend.close_idle_session(Duration::ZERO));
            assert!(t.elapsed() < Duration::from_millis(200), "the sweep waited for a busy lock");
            release_tx.send(()).unwrap();
        });
        // Idle and unused: closed (its share set goes with it), so the next
        // call connects a new session.
        assert!(backend.close_idle_session(Duration::ZERO));
        assert!(backend.client.lock().unwrap().is_none());
    }

    #[test]
    fn a_retried_listing_delivers_each_name_exactly_once() {
        // M7: the first attempt dies with a transport error *before* it has
        // delivered anything; the retry succeeds.  The sink must see each name
        // once, not twice.
        let backend = test_backend();
        let token = fs_backend::CancelToken::new();
        let cx = OpCtx::new(&token);
        let attempts = std::cell::Cell::new(0u32);
        let mut delivered: Vec<String> = Vec::new();
        call_list(
            &backend,
            &cx,
            |_b| {
                let n = attempts.get();
                attempts.set(n + 1);
                if n == 0 {
                    return Err(FsError::with_message(
                        FsErrorKind::Disconnected,
                        "injected transport failure",
                    ));
                }
                Ok(vec![named("a.txt"), named("b.txt")])
            },
            &mut |e| {
                delivered.push(String::from_utf8_lossy(&e.name).into_owned());
                std::ops::ControlFlow::Continue(())
            },
        )
        .unwrap();
        assert_eq!(attempts.get(), 2, "exactly one retry");
        assert_eq!(delivered, ["a.txt", "b.txt"]);
    }
}
