//! Immich as a backend: the server's library browsed as virtual folders
//! (see [`vfs`]), originals streamed (with HTTP ranges for random access),
//! thumbnails from the server, and uploads.
//!
//! # Reachability
//! Every call first makes sure the server answered within the last
//! [`FRESH`]; if not, a TCP connect with the probe timeout (350 ms) decides.
//! Away from the tailnet a call therefore fails in about 350 ms instead of
//! waiting for the connect timeout.
//!
//! # Uploads
//! The job engine writes a copy under a hidden temp name, applies the
//! source's times to it and renames it to its final name.  Here the temp
//! "file" is a local staging file (in the configured staging directory); the
//! **rename** to the final name is the upload: SHA-1 first, then
//! `bulk-upload-check` (the server reports a duplicate by checksum and nothing
//! is sent), else a multipart upload; a file that lands in `Albums/<album>` is
//! then added to that album.  A write straight to a final name (the
//! documents provider) uploads when the handle is finished with content.
//! Copying an Immich asset into an album is the same rename with no bytes:
//! the asset is added to the album (`copy_native`).
//!
//! # Not here, on purpose
//! Nothing is ever deleted, changed or moved on the server: `remove` and
//! `rename` of a real asset are refused.  Only our own staging entries can be
//! removed.

pub mod api;
pub mod vfs;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fs_backend::{
    Backend, CopyOpts, Create, DirEntry, NativeCopy, OpCtx, ReadHandle, RenameFlags, SetAttrs,
    WriteHandle, WriteOpts,
};
use fs_types::{BPath, Caps, FsError, FsErrorKind, RootSpec, Stat};
use serde_json::{json, Value};

use crate::{CredentialProvider, NetConfig, Secret};
use api::Api;
use vfs::{Node, Row};

/// A server that answered this recently is not probed again.
pub const FRESH: Duration = Duration::from_secs(20);
/// A listing younger than this is served from memory.
pub const LIST_TTL: Duration = Duration::from_secs(30);
/// Name lookups (stat/open of one file) accept a listing this old.
pub const LOOKUP_TTL: Duration = Duration::from_secs(600);
/// Folders kept in memory.
const MAX_CACHED_DIRS: usize = 64;
/// Smart search: results per page and pages fetched.
const SMART_PAGE: u32 = 100;
const SMART_PAGES: u32 = 2;
/// File-name matches shown before the smart results of a search.
const NAME_HITS: u32 = 100;
/// Safety cap on the pages one folder may take (1000 assets each).
const MAX_PAGES: u32 = 200;

/// The prefix the job engine's temp names carry (`fs_backend::transfer`).
const TEMP_PREFIX: &[u8] = b".blazer-tmp-";

fn is_temp(p: &BPath) -> bool {
    p.file_name().is_some_and(|n| n.starts_with(TEMP_PREFIX))
}

struct Cached {
    rows: Arc<Vec<Row>>,
    at: Instant,
}

/// A file being written into the place: bytes in a local staging file, or an
/// existing asset that is being copied into an album.
struct Staged {
    file: Option<PathBuf>,
    existing: Option<String>,
    size: u64,
    mtime_ns: Option<i64>,
}

struct Inner {
    host: String,
    port: u16,
    root: RootSpec,
    creds: Arc<dyn CredentialProvider>,
    config: NetConfig,
    staging: PathBuf,
    api: Mutex<Option<(String, Arc<Api>)>>,
    last_ok: Mutex<Option<Instant>>,
    last_used: Mutex<Instant>,
    dirs: Mutex<HashMap<BPath, Cached>>,
    staged: Mutex<HashMap<BPath, Staged>>,
    queries: Mutex<Vec<String>>,
}

pub struct ImmichBackend {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for ImmichBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ImmichBackend({}:{})", self.inner.host, self.inner.port)
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn is_transport(e: &FsError) -> bool {
    matches!(e.kind, FsErrorKind::Timeout | FsErrorKind::Disconnected)
}

fn row_stat(r: &Row) -> Stat {
    let mut st = if r.dir { Stat::dir() } else { Stat::file(r.size) };
    st.mtime_ns = r.mtime_ns;
    st.mime_hint = r.mime.clone();
    st
}

/// The MIME type an upload is announced with (Immich itself decides by the
/// file's extension and content).
pub fn mime_of(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "avif" => "image/avif",
        "tif" | "tiff" => "image/tiff",
        "dng" => "image/x-adobe-dng",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "3gp" => "video/3gpp",
        "avi" => "video/x-msvideo",
        _ => "application/octet-stream",
    }
}

/// SHA-1 of a file, base64 (the form Immich's checksums take).
pub fn sha1_b64_of(path: &std::path::Path) -> Result<String, FsError> {
    use sha1::{Digest, Sha1};
    let mut f = std::fs::File::open(path).map_err(|e| FsError::from_io(&e, None))?;
    let mut h = Sha1::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| FsError::from_io(&e, None))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(data_encoding::BASE64.encode(&h.finalize()))
}

impl ImmichBackend {
    /// `staging`: a private folder the uploads are staged in (the app's cache
    /// directory).  `None` uses the system temp directory.
    pub fn new(
        root: RootSpec,
        creds: Arc<dyn CredentialProvider>,
        config: NetConfig,
        staging: Option<PathBuf>,
    ) -> Result<Self, FsError> {
        let RootSpec::Immich { host, port } = &root else {
            return Err(FsError::with_message(FsErrorKind::NotSupported, "not an Immich root"));
        };
        Ok(ImmichBackend {
            inner: Arc::new(Inner {
                host: host.clone(),
                port: *port,
                root: root.clone(),
                creds,
                config,
                staging: staging.unwrap_or_else(std::env::temp_dir),
                api: Mutex::new(None),
                last_ok: Mutex::new(None),
                last_used: Mutex::new(Instant::now()),
                dirs: Mutex::new(HashMap::new()),
                staged: Mutex::new(HashMap::new()),
                queries: Mutex::new(Vec::new()),
            }),
        })
    }

    /// The server's thumbnail of the asset at `p`: `large` = the preview
    /// (about 1440 px JPEG), else the small WebP.
    pub fn thumbnail(&self, p: &BPath, large: bool, cx: &OpCtx<'_>) -> Result<Vec<u8>, FsError> {
        let row = self.inner.asset_row(p, cx)?;
        let size = if large { "preview" } else { "thumbnail" };
        self.inner.call(cx, |api| api.thumbnail(&row.id, size))
    }

    /// The asset id behind a file path (for tests and diagnostics).
    pub fn asset_id(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<String, FsError> {
        Ok(self.inner.asset_row(p, cx)?.id)
    }

    /// One call to the server with the reachability guard (tests, the bridge's
    /// "test this key" button).
    pub fn check(&self, cx: &OpCtx<'_>) -> Result<String, FsError> {
        let v = self.inner.call(cx, |api| api.version())?;
        Ok(format!(
            "{}.{}.{}",
            v.get("major").and_then(Value::as_u64).unwrap_or(0),
            v.get("minor").and_then(Value::as_u64).unwrap_or(0),
            v.get("patch").and_then(Value::as_u64).unwrap_or(0)
        ))
    }

    /// Forget every cached listing and the API client (a changed key).
    pub fn disconnect(&self) {
        *lock(&self.inner.api) = None;
        *lock(&self.inner.last_ok) = None;
        lock(&self.inner.dirs).clear();
    }
}

impl Inner {
    fn key(&self) -> Result<String, FsError> {
        let c = self.creds.credentials(&self.root)?;
        match c.secret {
            Secret::Password(k) if !k.trim().is_empty() => Ok(k.trim().to_string()),
            _ => Err(FsError::with_message(FsErrorKind::AuthFailed, "no API key is configured for this Immich place")),
        }
    }

    fn api(&self) -> Result<Arc<Api>, FsError> {
        let key = self.key()?;
        let mut slot = lock(&self.api);
        if let Some((k, api)) = slot.as_ref() {
            if *k == key {
                return Ok(Arc::clone(api));
            }
        }
        let api = Arc::new(Api::new(&self.host, self.port, key.clone(), self.config.connect_timeout, self.config.op_timeout));
        *slot = Some((key, Arc::clone(&api)));
        Ok(api)
    }

    /// The reachability guard: fail in one probe timeout when the server is
    /// not there.
    fn reachable(&self) -> Result<(), FsError> {
        let fresh = lock(&self.last_ok).is_some_and(|t| t.elapsed() < FRESH);
        if fresh {
            return Ok(());
        }
        if crate::probe_tcp(&self.host, self.port, self.config.probe_timeout) {
            return Ok(());
        }
        Err(FsError::with_message(
            FsErrorKind::Timeout,
            format!("Immich at {}:{} is not reachable (away from the tailnet?)", self.host, self.port),
        ))
    }

    fn call<T>(&self, cx: &OpCtx<'_>, f: impl FnOnce(&Api) -> Result<T, FsError>) -> Result<T, FsError> {
        cx.check()?;
        *lock(&self.last_used) = Instant::now();
        let api = self.api()?;
        self.reachable()?;
        match f(&api) {
            Ok(v) => {
                *lock(&self.last_ok) = Some(Instant::now());
                Ok(v)
            }
            Err(e) => {
                if is_transport(&e) {
                    *lock(&self.last_ok) = None;
                }
                Err(e)
            }
        }
    }

    fn cached(&self, dir: &BPath, max_age: Duration) -> Option<Arc<Vec<Row>>> {
        let dirs = lock(&self.dirs);
        dirs.get(dir).filter(|c| c.at.elapsed() < max_age).map(|c| Arc::clone(&c.rows))
    }

    fn store(&self, dir: &BPath, rows: Vec<Row>) -> Arc<Vec<Row>> {
        let rows = Arc::new(rows);
        let mut dirs = lock(&self.dirs);
        if dirs.len() >= MAX_CACHED_DIRS && !dirs.contains_key(dir) {
            if let Some(oldest) = dirs.iter().min_by_key(|(_, c)| c.at).map(|(k, _)| k.clone()) {
                dirs.remove(&oldest);
            }
        }
        dirs.insert(dir.clone(), Cached { rows: Arc::clone(&rows), at: Instant::now() });
        rows
    }

    /// Drop the cached listings an upload into `dir` changes: the folder,
    /// the album list (counts) and everything under Timeline.
    fn invalidate_after_upload(&self, dir: &BPath) {
        let mut dirs = lock(&self.dirs);
        dirs.retain(|k, _| {
            let first = k.segments().first().map(|s| s.as_slice());
            k != dir && first != Some(vfs::TIMELINE.as_bytes()) && k.segments() != [vfs::ALBUMS.as_bytes().to_vec()]
        });
    }

    /// The rows of one folder, from memory when young enough.
    fn rows(&self, dir: &BPath, node: &Node, max_age: Duration, cx: &OpCtx<'_>) -> Result<Arc<Vec<Row>>, FsError> {
        // The top folder and the list of searches are made here, not
        // fetched: never cached, so a search just run is listed at once.
        if matches!(node, Node::Root | Node::Search) {
            return Ok(Arc::new(self.fetch(dir, node, cx)?));
        }
        if let Some(r) = self.cached(dir, max_age) {
            return Ok(r);
        }
        let rows = self.fetch(dir, node, cx)?;
        Ok(self.store(dir, rows))
    }

    fn sub(&self, dir: &BPath, name: &str) -> BPath {
        dir.join(name.as_bytes()).unwrap_or_else(|_| dir.clone())
    }

    /// The row of folder `name` inside `parent` (an album, a person, a year…).
    fn folder_row(&self, parent: &BPath, name: &str, cx: &OpCtx<'_>) -> Result<Row, FsError> {
        let pnode = vfs::parse(parent)?;
        let rows = self.rows(parent, &pnode, LOOKUP_TTL, cx)?;
        if let Some(r) = vfs::find(&rows, name.as_bytes()) {
            return Ok(r.clone());
        }
        // Maybe created since the listing was cached.
        let rows = self.rows_fresh(parent, &pnode, cx)?;
        vfs::find(&rows, name.as_bytes())
            .cloned()
            .ok_or_else(|| FsError::not_found(self.sub(parent, name)))
    }

    fn rows_fresh(&self, dir: &BPath, node: &Node, cx: &OpCtx<'_>) -> Result<Arc<Vec<Row>>, FsError> {
        let rows = self.fetch(dir, node, cx)?;
        Ok(self.store(dir, rows))
    }

    fn fetch(&self, dir: &BPath, node: &Node, cx: &OpCtx<'_>) -> Result<Vec<Row>, FsError> {
        match node {
            Node::Root => Ok(vfs::TOP.iter().map(|n| Row::folder(*n)).collect()),
            Node::Timeline | Node::Year(_) | Node::Archive | Node::ArchiveYear(_) => {
                let vis = if matches!(node, Node::Archive | Node::ArchiveYear(_)) { "archive" } else { "timeline" };
                let b = self.call(cx, |api| api.buckets(vis))?;
                let months = vfs::buckets(&b);
                let mut out: Vec<Row> = Vec::new();
                match node {
                    Node::Timeline | Node::Archive => {
                        let mut years: Vec<(i32, u64)> = Vec::new();
                        for (y, _, c) in months {
                            match years.iter_mut().find(|(yy, _)| *yy == y) {
                                Some(e) => e.1 += c,
                                None => years.push((y, c)),
                            }
                        }
                        for (y, c) in years {
                            out.push(Row {
                                mtime_ns: Some(vfs::folder_time_ns(y, 1, 1)),
                                count: Some(c),
                                ..Row::folder(format!("{y:04}"))
                            });
                        }
                    }
                    Node::Year(year) | Node::ArchiveYear(year) => {
                        for (y, m, c) in months.into_iter().filter(|(y, _, _)| y == year) {
                            out.push(Row {
                                mtime_ns: Some(vfs::folder_time_ns(y, m, 1)),
                                count: Some(c),
                                ..Row::folder(format!("{m:02}"))
                            });
                        }
                        if out.is_empty() {
                            return Err(FsError::not_found(dir.clone()));
                        }
                    }
                    _ => unreachable!(),
                }
                Ok(out)
            }
            Node::Month(y, m) | Node::ArchiveMonth(y, m) => {
                let vis = if matches!(node, Node::ArchiveMonth(..)) { "archive" } else { "timeline" };
                let (ny, nm) = vfs::next_month(*y, *m);
                // The timeline groups by the local date; the filter works on
                // the UTC instant, so ask one day wider and keep the month.
                let after = (vfs::days_from_civil(*y as i64, *m, 1) - 1) * 86_400_000_000_000;
                let before = (vfs::days_from_civil(ny as i64, nm, 1) + 1) * 86_400_000_000_000;
                let filter = json!({
                    "takenAfter": vfs::format_iso(after),
                    "takenBefore": vfs::format_iso(before),
                    "visibility": vis,
                    "order": "desc",
                });
                let want = (*y, *m);
                self.search_rows(&filter, cx, |v| {
                    v.get("localDateTime").and_then(Value::as_str).and_then(vfs::year_month_of) == Some(want)
                })
            }
            Node::Albums => {
                let v = self.call(cx, |api| api.albums())?;
                Ok(vfs::album_rows(&v))
            }
            Node::Album(name) => {
                let album = self.folder_row(&BPath::parse(b"/Albums")?, name, cx)?;
                self.search_rows(&json!({"albumIds": [album.id], "order": "desc"}), cx, |_| true)
            }
            Node::People => {
                let mut rows = Vec::new();
                for page in 1..=20u32 {
                    let v = self.call(cx, |api| api.people_page(page))?;
                    let (mut r, more) = vfs::people_rows(&v);
                    rows.append(&mut r);
                    if !more {
                        break;
                    }
                }
                vfs::disambiguate(&mut rows);
                Ok(rows)
            }
            Node::Person(name) => {
                let person = self.folder_row(&BPath::parse(b"/People")?, name, cx)?;
                self.search_rows(
                    &json!({"personIds": [person.id], "visibility": "timeline", "order": "desc"}),
                    cx,
                    |_| true,
                )
            }
            Node::Search => {
                Ok(lock(&self.queries).iter().map(|q| Row::folder(q.clone())).collect())
            }
            Node::Query(q) => {
                {
                    let mut qs = lock(&self.queries);
                    qs.retain(|x| x != q);
                    qs.insert(0, q.clone());
                    qs.truncate(20);
                }
                self.smart_rows(q, cx)
            }
            Node::Asset { .. } => Err(FsError::at(FsErrorKind::NotDir, Some(dir.clone()))),
        }
    }

    /// All pages of a metadata search, as unique file rows.
    fn search_rows(&self, filter: &Value, cx: &OpCtx<'_>, keep: impl Fn(&Value) -> bool) -> Result<Vec<Row>, FsError> {
        let mut rows = Vec::new();
        let mut page = "1".to_string();
        for _ in 0..MAX_PAGES {
            let v = self.call(cx, |api| api.metadata_page(filter, &page))?;
            let (items, next) = vfs::search_page(&v);
            rows.extend(items.iter().filter(|i| keep(i)).filter_map(vfs::asset_row));
            match next {
                Some(n) if n != page => page = n,
                _ => break,
            }
        }
        vfs::disambiguate(&mut rows);
        Ok(rows)
    }

    /// A search folder: file-name matches first (at most [`NAME_HITS`]; a
    /// query like `IMG_2024` means a name), then smart (CLIP) results by
    /// meaning, each asset once.  When the server cannot run smart search
    /// (its machine-learning service is down), the file-name search is all
    /// there is, without the cap.
    fn smart_rows(&self, q: &str, cx: &OpCtx<'_>) -> Result<Vec<Row>, FsError> {
        let named = self.call(cx, |api| api.name_page(q, NAME_HITS))?;
        let (items, _) = vfs::search_page(&named);
        let mut rows: Vec<Row> = items.iter().filter_map(vfs::asset_row).collect();
        let by_name = rows.len();
        let mut page = "1".to_string();
        for _ in 0..SMART_PAGES {
            let v = match self.call(cx, |api| api.smart_page(q, &page, SMART_PAGE)) {
                Ok(v) => v,
                Err(e) if rows.len() == by_name && matches!(&e.kind, FsErrorKind::Protocol(m) if m.starts_with("http 5")) => {
                    return self.search_rows(&json!({"originalFileName": q, "order": "desc"}), cx, |_| true);
                }
                Err(e) => return Err(e),
            };
            let (items, next) = vfs::search_page(&v);
            for r in items.iter().filter_map(vfs::asset_row) {
                if !rows[..by_name].iter().any(|n| n.id == r.id) {
                    rows.push(r);
                }
            }
            match next {
                Some(n) if n != page => page = n,
                _ => break,
            }
        }
        vfs::disambiguate(&mut rows);
        Ok(rows)
    }

    /// The row of the asset file at `p`.
    fn asset_row(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Row, FsError> {
        let Node::Asset { dir, name } = vfs::parse(p)? else {
            return Err(FsError::at(FsErrorKind::IsDir, Some(p.clone())));
        };
        let parent = p.parent().unwrap_or_else(BPath::root);
        let rows = self.rows(&parent, &dir, LOOKUP_TTL, cx)?;
        if let Some(r) = vfs::find(&rows, &name) {
            return Ok(r.clone());
        }
        let rows = self.rows_fresh(&parent, &dir, cx)?;
        vfs::find(&rows, &name).cloned().ok_or_else(|| FsError::not_found(p.clone()))
    }

    fn stat_node(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Stat, FsError> {
        if let Some(s) = lock(&self.staged).get(p) {
            let mut st = Stat::file(s.size);
            st.mtime_ns = s.mtime_ns;
            return Ok(st);
        }
        let node = vfs::parse(p)?;
        match &node {
            Node::Root | Node::Timeline | Node::Archive | Node::Albums | Node::People | Node::Search | Node::Query(_) => {
                Ok(Stat::dir())
            }
            Node::Year(_)
            | Node::Month(..)
            | Node::ArchiveYear(_)
            | Node::ArchiveMonth(..)
            | Node::Album(_)
            | Node::Person(_) => {
                let parent = p.parent().unwrap_or_else(BPath::root);
                let name = p.file_name_lossy();
                Ok(row_stat(&self.folder_row(&parent, &name, cx)?))
            }
            Node::Asset { .. } => Ok(row_stat(&self.asset_row(p, cx)?)),
        }
    }

    fn album_id(&self, name: &str, cx: &OpCtx<'_>) -> Result<String, FsError> {
        Ok(self.folder_row(&BPath::parse(b"/Albums")?, name, cx)?.id)
    }

    fn staging_file(&self) -> PathBuf {
        // Process-wide: the pane's and the provider's contexts each have a
        // backend, and both stage into the same cache folder.
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        self.staging.join(format!("immich-up-{}-{n}", std::process::id()))
    }

    fn discard(&self, p: &BPath) -> bool {
        let gone = lock(&self.staged).remove(p);
        match gone {
            Some(s) => {
                if let Some(f) = s.file {
                    let _ = std::fs::remove_file(f);
                }
                true
            }
            None => false,
        }
    }

    /// Publish the staged entry at `from` as the file `to`: upload (or reuse
    /// an existing asset) and add it to the album `to` is in.
    fn publish(&self, from: &BPath, to: &BPath, cx: &OpCtx<'_>) -> Result<String, FsError> {
        let Node::Asset { dir, name } = vfs::parse(to)? else {
            return Err(vfs::refused("Immich: an upload needs a file name"));
        };
        let Some(target) = dir.upload_target() else {
            return Err(vfs::refused("Immich: upload into Timeline or into an album"));
        };
        let name = String::from_utf8(name).map_err(|_| FsError::invalid_name("an Immich name is UTF-8"))?;
        let staged = lock(&self.staged).remove(from).ok_or_else(|| FsError::not_found(from.clone()))?;
        let result = (|| -> Result<String, FsError> {
            let album = match &target {
                Some(album) => Some(self.album_id(album, cx)?),
                None => None,
            };
            let id = match (&staged.existing, &staged.file) {
                (Some(id), _) => id.clone(),
                (None, Some(file)) => self.upload_file(file, &name, staged.mtime_ns, cx)?,
                (None, None) => return Err(vfs::refused("Immich: nothing to upload")),
            };
            if let Some(album) = album {
                self.call(cx, |api| api.add_to_album(&album, std::slice::from_ref(&id)))?;
            }
            Ok(id)
        })();
        if let Some(f) = &staged.file {
            let _ = std::fs::remove_file(f);
        }
        let parent = to.parent().unwrap_or_else(BPath::root);
        self.invalidate_after_upload(&parent);
        result
    }

    fn upload_file(&self, file: &std::path::Path, name: &str, mtime_ns: Option<i64>, cx: &OpCtx<'_>) -> Result<String, FsError> {
        let size = std::fs::metadata(file).map_err(|e| FsError::from_io(&e, None))?.len();
        if size == 0 {
            return Err(vfs::refused("Immich: an empty file cannot be uploaded"));
        }
        let sha = sha1_b64_of(file)?;
        cx.check()?;
        if let Some((id, trashed)) = self.call(cx, |api| api.check_duplicate(&sha))? {
            if trashed {
                return Err(FsError::with_message(
                    FsErrorKind::Exists,
                    "Immich already has this file in its trash; restore it there",
                ));
            }
            return Ok(id);
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(0);
        let when = vfs::format_iso(mtime_ns.unwrap_or(now));
        let device_asset_id = format!("blazer-{name}-{size}");
        let up = self.call(cx, |api| api.upload(file, name, mime_of(name), &device_asset_id, &when, &when, &sha))?;
        Ok(up.id)
    }

    /// Where a new file may be staged: the parent must take uploads, and the
    /// name must not be taken.
    fn check_new(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<(), FsError> {
        let parent = p.parent().ok_or_else(|| vfs::refused("Immich: not here"))?;
        let pnode = vfs::parse(&parent)?;
        if pnode.upload_target().is_none() {
            return Err(vfs::refused("Immich: upload into Timeline or into an album"));
        }
        if is_temp(p) {
            return Ok(());
        }
        if matches!(pnode, Node::Album(_) | Node::Month(..)) && self.asset_row(p, cx).is_ok() {
            return Err(FsError::at(FsErrorKind::Exists, Some(p.clone())));
        }
        Ok(())
    }
}

impl Backend for ImmichBackend {
    fn caps(&self, _at: &BPath) -> Caps {
        Caps::RANDOM_READ | Caps::SEEKABLE | Caps::RANDOM_WRITE
    }

    fn stat(&self, p: &BPath, _follow: bool, cx: &OpCtx<'_>) -> Result<Stat, FsError> {
        self.inner.stat_node(p, cx)
    }

    fn list(
        &self,
        dir: &BPath,
        cx: &OpCtx<'_>,
        sink: &mut dyn FnMut(DirEntry) -> ControlFlow<()>,
    ) -> Result<(), FsError> {
        let node = vfs::parse(dir)?;
        if !node.is_dir() {
            return Err(FsError::at(FsErrorKind::NotDir, Some(dir.clone())));
        }
        let rows = self.inner.rows(dir, &node, LIST_TTL, cx)?;
        for r in rows.iter() {
            if sink(DirEntry::new(r.name.as_bytes().to_vec(), row_stat(r))).is_break() {
                return Ok(());
            }
        }
        // Files being written into this folder (a provider document that has
        // no content yet), never the engine's hidden temps.
        let staged: Vec<(Vec<u8>, Stat)> = lock(&self.inner.staged)
            .iter()
            .filter(|(k, _)| k.parent().as_ref() == Some(dir) && !is_temp(k))
            .filter_map(|(k, s)| {
                let mut st = Stat::file(s.size);
                st.mtime_ns = s.mtime_ns;
                k.file_name().map(|n| (n.to_vec(), st))
            })
            .collect();
        for (name, st) in staged {
            if sink(DirEntry::new(name, st)).is_break() {
                break;
            }
        }
        Ok(())
    }

    fn read_link(&self, p: &BPath, _cx: &OpCtx<'_>) -> Result<Vec<u8>, FsError> {
        Err(FsError::at(FsErrorKind::NotSupported, Some(p.clone())))
    }

    fn open_read(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Box<dyn ReadHandle>, FsError> {
        if let Some(file) = lock(&self.inner.staged).get(p).and_then(|s| s.file.clone()) {
            let f = std::fs::File::open(&file).map_err(|e| FsError::from_io(&e, Some(p.clone())))?;
            return Ok(Box::new(LocalRead(f)));
        }
        let row = self.inner.asset_row(p, cx)?;
        // One guard check now; the stream itself fails on its own timeouts.
        self.inner.call(cx, |_| Ok(()))?;
        let api = self.inner.api()?;
        Ok(Box::new(AssetRead { api, id: row.id, size: row.size, pos: 0, body: None }))
    }

    fn open_write(&self, p: &BPath, o: WriteOpts, cx: &OpCtx<'_>) -> Result<Box<dyn WriteHandle>, FsError> {
        if o.append {
            return Err(vfs::refused("Immich: append is not supported"));
        }
        // Re-open a staged document (the provider writes after creating).
        let existing = lock(&self.inner.staged).get(p).map(|s| s.file.clone());
        if let Some(file) = existing {
            if o.create == Create::Exclusive {
                return Err(FsError::at(FsErrorKind::Exists, Some(p.clone())));
            }
            let file = file.ok_or_else(|| vfs::refused("Immich: this entry has no data"))?;
            let f = std::fs::OpenOptions::new()
                .write(true)
                .truncate(o.truncate)
                .open(&file)
                .map_err(|e| FsError::from_io(&e, Some(p.clone())))?;
            return Ok(Box::new(StagedWrite { inner: Arc::clone(&self.inner), path: p.clone(), file: Some(f), keep: true }));
        }
        if o.create == Create::Never {
            // A real asset is never changed.
            self.inner.asset_row(p, cx)?;
            return Err(vfs::refused("Immich: assets cannot be changed"));
        }
        self.inner.check_new(p, cx)?;
        std::fs::create_dir_all(&self.inner.staging).map_err(|e| FsError::from_io(&e, None))?;
        let file = self.inner.staging_file();
        let f = std::fs::OpenOptions::new()
            .write(true)
            .read(true)
            .create_new(true)
            .open(&file)
            .map_err(|e| FsError::from_io(&e, None))?;
        lock(&self.inner.staged).insert(
            p.clone(),
            Staged { file: Some(file), existing: None, size: 0, mtime_ns: None },
        );
        Ok(Box::new(StagedWrite { inner: Arc::clone(&self.inner), path: p.clone(), file: Some(f), keep: o.in_place }))
    }

    fn mkdir(&self, p: &BPath, _mode: Option<u32>, cx: &OpCtx<'_>) -> Result<(), FsError> {
        let node = vfs::parse(p)?;
        let Node::Album(name) = node else {
            return Err(vfs::refused("Immich: only albums can be created (a folder inside Albums)"));
        };
        let albums = BPath::parse(b"/Albums")?;
        let rows = self.inner.rows_fresh(&albums, &Node::Albums, cx)?;
        if vfs::find(&rows, name.as_bytes()).is_some() {
            return Err(FsError::at(FsErrorKind::Exists, Some(p.clone())));
        }
        self.inner.call(cx, |api| api.create_album(&name))?;
        lock(&self.inner.dirs).remove(&albums);
        Ok(())
    }

    fn remove(&self, p: &BPath, _is_dir: bool, _cx: &OpCtx<'_>) -> Result<(), FsError> {
        if self.inner.discard(p) {
            return Ok(());
        }
        Err(FsError::at(FsErrorKind::NotSupported, Some(p.clone()))
            .message("deleting from Immich is turned off in Blazer Files"))
    }

    fn rename(&self, from: &BPath, to: &BPath, f: RenameFlags, cx: &OpCtx<'_>) -> Result<(), FsError> {
        if !lock(&self.inner.staged).contains_key(from) {
            return Err(FsError::at(FsErrorKind::NotSupported, Some(from.clone()))
                .message("Immich assets cannot be renamed or moved (copy them)"));
        }
        if self.inner.asset_row(to, cx).is_ok() {
            if f.no_replace {
                return Err(FsError::at(FsErrorKind::Exists, Some(to.clone())));
            }
            return Err(vfs::refused("Immich: an asset cannot be replaced"));
        }
        self.inner.publish(from, to, cx).map(|_| ())
    }

    fn copy_native(
        &self,
        from: &BPath,
        to: &BPath,
        _o: &CopyOpts,
        cx: &OpCtx<'_>,
        prog: &mut dyn FnMut(u64),
    ) -> Result<NativeCopy, FsError> {
        // An asset copied inside the place: no bytes move, the server
        // only learns the new album.
        let Ok(row) = self.inner.asset_row(from, cx) else {
            return Ok(NativeCopy::Unsupported);
        };
        self.inner.check_new(to, cx)?;
        lock(&self.inner.staged).insert(
            to.clone(),
            Staged { file: None, existing: Some(row.id), size: row.size, mtime_ns: row.mtime_ns },
        );
        if !is_temp(to) {
            self.inner.publish(to, to, cx)?;
        }
        prog(row.size);
        Ok(NativeCopy::Done)
    }

    fn set_attrs(&self, p: &BPath, a: &SetAttrs, _follow: bool, _cx: &OpCtx<'_>) -> Result<(), FsError> {
        // A staged upload takes the source's time as its file date; anything
        // else on the server is left as it is (and that is not an error).
        if let Some(s) = lock(&self.inner.staged).get_mut(p) {
            if let Some(m) = a.mtime {
                s.mtime_ns = Some(m.sec.saturating_mul(1_000_000_000).saturating_add(m.nsec as i64));
            }
        }
        Ok(())
    }

    fn last_used(&self) -> Option<Instant> {
        Some(*lock(&self.inner.last_used))
    }

    /// Round-3 item 4: drop the HTTP client (and its pooled keep-alive
    /// connections) when idle and unused; an open stream holds a clone of it.
    /// Cached listings stay.
    fn close_idle_session(&self, idle_for: std::time::Duration) -> bool {
        if lock(&self.inner.last_used).elapsed() < idle_for {
            return false;
        }
        // Never wait for the lock (the sweep runs on another call's thread);
        // dropping the HTTP agent only closes pooled sockets (no request), so
        // it is dropped here, outside the lock.
        let mut slot = match self.inner.api.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::WouldBlock) => return false,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        };
        let taken = match slot.as_ref() {
            Some((_, api)) if Arc::strong_count(api) == 1 => slot.take(),
            _ => None,
        };
        drop(slot);
        taken.is_some()
    }

    fn refresh(&self, dir: Option<&BPath>) {
        let mut dirs = lock(&self.inner.dirs);
        match dir {
            Some(d) => {
                dirs.remove(d);
            }
            None => dirs.clear(),
        }
    }
}

struct LocalRead(std::fs::File);

impl Read for LocalRead {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

impl ReadHandle for LocalRead {
    fn size(&self) -> Option<u64> {
        self.0.metadata().ok().map(|m| m.len())
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        std::os::unix::fs::FileExt::read_at(&self.0, buf, offset)
    }
}

/// An original streamed from the server.  Sequential reads continue one
/// response; a read at another offset starts a new ranged request.
struct AssetRead {
    api: Arc<Api>,
    id: String,
    size: u64,
    pos: u64,
    body: Option<Box<dyn Read + Send>>,
}

impl AssetRead {
    fn open_at(&mut self, offset: u64) -> std::io::Result<()> {
        let (mut body, ranged) = self
            .api
            .original(&self.id, offset)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        if !ranged && offset > 0 {
            // The server ignored the range: skip to the offset.
            std::io::copy(&mut (&mut body).take(offset), &mut std::io::sink())?;
        }
        self.body = Some(body);
        self.pos = offset;
        Ok(())
    }
}

impl Read for AssetRead {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.body.is_none() {
            self.open_at(self.pos)?;
        }
        let n = self.body.as_mut().expect("opened above").read(buf)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl ReadHandle for AssetRead {
    fn size(&self) -> Option<u64> {
        (self.size > 0).then_some(self.size)
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.size > 0 && offset >= self.size {
            return Ok(0);
        }
        if self.body.is_none() || offset != self.pos {
            self.body = None;
            self.open_at(offset)?;
        }
        // Fill the whole buffer unless the file ends: the provider serves
        // this through a FUSE proxy fd, and FUSE reads a short read as the
        // end of the file (found on the phone: a 1642 B original came back
        // as the first 763 B, one HTTP body chunk).
        let mut done = 0;
        while done < buf.len() {
            match self.read(&mut buf[done..]) {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) if done > 0 => {
                    // Report what arrived; the next call reopens at `pos`.
                    self.body = None;
                    let _ = e;
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(done)
    }
}

/// A file being written into the place (see the module doc).
struct StagedWrite {
    inner: Arc<Inner>,
    path: BPath,
    file: Option<std::fs::File>,
    /// Keep the staged entry when the handle is dropped unfinished (a
    /// provider document edited in place).
    keep: bool,
}

impl StagedWrite {
    fn update_size(&self) {
        if let Some(f) = &self.file {
            if let Ok(m) = f.metadata() {
                if let Some(s) = lock(&self.inner.staged).get_mut(&self.path) {
                    s.size = m.len();
                }
            }
        }
    }
}

impl Write for StagedWrite {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let f = self.file.as_mut().ok_or_else(|| std::io::Error::other("closed"))?;
        f.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl WriteHandle for StagedWrite {
    fn finish(mut self: Box<Self>) -> Result<(), FsError> {
        self.update_size();
        self.file = None;
        self.keep = true;
        // The engine's temp is published by its rename; a document written
        // under its final name uploads now, once it has content.
        let size = lock(&self.inner.staged).get(&self.path).map(|s| s.size).unwrap_or(0);
        if !is_temp(&self.path) && size > 0 {
            let cancel = fs_backend::CancelToken::new();
            let cx = OpCtx::new(&cancel);
            self.inner.publish(&self.path, &self.path, &cx)?;
        }
        Ok(())
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> std::io::Result<usize> {
        let f = self.file.as_ref().ok_or_else(|| std::io::Error::other("closed"))?;
        let n = std::os::unix::fs::FileExt::write_at(f, buf, offset)?;
        Ok(n)
    }
}

impl Drop for StagedWrite {
    fn drop(&mut self) {
        if self.file.is_some() {
            self.update_size();
        }
        if !self.keep {
            self.inner.discard(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StaticCredentials;

    fn backend() -> ImmichBackend {
        // Port 1 on localhost: nothing listens, so every call must fail fast.
        let root = RootSpec::Immich { host: "127.0.0.1".into(), port: 1 };
        let mut c = StaticCredentials::new();
        c.add(root.clone(), crate::Credentials { username: "api".into(), secret: Secret::Password("k".into()) });
        // One staging folder per backend: the tests run in parallel.
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir()
            .join(format!("immich-unit-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        ImmichBackend::new(root, Arc::new(c), NetConfig::default(), Some(dir)).unwrap()
    }

    fn p(s: &str) -> BPath {
        BPath::parse(s.as_bytes()).unwrap()
    }

    #[test]
    fn an_idle_unused_http_client_is_dropped_and_comes_back() {
        // Round-3 item 4.
        let b = backend();
        let api = b.inner.api().unwrap();
        // In use (a stream holds the Arc): kept.
        assert!(!b.close_idle_session(std::time::Duration::ZERO));
        drop(api);
        // Not idle long enough: kept.
        assert!(!b.close_idle_session(std::time::Duration::from_secs(3600)));
        assert!(lock(&b.inner.api).is_some());
        assert!(b.close_idle_session(std::time::Duration::ZERO));
        assert!(lock(&b.inner.api).is_none());
        // The next call builds a new one.
        assert!(b.inner.api().is_ok());
    }

    #[test]
    fn root_lists_without_the_network() {
        let b = backend();
        let cancel = fs_backend::CancelToken::new();
        let cx = OpCtx::new(&cancel);
        let mut names = Vec::new();
        b.list(&BPath::root(), &cx, &mut |e| {
            names.push(String::from_utf8(e.name).unwrap());
            ControlFlow::Continue(())
        })
        .unwrap();
        assert_eq!(names, ["Timeline", "Albums", "People", "Search", "Archive"]);
        assert!(b.stat(&p("/Search/cats"), false, &cx).unwrap().kind.is_dir());
    }

    #[test]
    fn an_unreachable_server_fails_fast_with_a_timeout() {
        let b = backend();
        let cancel = fs_backend::CancelToken::new();
        let cx = OpCtx::new(&cancel);
        let t = Instant::now();
        let e = b.list(&p("/Albums"), &cx, &mut |_| ControlFlow::Continue(())).unwrap_err();
        assert_eq!(e.kind, FsErrorKind::Timeout);
        assert!(e.to_string().contains("not reachable"));
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn nothing_on_the_server_can_be_removed_or_moved() {
        let b = backend();
        let cancel = fs_backend::CancelToken::new();
        let cx = OpCtx::new(&cancel);
        let e = b.remove(&p("/Albums/a/x.jpg"), false, &cx).unwrap_err();
        assert_eq!(e.kind, FsErrorKind::NotSupported);
        let e = b.rename(&p("/Albums/a/x.jpg"), &p("/Albums/b/x.jpg"), RenameFlags::default(), &cx).unwrap_err();
        assert_eq!(e.kind, FsErrorKind::NotSupported);
        assert_eq!(b.mkdir(&p("/Timeline/2020"), None, &cx).unwrap_err().kind, FsErrorKind::NotSupported);
        // Uploads only go into Timeline or an album.
        let e = b.open_write(&p("/People/x/a.jpg"), WriteOpts::create_new(), &cx).err().unwrap();
        assert_eq!(e.kind, FsErrorKind::NotSupported);
    }

    #[test]
    fn a_staged_temp_is_written_stat_ed_and_discarded() {
        let b = backend();
        let cancel = fs_backend::CancelToken::new();
        let cx = OpCtx::new(&cancel);
        let tmp = p("/Timeline/.blazer-tmp-1-2-3");
        let mut w = b.open_write(&tmp, WriteOpts::create_new(), &cx).unwrap();
        w.write_all(b"hello").unwrap();
        w.finish().unwrap();
        assert_eq!(b.stat(&tmp, false, &cx).unwrap().size, 5);
        let mut s = String::new();
        b.open_read(&tmp, &cx).unwrap().read_to_string(&mut s).unwrap();
        assert_eq!(s, "hello");
        b.set_attrs(&tmp, &SetAttrs { mtime: Some(fs_types::TimeSpec::new(100, 0)), ..Default::default() }, false, &cx)
            .unwrap();
        assert_eq!(b.stat(&tmp, false, &cx).unwrap().mtime_ns, Some(100_000_000_000));
        // The engine's cleanup of a failed copy.
        b.remove(&tmp, false, &cx).unwrap();
        assert!(b.stat(&tmp, false, &cx).is_err());
    }

    #[test]
    fn an_unfinished_write_leaves_nothing_behind() {
        let b = backend();
        let cancel = fs_backend::CancelToken::new();
        let cx = OpCtx::new(&cancel);
        let tmp = p("/Timeline/.blazer-tmp-9");
        {
            let mut w = b.open_write(&tmp, WriteOpts::create_new(), &cx).unwrap();
            w.write_all(b"partial").unwrap();
        }
        assert!(lock(&b.inner.staged).is_empty());
        let left: Vec<_> = std::fs::read_dir(&b.inner.staging).map(|d| d.count()).into_iter().collect();
        assert_eq!(left, [0]);
    }

    #[test]
    fn mime_by_extension() {
        assert_eq!(mime_of("A.JPG"), "image/jpeg");
        assert_eq!(mime_of("clip.mov"), "video/quicktime");
        assert_eq!(mime_of("noext"), "application/octet-stream");
    }
}
