//! `fs-archive`: archives as browsable read-only roots, plus streaming
//! pack/extract used by the job engine.
//!
//! Reading: zip, tar, tar.gz, tar.zst, tar.xz, 7z and single-file .gz/.xz/.zst.
//! Writing: zip (optionally AES-256), tar, tar.gz, tar.zst.
//!
//! Design rules enforced here:
//! - entry data is **streamed** through a bounded channel; nothing is sized
//!   from a header and no entry is buffered whole (a 512 MiB entry costs a
//!   64 KiB window);
//! - extraction opens every component with `O_NOFOLLOW` relative to the target
//!   (via `Backend::write_beneath`), refuses file entries whose ancestor is a
//!   symlink entry, and creates symlinks only at the very end;
//! - existing files are never overwritten or deleted without a conflict
//!   prompt; replacement is temp + rename;
//! - cancellation returns a non-retryable error (never `Interrupted`, which
//!   `read_to_end` would retry forever);
//! - corrupt 7z input is caught (the lzma decoder can panic on mutations).

use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use fs_backend::{Backend, CancelToken, Create, DirEntry, OpCtx, ReadHandle, WriteOpts};
use fs_types::{BPath, Caps, FsError, FsErrorKind, FileKey, FileKind, Location, Stat};

pub mod cp437;

pub const MAX_LINK_TARGET: u64 = 4096;
const STREAM_CHUNK: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    Tar,
    TarGz,
    TarZst,
    TarXz,
    SevenZ,
    SingleGz,
    SingleXz,
    SingleZst,
}

fn format_of(name: &[u8]) -> Option<ArchiveFormat> {
    let lower: Vec<u8> = name.iter().map(|b| b.to_ascii_lowercase()).collect();
    // Android packages and Java archives are zip files: the app offers them
    // only through an explicit "Open as archive" (a plain tap installs/opens).
    const ZIP_LIKE: [&[u8]; 5] = [b".zip", b".apk", b".apks", b".xapk", b".jar"];
    if ZIP_LIKE.iter().any(|s| lower.ends_with(s)) {
        Some(ArchiveFormat::Zip)
    } else if lower.ends_with(b".tar") {
        Some(ArchiveFormat::Tar)
    } else if lower.ends_with(b".tar.gz") || lower.ends_with(b".tgz") {
        Some(ArchiveFormat::TarGz)
    } else if lower.ends_with(b".tar.zst") || lower.ends_with(b".tzst") {
        Some(ArchiveFormat::TarZst)
    } else if lower.ends_with(b".tar.xz") || lower.ends_with(b".txz") {
        Some(ArchiveFormat::TarXz)
    } else if lower.ends_with(b".7z") {
        Some(ArchiveFormat::SevenZ)
    } else if lower.ends_with(b".gz") {
        Some(ArchiveFormat::SingleGz)
    } else if lower.ends_with(b".xz") {
        Some(ArchiveFormat::SingleXz)
    } else if lower.ends_with(b".zst") {
        Some(ArchiveFormat::SingleZst)
    } else {
        None
    }
}

fn display_name(format: ArchiveFormat, archive_name: &[u8]) -> Vec<u8> {
    let mut n = archive_name.to_vec();
    let strip: &[&[u8]] = match format {
        ArchiveFormat::TarGz => &[b".tar.gz", b".tgz"],
        ArchiveFormat::TarZst => &[b".tar.zst", b".tzst"],
        ArchiveFormat::TarXz => &[b".tar.xz", b".txz"],
        ArchiveFormat::SingleGz => &[b".gz"],
        ArchiveFormat::SingleXz => &[b".xz"],
        ArchiveFormat::SingleZst => &[b".zst"],
        _ => &[],
    };
    for s in strip {
        if n.len() > s.len() && n[n.len() - s.len()..].eq_ignore_ascii_case(s) {
            n.truncate(n.len() - s.len());
            break;
        }
    }
    n
}

// ---------------------------------------------------------------------------
// Entry index

#[derive(Debug, Clone)]
enum EntrySource {
    Zip(usize),
    ZipEncrypted(usize),
    Tar(usize),
    SevenZ(usize),
    Single,
}

#[derive(Debug, Clone)]
pub struct ArchiveEntry {
    pub path: BPath,
    pub raw_name: Vec<u8>,
    pub kind: FileKind,
    pub size: u64,
    pub mtime_ns: Option<i64>,
    pub mode: Option<u32>,
    pub link: Option<Vec<u8>>,
    pub hardlink: bool,
    /// The raw name is unsafe (`..`, absolute): listing hides it, extraction
    /// asks Skip / Skip-all and counts it.
    pub bad: bool,
    source: EntrySource,
}

impl ArchiveEntry {
    pub fn segments(&self) -> Option<Vec<Vec<u8>>> {
        let mut out = Vec::new();
        for s in self.raw_name.split(|b| *b == b'/' || *b == b'\\') {
            match s {
                b"" | b"." => {}
                b".." => return None,
                s if s.contains(&0) => return None,
                s => out.push(s.to_vec()),
            }
        }
        if out.is_empty() || self.raw_name.first() == Some(&b'/') {
            None
        } else {
            Some(out)
        }
    }

    fn display_path(raw: &[u8]) -> Option<BPath> {
        if raw.is_empty() || raw[0] == b'/' || raw[0] == b'\\' {
            return None;
        }
        if raw.split(|b| *b == b'/' || *b == b'\\').any(|s| s == b"..") {
            return None;
        }
        let mut bytes = vec![b'/'];
        for b in raw {
            bytes.push(if *b == b'\\' { b'/' } else { *b });
        }
        BPath::parse_normalizing(&bytes).ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    size: u64,
    mtime_ns: Option<i64>,
    key: Option<FileKey>,
}

#[derive(Debug)]
struct Index {
    stamp: Stamp,
    entries: Vec<ArchiveEntry>,
}

#[derive(Clone)]
pub struct ArchiveBackend {
    outer: Location,
    outer_backend: Arc<dyn Backend>,
    index: Arc<Mutex<Option<Index>>>,
    password: Arc<Mutex<Option<String>>>,
}

impl ArchiveBackend {
    pub fn new(outer: Location, outer_backend: Arc<dyn Backend>) -> Self {
        ArchiveBackend {
            outer,
            outer_backend,
            index: Arc::new(Mutex::new(None)),
            password: Arc::new(Mutex::new(None)),
        }
    }

    pub fn outer(&self) -> &Location {
        &self.outer
    }

    pub fn set_password(&self, password: Option<String>) {
        *self.password.lock().unwrap() = password;
        *self.index.lock().unwrap() = None;
    }

    fn password(&self) -> Option<String> {
        self.password.lock().unwrap().clone()
    }

    fn format(&self) -> Result<ArchiveFormat, FsError> {
        format_of(self.outer.path.file_name().unwrap_or_default()).ok_or_else(|| {
            FsError::at(FsErrorKind::NotSupported, Some(self.outer.path.clone()))
                .message("unrecognised archive extension")
        })
    }

    fn stamp(&self, cx: &OpCtx<'_>) -> Result<Stamp, FsError> {
        let st = self.outer_backend.stat(&self.outer.path, true, cx)?;
        Ok(Stamp { size: st.size, mtime_ns: st.mtime_ns, key: st.key })
    }

    fn reader(&self, cx: &OpCtx<'_>) -> Result<BackendReader, FsError> {
        let handle = self.outer_backend.open_read(&self.outer.path, cx)?;
        let size = handle.size().unwrap_or(0);
        Ok(BackendReader {
            handle,
            pos: 0,
            size,
            cancel: cx.cancel.clone(),
            path: self.outer.path.clone(),
        })
    }

    fn ensure_index(&self, cx: &OpCtx<'_>) -> Result<(), FsError> {
        let stamp = self.stamp(cx)?;
        {
            let guard = self.index.lock().unwrap();
            if let Some(idx) = guard.as_ref() {
                if idx.stamp == stamp {
                    return Ok(());
                }
            }
        }
        let format = self.format()?;
        let entries = self.build_index(format, cx)?;
        *self.index.lock().unwrap() = Some(Index { stamp, entries });
        Ok(())
    }

    fn build_index(
        &self,
        format: ArchiveFormat,
        cx: &OpCtx<'_>,
    ) -> Result<Vec<ArchiveEntry>, FsError> {
        let password = self.password();
        let mut out = Vec::new();
        match format {
            ArchiveFormat::Zip => {
                let mut reader = self.reader(cx)?;
                let mut zip = zip::ZipArchive::new(&mut reader)
                    .map_err(|e| map_zip(e, &self.outer.path))?;
                for i in 0..zip.len() {
                    cx.check()?;
                    let f = zip
                        .by_index_raw(i)
                        .map_err(|e| map_zip(e, &self.outer.path))?;
                    let raw = f.name_raw().to_vec();
                    let display = f.name().as_bytes().to_vec();
                    let kind = if f.is_dir() {
                        FileKind::Dir
                    } else if f.unix_mode().map(|m| m & 0o170000 == 0o120000).unwrap_or(false) {
                        FileKind::Symlink
                    } else {
                        FileKind::File
                    };
                    let encrypted = f.encrypted();
                    let size = f.size();
                    let mtime_ns = zip_entry_mtime_ns(&f);
                    let mode = f.unix_mode();
                    drop(f);
                    let path = ArchiveEntry::display_path(&display);
                    let bad = path.is_none();
                    let path = path.unwrap_or_else(BPath::root);
                    let mut entry = ArchiveEntry {
                        path,
                        raw_name: raw,
                        kind,
                        size,
                        mtime_ns,
                        mode,
                        link: None,
                        hardlink: false,
                        bad,
                        source: if encrypted {
                            EntrySource::ZipEncrypted(i)
                        } else {
                            EntrySource::Zip(i)
                        },
                    };
                    if kind == FileKind::Symlink && !encrypted {
                        // Bounded link-target read (R3): a "symlink" entry that
                        // decompresses to gigabytes must not be buffered.
                        if let Ok((mut data, _)) = zip_by_index(&mut zip, i, password.as_deref()) {
                            let mut v = Vec::new();
                            let _ = data
                                .by_ref()
                                .take(MAX_LINK_TARGET + 1)
                                .read_to_end(&mut v);
                            if v.len() as u64 > MAX_LINK_TARGET {
                                // R3 nit: reject an over-long target instead of
                                // silently truncating it.
                                entry.bad = true;
                                entry.link = None;
                            } else {
                                entry.link = Some(v);
                            }
                        }
                    }
                    out.push(entry);
                }
            }
            ArchiveFormat::Tar
            | ArchiveFormat::TarGz
            | ArchiveFormat::TarZst
            | ArchiveFormat::TarXz => {
                let reader = self.reader(cx)?;
                let stream = decompress_stream(format, reader, cx)?;
                let mut archive = tar::Archive::new(stream);
                let entries = archive
                    .entries()
                    .map_err(|e| map_io(e, &self.outer.path))?;
                for (ordinal, entry) in entries.enumerate() {
                    cx.check()?;
                    let entry = entry.map_err(|e| map_io(e, &self.outer.path))?;
                    let header = entry.header();
                    let raw = entry.path_bytes().to_vec();
                    let hardlink = header.entry_type() == tar::EntryType::Link;
                    let kind = match header.entry_type() {
                        tar::EntryType::Directory => FileKind::Dir,
                        tar::EntryType::Symlink => FileKind::Symlink,
                        tar::EntryType::Link => FileKind::File,
                        tar::EntryType::Fifo => FileKind::Fifo,
                        tar::EntryType::Char => FileKind::Chr,
                        tar::EntryType::Block => FileKind::Blk,
                        _ => FileKind::File,
                    };
                    let link = entry.link_name_bytes().map(|b| b.to_vec());
                    let size = entry.size();
                    let mtime_ns = header.mtime().ok().map(|s| s as i64 * 1_000_000_000);
                    let mode = header.mode().ok();
                    let path = ArchiveEntry::display_path(&raw);
                    let bad = path.is_none();
                    out.push(ArchiveEntry {
                        path: path.unwrap_or_else(BPath::root),
                        raw_name: raw,
                        kind,
                        size,
                        mtime_ns,
                        mode,
                        link,
                        hardlink,
                        bad,
                        source: EntrySource::Tar(ordinal),
                    });
                }
                let sizes: std::collections::HashMap<Vec<u8>, u64> = out
                    .iter()
                    .filter(|e| !e.hardlink)
                    .map(|e| (e.raw_name.clone(), e.size))
                    .collect();
                for e in &mut out {
                    if e.hardlink {
                        if let Some(sz) = e.link.as_ref().and_then(|l| sizes.get(l)) {
                            e.size = *sz;
                        }
                    }
                }
            }
            ArchiveFormat::SevenZ => {
                let reader = self.reader(cx)?;
                let pwd = password.unwrap_or_default();
                let len = self.outer_backend.stat(&self.outer.path, true, cx)?.size;
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    sevenz_entries(reader, len, &pwd, cx)
                }));
                match result {
                    Ok(Ok(mut v)) => out.append(&mut v),
                    Ok(Err(e)) => return Err(e),
                    Err(_) => {
                        return Err(FsError::at(
                            FsErrorKind::Protocol("corrupt 7z".into()),
                            Some(self.outer.path.clone()),
                        ))
                    }
                }
            }
            ArchiveFormat::SingleGz | ArchiveFormat::SingleXz | ArchiveFormat::SingleZst => {
                let name = display_name(format, self.outer.path.file_name().unwrap_or_default());
                let path = ArchiveEntry::display_path(&name);
                let bad = path.is_none();
                // R7: a gzip trailer carries ISIZE (mod 2^32), which is a far
                // better progress hint than 0.  xz/zstd without a known frame
                // content size stay 0 ("unknown").
                let size = if format == ArchiveFormat::SingleGz {
                    self.gzip_isize(cx).unwrap_or(0)
                } else {
                    0
                };
                out.push(ArchiveEntry {
                    path: path.unwrap_or_else(BPath::root),
                    raw_name: name,
                    kind: FileKind::File,
                    size,
                    mtime_ns: None,
                    mode: None,
                    link: None,
                    hardlink: false,
                    bad,
                    source: EntrySource::Single,
                });
            }
        }
        Ok(out)
    }

    pub fn entries(&self, cx: &OpCtx<'_>) -> Result<Vec<ArchiveEntry>, FsError> {
        self.ensure_index(cx)?;
        Ok(self
            .index
            .lock()
            .unwrap()
            .as_ref()
            .map(|i| i.entries.clone())
            .unwrap_or_default())
    }

    /// Entries as shown in a listing (unsafe names hidden).
    pub fn listed_entries(&self, cx: &OpCtx<'_>) -> Result<Vec<ArchiveEntry>, FsError> {
        Ok(self.entries(cx)?.into_iter().filter(|e| !e.bad).collect())
    }

    /// Run f over the index without cloning the whole entry list
    /// (L-perf2: browsing a 50k-entry archive was O(N) per call).
    fn with_entries<R>(
        &self,
        cx: &OpCtx<'_>,
        f: impl FnOnce(&[ArchiveEntry]) -> R,
    ) -> Result<R, FsError> {
        self.ensure_index(cx)?;
        let guard = self.index.lock().unwrap();
        let entries: &[ArchiveEntry] = guard.as_ref().map(|i| i.entries.as_slice()).unwrap_or(&[]);
        Ok(f(entries))
    }

    pub fn raw_name(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Vec<u8>, FsError> {
        // The last member of a name wins, as on extraction (tar appends).
        self.with_entries(cx, |es| {
            es.iter()
                .rev()
                .find(|e| !e.bad && e.path == *p)
                .map(|e| e.raw_name.clone())
        })?
        .ok_or_else(|| FsError::not_found(p.clone()))
    }

    fn entry_by_path(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<ArchiveEntry, FsError> {
        self.with_entries(cx, |es| {
            es.iter()
                .rev()
                .find(|e| !e.bad && e.path == *p)
                .cloned()
        })?
        .ok_or_else(|| FsError::not_found(p.clone()))
    }

    fn resolve_hardlink(&self, e: &ArchiveEntry, cx: &OpCtx<'_>) -> Result<ArchiveEntry, FsError> {
        if !e.hardlink {
            return Ok(e.clone());
        }
        let target = e.link.clone().unwrap_or_default();
        self.with_entries(cx, |es| {
            es.iter()
                .find(|x| x.raw_name == target && !x.hardlink)
                .cloned()
        })?
        .ok_or_else(|| {
            FsError::at(FsErrorKind::NotFound, Some(e.path.clone()))
                .message("tar hardlink target is missing")
        })
    }

    /// Stream one entry.  The returned handle owns a producer thread; data is
    /// limited to a 64 KiB window, never the declared size.
    pub fn open_stream(
        &self,
        e: &ArchiveEntry,
        cx: &OpCtx<'_>,
    ) -> Result<Box<dyn ReadHandle>, FsError> {
        if e.kind == FileKind::Dir {
            return Err(FsError::at(FsErrorKind::IsDir, Some(e.path.clone())));
        }
        if matches!(e.source, EntrySource::ZipEncrypted(_)) && self.password().is_none() {
            return Err(FsError::at(
                FsErrorKind::PasswordRequired,
                Some(e.path.clone()),
            ));
        }
        let e = self.resolve_hardlink(e, cx)?;
        let handle = StreamRead::start(self.clone(), e, cx.cancel.clone())?;
        Ok(Box::new(handle))
    }

    /// Convenience used by tests: read up to `n` bytes at `offset`.
    pub fn read_entry_range(
        &self,
        e: &ArchiveEntry,
        offset: u64,
        n: usize,
        cx: &OpCtx<'_>,
    ) -> Result<Vec<u8>, FsError> {
        let mut h = self.open_stream(e, cx)?;
        let mut buf = vec![0u8; n];
        let read = h
            .read_at(offset, &mut buf)
            .map_err(|err| FsError::from_io(&err, Some(e.path.clone())))?;
        buf.truncate(read);
        Ok(buf)
    }
}

// ---------------------------------------------------------------------------
// Streaming handle

struct StreamRead {
    rx: Receiver<Result<Vec<u8>, String>>,
    buf: Vec<u8>,
    buf_pos: usize,
    pos: u64,
    size: u64,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    backend: ArchiveBackend,
    entry: ArchiveEntry,
    token: CancelToken,
    stamp: Stamp,
}

impl StreamRead {
    fn start(
        backend: ArchiveBackend,
        entry: ArchiveEntry,
        token: CancelToken,
    ) -> Result<StreamRead, FsError> {
        // B8: pin the outer archive identity for the lifetime of this handle.
        let stamp = {
            let cx = OpCtx::new(&token);
            backend.stamp(&cx)?
        };
        let (rx, stop, join) =
            spawn_producer(backend.clone(), entry.clone(), token.clone(), stamp.clone())?;
        Ok(StreamRead {
            rx,
            buf: Vec::new(),
            buf_pos: 0,
            pos: 0,
            size: entry.size,
            stop,
            join: Some(join),
            backend,
            entry,
            token,
            stamp,
        })
    }

    fn restart(&mut self) -> std::io::Result<()> {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        let (rx, stop, join) = spawn_producer(
            self.backend.clone(),
            self.entry.clone(),
            self.token.clone(),
            self.stamp.clone(),
        )
        .map_err(|e| std::io::Error::other(e.to_string()))?;
        self.rx = rx;
        self.stop = stop;
        self.join = Some(join);
        self.buf.clear();
        self.buf_pos = 0;
        self.pos = 0;
        Ok(())
    }

    fn next_chunk(&mut self) -> std::io::Result<usize> {
        match self.rx.recv() {
            Ok(Ok(data)) => {
                self.buf = data;
                self.buf_pos = 0;
                Ok(self.buf.len())
            }
            Ok(Err(msg)) => Err(std::io::Error::other(msg)),
            Err(_) => Ok(0),
        }
    }
}

impl Read for StreamRead {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.token.is_cancelled() {
            return Err(std::io::Error::other("blazer-cancelled"));
        }
        if self.buf_pos >= self.buf.len() && self.next_chunk()? == 0 {
            return Ok(0);
        }
        let n = (self.buf.len() - self.buf_pos).min(out.len());
        out[..n].copy_from_slice(&self.buf[self.buf_pos..self.buf_pos + n]);
        self.buf_pos += n;
        self.pos += n as u64;
        Ok(n)
    }
}

impl ReadHandle for StreamRead {
    fn size(&self) -> Option<u64> {
        Some(self.size)
    }

    fn read_at(&mut self, offset: u64, out: &mut [u8]) -> std::io::Result<usize> {
        if offset < self.pos {
            self.restart()?;
        }
        while self.pos < offset {
            let mut sink = [0u8; 8192];
            let want = (offset - self.pos).min(sink.len() as u64) as usize;
            let n = self.read(&mut sink[..want])?;
            if n == 0 {
                return Ok(0);
            }
        }
        self.read(out)
    }
}

impl Drop for StreamRead {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[allow(clippy::type_complexity)]
fn spawn_producer(
    backend: ArchiveBackend,
    entry: ArchiveEntry,
    token: CancelToken,
    stamp: Stamp,
) -> Result<(Receiver<Result<Vec<u8>, String>>, Arc<AtomicBool>, JoinHandle<()>), FsError> {
    let (tx, rx) = sync_channel::<Result<Vec<u8>, String>>(4);
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = Arc::clone(&stop);
    let join = std::thread::Builder::new()
        .name("blazer-archive-read".into())
        .spawn(move || {
            if let Err(e) = produce(&backend, &entry, &token, &stamp, &stop2, &tx) {
                let _ = tx.send(Err(e));
            }
        })
        .map_err(|e| FsError::with_message(FsErrorKind::Io { errno: 0 }, e.to_string()))?;
    Ok((rx, stop, join))
}

fn produce(
    backend: &ArchiveBackend,
    entry: &ArchiveEntry,
    token: &CancelToken,
    stamp: &Stamp,
    stop: &AtomicBool,
    tx: &SyncSender<Result<Vec<u8>, String>>,
) -> Result<(), String> {
    let cx = token.clone();
    let ocx = OpCtx::new(&cx);
    // B8: if a download rewrote the archive, ordinals now address different
    // entries; fail instead of writing the wrong name.
    if backend.stamp(&ocx).map_err(|e| e.to_string())? != *stamp {
        return Err("archive changed while reading".into());
    }
    let password = backend.password();
    let send = |data: &[u8]| -> Result<(), String> {
        if stop.load(Ordering::SeqCst) {
            return Err("stopped".into());
        }
        tx.send(Ok(data.to_vec())).map_err(|_| "reader closed".to_string())
    };
    match &entry.source {
        EntrySource::Zip(i) | EntrySource::ZipEncrypted(i) => {
            let mut reader = backend
                .reader(&ocx)
                .map_err(|e| e.to_string())?;
            let mut zip = zip::ZipArchive::new(&mut reader).map_err(|e| e.to_string())?;
            let (mut data, _) = zip_by_index(&mut zip, *i, password.as_deref())
                .map_err(|e| e.to_string())?;
            let mut buf = vec![0u8; STREAM_CHUNK];
            loop {
                if token.is_cancelled() {
                    return Err("blazer-cancelled".into());
                }
                let n = data.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                send(&buf[..n])?;
            }
        }
        EntrySource::Tar(ordinal) => {
            let reader = backend.reader(&ocx).map_err(|e| e.to_string())?;
            let format = backend.format().map_err(|e| e.to_string())?;
            let stream = decompress_stream(format, reader, &ocx).map_err(|e| e.to_string())?;
            let mut archive = tar::Archive::new(stream);
            let entries = archive.entries().map_err(|e| e.to_string())?;
            for (i, entry) in entries.enumerate() {
                if token.is_cancelled() {
                    return Err("blazer-cancelled".into());
                }
                let mut entry = entry.map_err(|e| e.to_string())?;
                if i == *ordinal {
                    let mut buf = vec![0u8; STREAM_CHUNK];
                    loop {
                        if token.is_cancelled() {
                            return Err("blazer-cancelled".into());
                        }
                        let n = entry.read(&mut buf).map_err(|e| e.to_string())?;
                        if n == 0 {
                            return Ok(());
                        }
                        send(&buf[..n])?;
                    }
                }
            }
        }
        EntrySource::SevenZ(ordinal) => {
            let reader = backend.reader(&ocx).map_err(|e| e.to_string())?;
            let len = backend.outer_size(&ocx).map_err(|e| e.to_string())?;
            let pwd = password.unwrap_or_default();
            let (tx2, stop2, token2) = (tx, stop, token);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut seven = sevenz_rust::SevenZReader::new(
                    reader,
                    len,
                    sevenz_rust::Password::from(pwd.as_str()),
                )?;
                let mut i = 0usize;
                seven.for_each_entries(|_e, data| {
                    if i != *ordinal {
                        i += 1;
                        return Ok(true);
                    }
                    let mut buf = vec![0u8; STREAM_CHUNK];
                    loop {
                        if token2.is_cancelled() {
                            return Err(sevenz_rust::Error::Other("blazer-cancelled".into()));
                        }
                        let n = data
                            .read(&mut buf)
                            .map_err(sevenz_rust::Error::io)?;
                        if n == 0 {
                            break;
                        }
                        if stop2.load(Ordering::SeqCst) {
                            return Ok(false);
                        }
                        tx2.send(Ok(buf[..n].to_vec()))
                            .map_err(|_| sevenz_rust::Error::Other("reader closed".into()))?;
                    }
                    Ok(false)
                })?;
                Ok::<_, sevenz_rust::Error>(())
            }));
            match result {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return Err(e.to_string()),
                Err(_) => return Err("corrupt 7z".into()),
            }
        }
        EntrySource::Single => {
            let reader = backend.reader(&ocx).map_err(|e| e.to_string())?;
            let format = backend.format().map_err(|e| e.to_string())?;
            let mut decoder = open_single(format, reader).map_err(|e| e.to_string())?;
            let mut buf = vec![0u8; STREAM_CHUNK];
            loop {
                if token.is_cancelled() {
                    return Err("blazer-cancelled".into());
                }
                let n = decoder.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                send(&buf[..n])?;
            }
        }
    }
    Ok(())
}

impl ArchiveBackend {
    fn ensure_unchanged(&self, stamp: &Stamp, cx: &OpCtx<'_>) -> Result<(), FsError> {
        if self.stamp(cx)? != *stamp {
            return Err(FsError::at(
                FsErrorKind::Protocol("the archive changed while extracting".into()),
                Some(self.outer.path.clone()),
            ));
        }
        Ok(())
    }

    fn gzip_isize(&self, cx: &OpCtx<'_>) -> Result<u64, FsError> {
        let len = self.outer_size(cx)?;
        if len < 4 {
            return Ok(0);
        }
        let mut r = self.reader(cx)?;
        r.seek(SeekFrom::End(-4))
            .map_err(|e| FsError::from_io(&e, Some(self.outer.path.clone())))?;
        let mut b = [0u8; 4];
        r.read_exact(&mut b)
            .map_err(|e| FsError::from_io(&e, Some(self.outer.path.clone())))?;
        Ok(u32::from_le_bytes(b) as u64)
    }

    fn outer_size(&self, cx: &OpCtx<'_>) -> Result<u64, FsError> {
        Ok(self.outer_backend.stat(&self.outer.path, true, cx)?.size)
    }
}

fn sevenz_entries(
    reader: BackendReader,
    len: u64,
    password: &str,
    cx: &OpCtx<'_>,
) -> Result<Vec<ArchiveEntry>, FsError> {
    let mut seven = sevenz_rust::SevenZReader::new(
        reader,
        len,
        sevenz_rust::Password::from(password),
    )
    .map_err(|e| map_sevenz(e, &BPath::root()))?;
    let mut out = Vec::new();
    let mut ordinal = 0usize;
    seven
        .for_each_entries(|entry, _data| {
            if cx.check().is_err() {
                return Err(sevenz_rust::Error::Other("cancelled".into()));
            }
            let name = entry.name().as_bytes().to_vec();
            let path = ArchiveEntry::display_path(&name);
            let bad = path.is_none();
            out.push(ArchiveEntry {
                path: path.unwrap_or_else(BPath::root),
                raw_name: name,
                kind: if entry.is_directory() {
                    FileKind::Dir
                } else {
                    FileKind::File
                },
                size: entry.size(),
                mtime_ns: Some(sevenz_time_ns(entry.last_modified_date().to_raw())),
                mode: None,
                link: None,
                hardlink: false,
                bad,
                source: EntrySource::SevenZ(ordinal),
            });
            ordinal += 1;
            Ok(true)
        })
        .map_err(|e| map_sevenz(e, &BPath::root()))?;
    Ok(out)
}

fn open_single(format: ArchiveFormat, reader: BackendReader) -> Result<Box<dyn Read>, FsError> {
    match format {
        ArchiveFormat::SingleGz => Ok(Box::new(flate2::read::MultiGzDecoder::new(reader))),
        ArchiveFormat::SingleXz => xz_decoder(reader),
        ArchiveFormat::SingleZst => Ok(Box::new(
            zstd::stream::read::Decoder::new(reader)
                .map_err(|e| FsError::with_message(FsErrorKind::Protocol(e.to_string()), "zstd"))?,
        )),
        _ => Err(FsError::not_supported()),
    }
}

/// Streaming XZ with a hard 64 MiB dictionary/decoder budget: a crafted
/// header cannot ask liblzma for gigabytes.
fn xz_decoder(reader: BackendReader) -> Result<Box<dyn Read>, FsError> {
    let stream = xz2::stream::Stream::new_stream_decoder(64 << 20, 0x08)
        .map_err(|e| FsError::with_message(FsErrorKind::Protocol(format!("xz: {e}")), "xz"))?;
    Ok(Box::new(xz2::read::XzDecoder::new_stream(reader, stream)))
}

fn decompress_stream(
    format: ArchiveFormat,
    reader: BackendReader,
    _cx: &OpCtx<'_>,
) -> Result<Box<dyn Read>, FsError> {
    match format {
        ArchiveFormat::Tar => Ok(Box::new(reader)),
        ArchiveFormat::TarGz => Ok(Box::new(flate2::read::MultiGzDecoder::new(reader))),
        ArchiveFormat::TarZst => Ok(Box::new(
            zstd::stream::read::Decoder::new(reader)
                .map_err(|e| FsError::with_message(FsErrorKind::Protocol(e.to_string()), "zstd"))?,
        )),
        ArchiveFormat::TarXz => xz_decoder(reader),
        _ => Err(FsError::not_supported()),
    }
}

// ---------------------------------------------------------------------------
// Backend impl

impl Backend for ArchiveBackend {
    fn caps(&self, _at: &BPath) -> Caps {
        Caps::READ_ONLY | Caps::SEEKABLE
    }

    fn stat(&self, p: &BPath, _follow: bool, cx: &OpCtx<'_>) -> Result<Stat, FsError> {
        if p.is_root() {
            return Ok(Stat::dir());
        }
        self.with_entries(cx, |entries| {
            if let Some(e) = entries.iter().find(|e| !e.bad && e.path == *p) {
                return Ok(Stat {
                    kind: e.kind,
                    size: e.size,
                    blocks: None,
                    mode: e.mode,
                    uid: None,
                    gid: None,
                    mtime_ns: e.mtime_ns,
                    atime_ns: None,
                    btime_ns: None,
                    ctime_ns: None,
                    key: None,
                    nlink: None,
                    flags: fs_types::StatFlags::empty(),
                    selinux: None,
                    mime_hint: None,
                });
            }
            if entries.iter().any(|e| !e.bad && e.path.starts_with(p)) {
                return Ok(Stat::dir());
            }
            Err(FsError::not_found(p.clone()))
        })?
    }

    fn list(
        &self,
        dir: &BPath,
        cx: &OpCtx<'_>,
        sink: &mut dyn FnMut(DirEntry) -> std::ops::ControlFlow<()>,
    ) -> Result<(), FsError> {
        self.with_entries(cx, |entries| -> Result<(), FsError> {
            // One row per name.  A folder is often both an explicit entry
            // (`trip/`) and implied by the entries below it (`trip/a.jpg`),
            // in either order; an archive may also hold the same member twice
            // (tar appends), where the later one is what extraction leaves.
            // So collect first: an explicit entry replaces an implied folder
            // or an earlier member of the same name, an implied folder never
            // replaces anything, and the order is first appearance.
            let mut rows: Vec<DirEntry> = Vec::new();
            let mut at: std::collections::HashMap<Vec<u8>, usize> =
                std::collections::HashMap::new();
            for e in entries {
                if e.bad || e.path == *dir {
                    continue;
                }
                let Some(parent) = e.path.parent() else { continue };
                if parent != *dir {
                    if e.path.starts_with(dir) && e.path.depth() > dir.depth() + 1 {
                        let name = e.path.segments()[dir.depth()].clone();
                        if !at.contains_key(&name) {
                            at.insert(name.clone(), rows.len());
                            rows.push(DirEntry::new(name, Stat::dir()));
                        }
                    }
                    continue;
                }
                let name = e.path.file_name().unwrap_or_default().to_vec();
                let mut de = DirEntry::new(
                    name.clone(),
                    Stat {
                        kind: e.kind,
                        size: e.size,
                        mode: e.mode,
                        mtime_ns: e.mtime_ns,
                        ..Default::default()
                    },
                );
                if e.kind == FileKind::Symlink {
                    de.link_target = e.link.clone();
                }
                match at.get(&name).copied() {
                    Some(i) => rows[i] = de,
                    None => {
                        at.insert(name, rows.len());
                        rows.push(de);
                    }
                }
            }
            for de in rows {
                if sink(de).is_break() {
                    return Ok(());
                }
            }
            Ok(())
        })?
    }

    fn read_link(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Vec<u8>, FsError> {
        let e = self.entry_by_path(p, cx)?;
        e.link
            .ok_or_else(|| FsError::at(FsErrorKind::NotSupported, Some(p.clone())))
    }

    fn open_read(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Box<dyn ReadHandle>, FsError> {
        let e = self.entry_by_path(p, cx)?;
        self.open_stream(&e, cx)
    }

    fn open_write(
        &self,
        p: &BPath,
        _o: WriteOpts,
        _cx: &OpCtx<'_>,
    ) -> Result<Box<dyn fs_backend::WriteHandle>, FsError> {
        Err(FsError::at(FsErrorKind::ReadOnly, Some(p.clone())))
    }

    fn mkdir(&self, p: &BPath, _mode: Option<u32>, _cx: &OpCtx<'_>) -> Result<(), FsError> {
        Err(FsError::at(FsErrorKind::ReadOnly, Some(p.clone())))
    }

    fn remove(&self, p: &BPath, _is_dir: bool, _cx: &OpCtx<'_>) -> Result<(), FsError> {
        Err(FsError::at(FsErrorKind::ReadOnly, Some(p.clone())))
    }

    fn rename(
        &self,
        from: &BPath,
        to: &BPath,
        _f: fs_backend::RenameFlags,
        _cx: &OpCtx<'_>,
    ) -> Result<(), FsError> {
        Err(FsError::at(FsErrorKind::ReadOnly, Some(from.clone())).other(to.clone()))
    }

    fn set_attrs(
        &self,
        p: &BPath,
        _a: &fs_backend::SetAttrs,
        _follow: bool,
        _cx: &OpCtx<'_>,
    ) -> Result<(), FsError> {
        Err(FsError::at(FsErrorKind::ReadOnly, Some(p.clone())))
    }

    fn refresh(&self, _dir: Option<&BPath>) {
        *self.index.lock().unwrap() = None;
    }
}

// ---------------------------------------------------------------------------
// Extraction

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractConflict {
    Replace,
    Skip,
    KeepBoth,
    Cancel,
}

// NEW-1: the question layer must be able to return a typed Rename name, but
// the public ExtractConflict/ExtractCtx shape is frozen for source
// compatibility.  The name is therefore parked in a per-thread, per-extraction
// slot: an RAII scope owns the slot, a unique id tags it, and every KeepBoth
// consumes it.  A value can never survive the extraction that asked, so it
// cannot leak into the next job on the same worker.
type RenameMap =
    std::sync::Mutex<std::collections::HashMap<std::thread::ThreadId, (u64, Option<Vec<u8>>)>>;
static RENAME_SLOTS: std::sync::OnceLock<RenameMap> = std::sync::OnceLock::new();
static NEXT_SCOPE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn rename_slots() -> &'static RenameMap {
    RENAME_SLOTS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

struct RenameScope {
    id: u64,
}

impl RenameScope {
    fn enter() -> RenameScope {
        let id = NEXT_SCOPE.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        rename_slots()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(std::thread::current().id(), (id, None));
        RenameScope { id }
    }
}

impl Drop for RenameScope {
    fn drop(&mut self) {
        rename_slots()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&std::thread::current().id());
    }
}

/// Used by the question layer to make the next KeepBoth use a typed name.
/// Ignored unless this thread is inside an extraction scope.
pub fn set_rename_override(name: Vec<u8>) {
    let mut map = rename_slots().lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, slot)) = map.get_mut(&std::thread::current().id()) {
        *slot = Some(name);
    }
}

fn take_rename_override(scope: u64) -> Option<Vec<u8>> {
    let mut map = rename_slots().lock().unwrap_or_else(|e| e.into_inner());
    let (id, slot) = map.get_mut(&std::thread::current().id())?;
    if *id != scope {
        return None;
    }
    slot.take()
}

#[derive(Debug, Default, Clone)]
pub struct ExtractStats {
    pub written: usize,
    pub skipped: usize,
    pub bytes: u64,
    pub replaced: usize,
    /// B6: entries that could not be written (a name the destination refuses,
    /// a permission error, ...).  They are reported here and the extraction
    /// goes on; `failures` holds up to 100 "path: error" lines.
    pub failed: usize,
    pub failures: Vec<String>,
}

/// B6: errors that belong to ONE entry (its name, its place, its type) and
/// must not end the whole extraction.  Cancel, no space, a wrong password, a
/// dropped connection or a broken archive stream still end it.
fn entry_local_error(e: &FsError) -> bool {
    matches!(
        e.kind,
        FsErrorKind::InvalidName
            | FsErrorKind::AccessDenied
            | FsErrorKind::NotDir
            | FsErrorKind::IsDir
            | FsErrorKind::Exists
            | FsErrorKind::NotEmpty
            | FsErrorKind::Loop
            | FsErrorKind::NotSupported
            | FsErrorKind::EntryUnreadable
    )
}

/// B6: `Ok(Some(v))` on success, `Ok(None)` after recording a per-entry
/// failure, `Err` for anything that must end the extraction.
fn per_entry<T>(
    r: Result<T, FsError>,
    e: &ArchiveEntry,
    stats: &mut ExtractStats,
) -> Result<Option<T>, FsError> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(err) if entry_local_error(&err) => {
            stats.failed += 1;
            if stats.failures.len() < 100 {
                let name = String::from_utf8_lossy(&e.raw_name).into_owned();
                stats.failures.push(format!("{name}: {err}"));
            }
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

struct ExtractState {
    dirs_made: std::collections::HashSet<Vec<Vec<u8>>>,
    scope: u64,
}

pub struct ExtractCtx<'a> {
    /// `Some(stat)` is the existing destination the conflict is about, so the
    /// UI can show its size/date (N10).
    pub ask: &'a mut dyn FnMut(&ArchiveEntry) -> Result<ExtractConflict, FsError>,
    /// Pause/cancel hook consulted between chunks (returns Interrupted on
    /// cancel and blocks while paused).
    pub control: &'a mut dyn FnMut() -> Result<(), FsError>,
    pub progress: &'a mut dyn FnMut(u64),
}

impl ArchiveBackend {
    /// Extract every entry below `dest_dir` in a single streaming pass.
    ///
    /// Safety: every path component is opened with `O_NOFOLLOW` through
    /// `Backend::write_beneath`, so a pre-existing or archive-provided symlink
    /// is never traversed.  Symlink entries are created only after every file,
    /// and a file whose ancestor is a symlink entry is refused.  Existing
    /// files are never truncated or deleted: conflicts go through `ctx.ask`,
    /// replacement is temp-file plus rename, and unsafe names are skipped and
    /// counted.
    pub fn extract(
        &self,
        dest: &dyn Backend,
        dest_dir: &BPath,
        cx: &OpCtx<'_>,
        ctx: &mut ExtractCtx<'_>,
    ) -> Result<ExtractStats, FsError> {
        let entries = self.entries(cx)?;
        let format = self.format()?;
        // B8: pin the outer file identity for the whole extraction; the names
        // come from the cached index, the bytes from the live file.
        let stamp = self.stamp(cx)?;
        // NEW-1: one scope per extraction; the RAII guard clears the rename
        // slot on every exit path and the id rejects a foreign value.
        let scope = RenameScope::enter();
        let mut stats = ExtractStats::default();
        let mut state = ExtractState {
            dirs_made: std::collections::HashSet::new(),
            scope: scope.id,
        };
        // NEW-9: leave a free-space floor on the destination volume
        // (max(256 MiB, 2% of the volume)).  statfs is optional; a backend
        // that does not report it simply has no floor.
        let floor = dest
            .statfs(dest_dir, cx)
            .ok()
            .map(|fs| (fs.total_bytes / 50).max(256 << 20));
        if let (Some(floor), Ok(fs)) = (floor, dest.statfs(dest_dir, cx)) {
            if fs.available_bytes < floor {
                return Err(FsError::with_message(
                    FsErrorKind::NoSpace,
                    "not enough free space for extraction",
                ));
            }
        }
        let low_space = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut written = 0u64;
        let mut last_check = 0u64;
        let ask = &mut *ctx.ask;
        let user_control = &mut *ctx.control;
        let user_progress = &mut *ctx.progress;
        let low_ctl = std::sync::Arc::clone(&low_space);
        let mut control = move || {
            if low_ctl.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(FsError::with_message(
                    FsErrorKind::NoSpace,
                    "not enough free space for extraction",
                ));
            }
            user_control()
        };
        let low_prog = std::sync::Arc::clone(&low_space);
        let mut progress = move |n: u64| {
            written += n;
            if let Some(floor) = floor {
                if written.saturating_sub(last_check) >= (8 << 20) {
                    last_check = written;
                    if let Ok(fs) = dest.statfs(dest_dir, cx) {
                        if fs.available_bytes < floor {
                            low_prog.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                }
            }
            user_progress(n);
        };
        let mut ctx2 = ExtractCtx {
            ask,
            control: &mut control,
            progress: &mut progress,
        };
        let ctx = &mut ctx2;
        let mut symlinks: Vec<ArchiveEntry> = Vec::new();
        let mut hardlinks: Vec<(ArchiveEntry, Vec<Vec<u8>>)> = Vec::new();
        let mut finals: std::collections::HashMap<Vec<u8>, (Vec<Vec<u8>>, u64)> =
            std::collections::HashMap::new();
        let symlink_entries: std::collections::HashSet<Vec<Vec<u8>>> = entries
            .iter()
            .filter(|e| e.kind == FileKind::Symlink)
            .filter_map(|e| e.segments())
            .collect();

        match format {
            ArchiveFormat::Zip => {
                let mut reader = self.reader(cx)?;
                let mut zip = zip::ZipArchive::new(&mut reader)
                    .map_err(|e| map_zip(e, &self.outer.path))?;
                self.ensure_unchanged(&stamp, cx)?;
                let password = self.password();
                for (ordinal, e) in entries.iter().enumerate() {
                    (ctx.control)()?;
                    let Some(segments) = entry_segments(e, &symlink_entries, &mut stats, ctx)? else {
                        continue;
                    };
                    if e.kind == FileKind::Dir {
                        let r = create_dir_entry(dest, dest_dir, e, &segments, &mut state, cx, ctx, &mut stats);
                        per_entry(r, e, &mut stats)?;
                        continue;
                    }
                    if e.kind == FileKind::Symlink {
                        symlinks.push(e.clone());
                        continue;
                    }
                    if e.hardlink || !regular_kind(e.kind) {
                        stats.skipped += 1;
                        continue;
                    }
                    if matches!(e.source, EntrySource::ZipEncrypted(_)) && password.is_none() {
                        return Err(FsError::at(FsErrorKind::PasswordRequired, Some(e.path.clone())));
                    }
                    let r = zip_by_index(&mut zip, ordinal, password.as_deref());
                    let Some((mut data, _)) = per_entry(r, e, &mut stats)? else {
                        continue;
                    };
                    let r = write_data(dest, dest_dir, e, &segments, &mut data, &mut state, cx, ctx, &mut stats);
                    if let Some(Some(seg)) = per_entry(r, e, &mut stats)? {
                        finals.insert(e.raw_name.clone(), (seg, e.size));
                    }
                }
            }
            ArchiveFormat::Tar
            | ArchiveFormat::TarGz
            | ArchiveFormat::TarZst
            | ArchiveFormat::TarXz => {
                let reader = self.reader(cx)?;
                let stream = decompress_stream(format, reader, cx)?;
                let mut archive = tar::Archive::new(stream);
                self.ensure_unchanged(&stamp, cx)?;
                for (ordinal, entry) in archive
                    .entries()
                    .map_err(|e| map_io(e, &self.outer.path))?
                    .enumerate()
                {
                    let mut entry = entry.map_err(|e| map_io(e, &self.outer.path))?;
                    let e = entries.get(ordinal).cloned();
                    let Some(e) = e else { continue };
                    (ctx.control)()?;
                    let Some(segments) = entry_segments(&e, &symlink_entries, &mut stats, ctx)? else {
                        continue;
                    };
                    if e.kind == FileKind::Dir {
                        let r = create_dir_entry(dest, dest_dir, &e, &segments, &mut state, cx, ctx, &mut stats);
                        per_entry(r, &e, &mut stats)?;
                        continue;
                    }
                    if e.kind == FileKind::Symlink {
                        symlinks.push(e);
                        continue;
                    }
                    if e.hardlink {
                        hardlinks.push((e, segments));
                        continue;
                    }
                    if !regular_kind(e.kind) {
                        stats.skipped += 1;
                        continue;
                    }
                    let r = write_data(dest, dest_dir, &e, &segments, &mut entry, &mut state, cx, ctx, &mut stats);
                    if let Some(Some(seg)) = per_entry(r, &e, &mut stats)? {
                        finals.insert(e.raw_name.clone(), (seg, e.size));
                    } else {
                        let _ = std::io::copy(&mut entry, &mut std::io::sink());
                    }
                }
            }
            ArchiveFormat::SevenZ => {
                let reader = self.reader(cx)?;
                let len = self.outer_size(cx)?;
                let pwd = self.password().unwrap_or_default();
                let mut outer_err: Option<FsError> = None;
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut seven = sevenz_rust::SevenZReader::new(
                        reader,
                        len,
                        sevenz_rust::Password::from(pwd.as_str()),
                    )
                    .map_err(|e| map_sevenz(e, &self.outer.path))?;
                    let mut ordinal = 0usize;
                    seven
                        .for_each_entries(|entry, data| {
                            let e = entries.get(ordinal).cloned();
                            ordinal += 1;
                            let Some(e) = e else { return Ok(true) };
                            let work = (|| -> Result<(), FsError> {
                                (ctx.control)()?;
                                let Some(segments) = entry_segments(&e, &symlink_entries, &mut stats, ctx)? else {
                                    return Ok(());
                                };
                                if entry.is_directory() || e.kind == FileKind::Dir {
                                    let r = create_dir_entry(
                                        dest, dest_dir, &e, &segments, &mut state, cx, ctx,
                                        &mut stats,
                                    );
                                    per_entry(r, &e, &mut stats)?;
                                    return Ok(());
                                }
                                if !regular_kind(e.kind) {
                                    stats.skipped += 1;
                                    return Ok(());
                                }
                                let r = write_data(
                                    dest, dest_dir, &e, &segments, data, &mut state, cx, ctx,
                                    &mut stats,
                                );
                                if let Some(Some(seg)) = per_entry(r, &e, &mut stats)? {
                                    finals.insert(e.raw_name.clone(), (seg, e.size));
                                }
                                Ok(())
                            })();
                            // R19-1: a solid 7z decodes one stream; an entry
                            // that was skipped (or not written) must still be
                            // read to its end, or the next entry starts in the
                            // middle of this one and fails its checksum.
                            let work = work.and_then(|()| {
                                std::io::copy(data, &mut std::io::sink())
                                    .map(|_| ())
                                    .map_err(|err| FsError::from_io(&err, Some(e.path.clone())))
                            });
                            match work {
                                Ok(()) => Ok(true),
                                Err(err) => {
                                    outer_err = Some(err);
                                    Ok(false)
                                }
                            }
                        })
                        .map_err(|e| map_sevenz(e, &self.outer.path))?;
                    Ok::<(), FsError>(())
                }));
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => return Err(e),
                    Err(_) => {
                        return Err(FsError::at(
                            FsErrorKind::Protocol("corrupt 7z".into()),
                            Some(self.outer.path.clone()),
                        ))
                    }
                }
                if let Some(err) = outer_err {
                    return Err(err);
                }
            }
            ArchiveFormat::SingleGz | ArchiveFormat::SingleXz | ArchiveFormat::SingleZst => {
                let Some(e) = entries.first().cloned() else {
                    return Ok(stats);
                };
                (ctx.control)()?;
                let Some(segments) = entry_segments(&e, &symlink_entries, &mut stats, ctx)? else {
                    return Ok(stats);
                };
                let mut decoder = open_single(format, self.reader(cx)?)?;
                self.ensure_unchanged(&stamp, cx)?;
                let r = write_data(dest, dest_dir, &e, &segments, &mut decoder, &mut state, cx, ctx, &mut stats);
                if let Some(Some(seg)) = per_entry(r, &e, &mut stats)? {
                    finals.insert(e.raw_name.clone(), (seg, e.size));
                }
            }
        }

        // Hardlink entries carry no data: copy the already-extracted target.
        for (e, segments) in hardlinks {
            (ctx.control)()?;
            let target_raw = e.link.clone().unwrap_or_default();
            let Some((target_seg, size)) = finals.get(&target_raw).cloned() else {
                stats.skipped += 1;
                continue;
            };
            let mut src_path = dest_dir.clone();
            for s in &target_seg {
                src_path = src_path.join(s)?;
            }
            let Some(mut h) = per_entry(dest.open_read(&src_path, cx), &e, &mut stats)? else {
                continue;
            };
            let pseudo = ArchiveEntry { size, ..e.clone() };
            let r = write_data(dest, dest_dir, &pseudo, &segments, &mut ReadBox(&mut h), &mut state, cx, ctx, &mut stats);
            if let Some(Some(seg)) = per_entry(r, &e, &mut stats)? {
                finals.insert(e.raw_name.clone(), (seg, size));
            }
        }

        // Symlinks last, so no file can be written through one.
        for e in symlinks {
            // B6: a symlink the destination refuses is one failed entry.
            let r = (|| -> Result<(), FsError> {
                (ctx.control)()?;
                let Some(segments) = e.segments() else {
                    stats.skipped += 1;
                    return Ok(());
                };
                if (1..segments.len()).any(|i| symlink_entries.contains(&segments[..i])) {
                    stats.skipped += 1;
                    return Ok(());
                }
                let target = e.link.clone().unwrap_or_default();
                if !safe_link_target(&segments, &target) {
                    stats.skipped += 1;
                    return Ok(());
                }
                // N7: a target that passes through another symlink entry can
                // escape even when each link is lexically safe.
                if link_passes_through(&segments, &target, &symlink_entries) {
                    stats.skipped += 1;
                    return Ok(());
                }
                match dest.write_beneath(
                    dest_dir,
                    &segments,
                    FileKind::Symlink,
                    None,
                    Some(&target),
                    false,
                    None,
                    cx,
                    ctx.progress,
                ) {
                    Ok(()) => stats.written += 1,
                    Err(err) if err.kind == FsErrorKind::Exists => match (ctx.ask)(&e)? {
                        ExtractConflict::Replace => {
                            dest.write_beneath(
                                dest_dir,
                                &segments,
                                FileKind::Symlink,
                                None,
                                Some(&target),
                                true,
                                None,
                                cx,
                                ctx.progress,
                            )?;
                            stats.written += 1;
                            stats.replaced += 1;
                        }
                        ExtractConflict::Skip => {
                            stats.skipped += 1;
                        }
                        ExtractConflict::KeepBoth => match take_rename_override(state.scope) {
                            Some(name) => {
                                let renamed = named_target(&segments, &name)?;
                                dest.write_beneath(
                                    dest_dir,
                                    &renamed,
                                    FileKind::Symlink,
                                    None,
                                    Some(&target),
                                    false,
                                    None,
                                    cx,
                                    ctx.progress,
                                )?;
                                stats.written += 1;
                            }
                            None => stats.skipped += 1,
                        },
                        ExtractConflict::Cancel => return Err(FsError::interrupted()),
                    },
                    Err(err) if err.kind == FsErrorKind::NotSupported => {
                        no_symlink_ancestors(dest, dest_dir, &segments, cx)?;
                        let mut p = dest_dir.clone();
                        for s in &segments {
                            p = p.join(s)?;
                        }
                        match dest.symlink(&target, &p, cx) {
                            Ok(()) => stats.written += 1,
                            Err(err2) if err2.kind == FsErrorKind::Exists => {
                                match (ctx.ask)(&e)? {
                                    ExtractConflict::Replace => {
                                        dest.remove(&p, false, cx)?;
                                        dest.symlink(&target, &p, cx)?;
                                        stats.written += 1;
                                        stats.replaced += 1;
                                    }
                                    ExtractConflict::KeepBoth => {
                                        match take_rename_override(state.scope) {
                                            Some(name) => {
                                                let renamed = named_target(&segments, &name)?;
                                                let rp = target_path(dest_dir, &renamed)?;
                                                match dest.symlink(&target, &rp, cx) {
                                                    Ok(()) => stats.written += 1,
                                                    Err(e) if e.is_exists() => stats.skipped += 1,
                                                    Err(e) => return Err(e),
                                                }
                                            }
                                            None => stats.skipped += 1,
                                        }
                                    }
                                    ExtractConflict::Cancel => {
                                        return Err(FsError::interrupted())
                                    }
                                    _ => stats.skipped += 1,
                                }
                            }
                            Err(err2) => return Err(err2),
                        }
                    }
                    Err(err) => return Err(err),
                }
                Ok(())
            })();
            per_entry(r, &e, &mut stats)?;
        }
        Ok(stats)
    }
}

fn target_path(root: &BPath, segments: &[Vec<u8>]) -> Result<BPath, FsError> {
    let mut p = root.clone();
    for s in segments {
        p = p.join(s)?;
    }
    Ok(p)
}

fn named_target(target: &[Vec<u8>], name: &[u8]) -> Result<Vec<Vec<u8>>, FsError> {
    if name.is_empty()
        || name == b"."
        || name == b".."
        || name.contains(&b'/')
        || name.contains(&b'\\')
        || name.contains(&0)
    {
        return Err(FsError::invalid_name("invalid rename target"));
    }
    let mut out = target.to_vec();
    if let Some(last) = out.last_mut() {
        *last = name.to_vec();
    }
    Ok(out)
}

fn regular_kind(k: FileKind) -> bool {
    k == FileKind::File
}

fn entry_segments(
    e: &ArchiveEntry,
    symlink_entries: &std::collections::HashSet<Vec<Vec<u8>>>,
    stats: &mut ExtractStats,
    ctx: &mut ExtractCtx<'_>,
) -> Result<Option<Vec<Vec<u8>>>, FsError> {
    if e.bad {
        match (ctx.ask)(e)? {
            ExtractConflict::Cancel => return Err(FsError::interrupted()),
            _ => {
                stats.skipped += 1;
                return Ok(None);
            }
        }
    }
    let Some(segments) = e.segments() else {
        stats.skipped += 1;
        return Ok(None);
    };
    // X1: a file (or directory) below a symlink entry would be written through
    // that link once it exists; refuse it rather than relying on ordering.
    if e.kind != FileKind::Symlink
        && (1..segments.len()).any(|i| symlink_entries.contains(&segments[..i]))
    {
        stats.skipped += 1;
        return Ok(None);
    }
    Ok(Some(segments))
}

#[allow(clippy::too_many_arguments)]
fn create_dir_entry(
    dest: &dyn Backend,
    dest_dir: &BPath,
    e: &ArchiveEntry,
    segments: &[Vec<u8>],
    state: &mut ExtractState,
    cx: &OpCtx<'_>,
    ctx: &mut ExtractCtx<'_>,
    stats: &mut ExtractStats,
) -> Result<(), FsError> {
    for i in 1..segments.len() {
        ensure_parent(dest, dest_dir, &segments[..i], state, cx, ctx)?;
    }
    match dest.write_beneath(
        dest_dir,
        segments,
        FileKind::Dir,
        e.mode.map(|m| m & 0o777),
        None,
        true,
        None,
        cx,
        ctx.progress,
    ) {
        Ok(()) => {
            state.dirs_made.insert(segments.to_vec());
            stats.written += 1;
        }
        Err(err) if err.kind == FsErrorKind::NotSupported => {
            no_symlink_ancestors(dest, dest_dir, segments, cx)?;
            let p = target_path(dest_dir, segments)?;
            if let Ok(st) = dest.stat(&p, false, cx) {
                if st.kind == FileKind::Symlink {
                    return Err(FsError::at(
                        FsErrorKind::Protocol("symlink in extraction path".into()),
                        Some(p),
                    ));
                }
                if st.kind == FileKind::Dir {
                    state.dirs_made.insert(segments.to_vec());
                    stats.written += 1;
                    return Ok(());
                }
            }
            match dest.mkdir(&p, None, cx) {
                Ok(()) => {}
                Err(e) if e.is_exists() => {}
                Err(e) => {
                    if dest
                        .stat(&p, false, cx)
                        .map(|st| st.kind == FileKind::Dir)
                        .unwrap_or(false)
                    {
                        // Existing directory (SFTP returns Failure).
                    } else {
                        return Err(e);
                    }
                }
            }
            state.dirs_made.insert(segments.to_vec());
            stats.written += 1;
        }
        Err(err) => return Err(err),
    }
    Ok(())
}

fn ensure_parent(
    dest: &dyn Backend,
    dest_dir: &BPath,
    prefix: &[Vec<u8>],
    state: &mut ExtractState,
    cx: &OpCtx<'_>,
    ctx: &mut ExtractCtx<'_>,
) -> Result<(), FsError> {
    if !state.dirs_made.insert(prefix.to_vec()) {
        return Ok(());
    }
    match dest.write_beneath(
        dest_dir,
        prefix,
        FileKind::Dir,
        None,
        None,
        true,
        None,
        cx,
        ctx.progress,
    ) {
        Ok(()) => Ok(()),
        Err(err) if err.kind == FsErrorKind::NotSupported => {
            // N8c: a plain remote mkdir follows a pre-existing server symlink.
            no_symlink_ancestors(dest, dest_dir, prefix, cx)?;
            let p = target_path(dest_dir, prefix)?;
            if let Ok(st) = dest.stat(&p, false, cx) {
                if st.kind == FileKind::Symlink {
                    return Err(FsError::at(
                        FsErrorKind::Protocol("symlink in extraction path".into()),
                        Some(p),
                    ));
                }
                if st.kind == FileKind::Dir {
                    // NEW-4: an existing directory is success.
                    return Ok(());
                }
            }
            match dest.mkdir(&p, None, cx) {
                Ok(()) => Ok(()),
                Err(e) if e.is_exists() => Ok(()),
                Err(e) => {
                    // SFTP v3 answers mkdir of an existing directory with a
                    // generic Failure; the stat decides.
                    if let Ok(st) = dest.stat(&p, false, cx) {
                        if st.kind == FileKind::Dir {
                            return Ok(());
                        }
                    }
                    Err(e)
                }
            }
        }
        Err(err) => Err(err),
    }
}

/// Write one regular entry, resolving conflicts without ever truncating the
/// existing target.  `reader` is untouched when `Exists` is returned, so a
/// single-pass stream can be retried with a different name.
/// Writes one file entry, then gives it the entry's own mtime (best effort:
/// a destination that cannot set times keeps "now").
#[allow(clippy::too_many_arguments)]
fn write_data(
    dest: &dyn Backend,
    dest_dir: &BPath,
    e: &ArchiveEntry,
    segments: &[Vec<u8>],
    reader: &mut dyn Read,
    state: &mut ExtractState,
    cx: &OpCtx<'_>,
    ctx: &mut ExtractCtx<'_>,
    stats: &mut ExtractStats,
) -> Result<Option<Vec<Vec<u8>>>, FsError> {
    let r = write_data_inner(dest, dest_dir, e, segments, reader, state, cx, ctx, stats)?;
    if let (Some(seg), Some(ns)) = (r.as_ref(), e.mtime_ns) {
        if let Ok(p) = target_path(dest_dir, seg) {
            let attrs = fs_backend::SetAttrs {
                mtime: Some(fs_types::TimeSpec::new(
                    ns.div_euclid(1_000_000_000),
                    ns.rem_euclid(1_000_000_000) as u32,
                )),
                ..Default::default()
            };
            let _ = dest.set_attrs(&p, &attrs, false, cx);
        }
    }
    Ok(r)
}

#[allow(clippy::too_many_arguments)]
fn write_data_inner(
    dest: &dyn Backend,
    dest_dir: &BPath,
    e: &ArchiveEntry,
    segments: &[Vec<u8>],
    reader: &mut dyn Read,
    state: &mut ExtractState,
    cx: &OpCtx<'_>,
    ctx: &mut ExtractCtx<'_>,
    stats: &mut ExtractStats,
) -> Result<Option<Vec<Vec<u8>>>, FsError> {
    let mut replace = false;
    let mut target = segments.to_vec();
    loop {
        (ctx.control)()?;
        // The directory-safe writer reads in 64 KiB chunks; gate every read so
        // pause takes effect inside a large entry, not only between entries.
        let mut gate = ControlledReader {
            inner: reader,
            control: ctx.control,
        };
        match dest.write_beneath(
            dest_dir,
            &target,
            FileKind::File,
            e.mode.map(|m| m & 0o777),
            None,
            replace,
            Some(&mut gate),
            cx,
            ctx.progress,
        ) {
            Ok(()) => {
                stats.written += 1;
                stats.bytes += e.size;
                if replace {
                    stats.replaced += 1;
                }
                return Ok(Some(target));
            }
            Err(err) if err.kind == FsErrorKind::Exists => {
                // N10: hand the existing file's stat to the question so the
                // UI can show its size/date.
                match (ctx.ask)(e)? {
                    ExtractConflict::Replace => {
                        replace = true;
                        continue;
                    }
                    ExtractConflict::Skip => {
                        stats.skipped += 1;
                        return Ok(None);
                    }
                    ExtractConflict::KeepBoth => {
                        target = match take_rename_override(state.scope) {
                            Some(name) => named_target(&target, &name)?,
                            None => keep_both_name(dest, dest_dir, &target),
                        };
                        replace = false;
                        continue;
                    }
                    ExtractConflict::Cancel => return Err(FsError::interrupted()),
                }
            }
            Err(err) if err.kind == FsErrorKind::NotSupported => {
                return write_data_remote(dest, dest_dir, e, target, replace, reader, state, cx, ctx, stats);
            }
            Err(err) => {
                if cx.check().is_err() {
                    return Err(FsError::interrupted());
                }
                return Err(err);
            }
        }
    }
}

/// Remote destinations have no `O_NOFOLLOW`: refuse to walk through a
/// pre-existing symlink component before creating anything.
fn no_symlink_ancestors(
    dest: &dyn Backend,
    dest_dir: &BPath,
    segments: &[Vec<u8>],
    cx: &OpCtx<'_>,
) -> Result<(), FsError> {
    let mut p = dest_dir.clone();
    for s in segments.iter().take(segments.len().saturating_sub(1)) {
        p = p.join(s)?;
        match dest.stat(&p, false, cx) {
            Ok(st) if st.kind == FileKind::Symlink => {
                return Err(FsError::at(FsErrorKind::Protocol("symlink in extraction path".into()), Some(p)))
            }
            Ok(_) => {}
            Err(e) if e.is_not_found() => return Ok(()),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_data_remote(
    dest: &dyn Backend,
    dest_dir: &BPath,
    e: &ArchiveEntry,
    mut target: Vec<Vec<u8>>,
    mut replace: bool,
    reader: &mut dyn Read,
    state: &mut ExtractState,
    cx: &OpCtx<'_>,
    ctx: &mut ExtractCtx<'_>,
    stats: &mut ExtractStats,
) -> Result<Option<Vec<Vec<u8>>>, FsError> {
    static TEMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    loop {
        (ctx.control)()?;
        no_symlink_ancestors(dest, dest_dir, &target, cx)?;
        // N8a: archives commonly omit directory entries; create the parents.
        for i in 1..target.len() {
            ensure_parent(dest, dest_dir, &target[..i], state, cx, ctx)?;
        }
        let mut final_p = target_path(dest_dir, &target)?;

        // Resolve a conflict before writing anything.
        if let Ok(st) = dest.stat(&final_p, false, cx) {
            let conflict = st.kind == FileKind::Symlink || !replace;
            if conflict {
                match (ctx.ask)(e)? {
                    ExtractConflict::Replace => {
                        if st.kind == FileKind::Symlink {
                            dest.remove(&final_p, false, cx)?;
                        }
                        replace = true;
                    }
                    ExtractConflict::Skip => {
                        stats.skipped += 1;
                        return Ok(None);
                    }
                    ExtractConflict::KeepBoth => {
                        target = match take_rename_override(state.scope) {
                            Some(name) => named_target(&target, &name)?,
                            None => keep_both_name(dest, dest_dir, &target),
                        };
                        replace = false;
                        continue;
                    }
                    ExtractConflict::Cancel => return Err(FsError::interrupted()),
                }
            }
        }

        // M1/N8d: write a temp sibling, then publish; a failure removes the
        // temp and never truncates the user's file.
        let seq = TEMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let temp_name = format!(".blazer-tmp-{}-{}", std::process::id(), seq).into_bytes();
        let mut temp = target.clone();
        if let Some(last) = temp.last_mut() {
            *last = temp_name;
        }
        let temp_p = target_path(dest_dir, &temp)?;
        let opts = WriteOpts {
            create: Create::Exclusive,
            truncate: true,
            append: false,
            mode: e.mode.map(|m| m & 0o777),
            in_place: false,
        };
        let mut w = match dest.open_write(&temp_p, opts, cx) {
            Ok(w) => w,
            Err(err) if err.is_exists() => continue,
            Err(err) => return Err(err),
        };
        let copy = (|| -> Result<u64, FsError> {
            let mut copied = 0u64;
            let mut buf = vec![0u8; STREAM_CHUNK];
            loop {
                (ctx.control)()?;
                let n = reader
                    .read(&mut buf)
                    .map_err(|err| FsError::from_io(&err, Some(e.path.clone())))?;
                if n == 0 {
                    break;
                }
                w.write_all(&buf[..n])
                    .map_err(|err| FsError::from_io(&err, Some(temp_p.clone())))?;
                copied += n as u64;
                (ctx.progress)(n as u64);
            }
            w.finish()?;
            Ok(copied)
        })();
        let copied = match copy {
            Ok(c) => c,
            Err(err) => {
                let clean = CancelToken::new();
                let _ = dest.remove(&temp_p, false, &OpCtx::new(&clean));
                if cx.check().is_err() {
                    return Err(FsError::interrupted());
                }
                return Err(err);
            }
        };

        let mut publish = fs_backend::RenameFlags { no_replace: !replace };
        loop {
            match dest.rename(&temp_p, &final_p, publish, cx) {
                Ok(()) => break,
                Err(err) if err.is_exists() && !replace => {
                    // A file appeared between the stat and the rename.
                    match (ctx.ask)(e)? {
                        ExtractConflict::Replace => {
                            publish = fs_backend::RenameFlags { no_replace: false };
                            replace = true;
                        }
                        ExtractConflict::Skip => {
                            let clean = CancelToken::new();
                            let _ = dest.remove(&temp_p, false, &OpCtx::new(&clean));
                            stats.skipped += 1;
                            return Ok(None);
                        }
                        ExtractConflict::KeepBoth => {
                            target = match take_rename_override(state.scope) {
                                Some(name) => named_target(&target, &name)?,
                                None => keep_both_name(dest, dest_dir, &target),
                            };
                            final_p = target_path(dest_dir, &target)?;
                            publish = fs_backend::RenameFlags { no_replace: true };
                        }
                        ExtractConflict::Cancel => {
                            let clean = CancelToken::new();
                            let _ = dest.remove(&temp_p, false, &OpCtx::new(&clean));
                            return Err(FsError::interrupted());
                        }
                    }
                }
                Err(err) => {
                    let clean = CancelToken::new();
                    let _ = dest.remove(&temp_p, false, &OpCtx::new(&clean));
                    return Err(err);
                }
            }
        }
        stats.written += 1;
        stats.bytes += copied;
        if replace {
            stats.replaced += 1;
        }
        return Ok(Some(target));
    }
}

struct ControlledReader<'a> {
    inner: &'a mut dyn Read,
    control: &'a mut dyn FnMut() -> Result<(), FsError>,
}

impl Read for ControlledReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if (self.control)().is_err() {
            // write_data turns this into Interrupted when the token is set.
            return Err(std::io::Error::other("blazer-control"));
        }
        self.inner.read(buf)
    }
}

struct ReadBox<'a>(&'a mut Box<dyn ReadHandle>);
impl Read for ReadBox<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

fn keep_both_name(dest: &dyn Backend, root: &BPath, segments: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let name = segments.last().cloned().unwrap_or_default();
    let mut parent = root.clone();
    for s in &segments[..segments.len().saturating_sub(1)] {
        if let Ok(p) = parent.join(s) {
            parent = p;
        }
    }
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let new_name = fs_sort_dup(&name, |n| {
        parent
            .join(n)
            .map(|p| dest.stat(&p, false, &cx).is_ok())
            .unwrap_or(false)
    });
    let mut out = segments.to_vec();
    if let Some(last) = out.last_mut() {
        *last = new_name;
    }
    out
}

fn fs_sort_dup<F: Fn(&[u8]) -> bool>(name: &[u8], exists: F) -> Vec<u8> {
    let dot = name.iter().rposition(|b| *b == b'.').filter(|i| *i > 0);
    let (stem, ext) = match dot {
        Some(i) => (&name[..i], &name[i..]),
        None => (name, &b""[..]),
    };
    let mut n = 1u32;
    loop {
        let mut candidate = stem.to_vec();
        candidate.extend_from_slice(format!(" ({n})").as_bytes());
        candidate.extend_from_slice(ext);
        if !exists(&candidate) {
            return candidate;
        }
        n = n.saturating_add(1);
    }
}

fn link_passes_through(
    link_segments: &[Vec<u8>],
    target: &[u8],
    links: &std::collections::HashSet<Vec<Vec<u8>>>,
) -> bool {
    let mut cur: Vec<Vec<u8>> = link_segments[..link_segments.len().saturating_sub(1)].to_vec();
    for seg in target.split(|b| *b == b'/' || *b == 92u8) {
        match seg {
            b"" | b"." => {}
            b".." => {
                cur.pop();
            }
            s => {
                cur.push(s.to_vec());
                if links.contains(&cur) {
                    return true;
                }
            }
        }
    }
    false
}

fn safe_link_target(link_segments: &[Vec<u8>], target: &[u8]) -> bool {
    if target.is_empty() || target[0] == b'/' || target[0] == b'\\' {
        return false;
    }
    if target.len() > 1 && target[1] == b':' {
        return false;
    }
    let mut depth = link_segments.len().saturating_sub(1);
    for seg in target.split(|b| *b == b'/' || *b == b'\\') {
        match seg {
            b"" | b"." => {}
            b".." => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            _ => depth += 1,
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Packing

pub struct PackCtx<'a> {
    pub control: &'a mut dyn FnMut() -> Result<(), FsError>,
    pub progress: &'a mut dyn FnMut(u64),
}

/// Pack `sources` into `writer` (the caller owns the temp name and publishes
/// it).  Streaming: a 64 KiB buffer per file, no whole-archive buffer.
#[allow(clippy::too_many_arguments)]
/// Additive: warnings gathered while packing (M2 rest).
#[derive(Debug, Default, Clone)]
pub struct PackReport {
    pub warnings: Vec<String>,
}

pub fn pack_to(
    sources: &[(Arc<dyn Backend>, BPath)],
    out: &mut dyn fs_backend::WriteHandle,
    format: ArchiveFormat,
    password: Option<&str>,
    cx: &OpCtx<'_>,
    ctx: &mut PackCtx<'_>,
) -> Result<(), FsError> {
    let mut report = PackReport::default();
    pack_to_report(sources, out, format, password, cx, ctx, &mut report)
}

pub fn pack_to_report(
    sources: &[(Arc<dyn Backend>, BPath)],
    out: &mut dyn fs_backend::WriteHandle,
    format: ArchiveFormat,
    password: Option<&str>,
    cx: &OpCtx<'_>,
    ctx: &mut PackCtx<'_>,
    report: &mut PackReport,
) -> Result<(), FsError> {
    match format {
        ArchiveFormat::Zip => {
            // AES encryption has to patch the local header after the data, so
            // it cannot run on a non-seekable stream.  Callers with a local
            // destination use `pack_zip_seekable`; everyone else gets a typed
            // error instead of a silently unencrypted archive.
            if password.is_some() {
                return Err(FsError::at(FsErrorKind::NotSupported, None).message(
                    "encrypted zip needs a seekable destination (use pack_zip_seekable)",
                ));
            }
            let w = ZipSink { inner: out };
            let mut zip = zip::ZipWriter::new_stream(w);
            for (backend, root) in sources {
                pack_zip_tree(backend.as_ref(), root, b"", cx, ctx, &mut zip, password, report)?;
            }
            zip.finish()
                .map_err(|e| FsError::with_message(FsErrorKind::Protocol(e.to_string()), "zip"))?;
            Ok(())
        }
        ArchiveFormat::Tar | ArchiveFormat::TarGz | ArchiveFormat::TarZst => {
            let sink = WriteSink { inner: out };
            let encoder: Box<dyn WriteBox> = match format {
                ArchiveFormat::Tar => Box::new(sink),
                ArchiveFormat::TarGz => Box::new(GzSink::new(sink)),
                ArchiveFormat::TarZst => Box::new(ZstdSink::new(sink)?),
                _ => unreachable!(),
            };
            let mut builder = tar::Builder::new(encoder);
            for (backend, root) in sources {
                pack_tar_tree(backend.as_ref(), root, b"", cx, ctx, &mut builder, report)?;
            }
            let mut encoder = builder
                .into_inner()
                .map_err(|e| FsError::from_io(&e, None))?;
            encoder.finish_box()?;
            Ok(())
        }
        _ => Err(FsError::at(FsErrorKind::NotSupported, None)
            .message("this format cannot be written")),
    }
}

/// Encrypted zip pack: AES-256 needs a seekable destination (it rewrites the
/// local header after the data).  Used by the engine when the output is local.
pub fn pack_zip_seekable<W: Write + Seek>(
    sources: &[(Arc<dyn Backend>, BPath)],
    out: &mut W,
    password: Option<&str>,
    cx: &OpCtx<'_>,
    ctx: &mut PackCtx<'_>,
) -> Result<(), FsError> {
    let mut report = PackReport::default();
    pack_zip_seekable_report(sources, out, password, cx, ctx, &mut report)
}

/// `pack_zip_seekable` that also returns the warnings (R19-9: names left out).
pub fn pack_zip_seekable_report<W: Write + Seek>(
    sources: &[(Arc<dyn Backend>, BPath)],
    out: &mut W,
    password: Option<&str>,
    cx: &OpCtx<'_>,
    ctx: &mut PackCtx<'_>,
    report: &mut PackReport,
) -> Result<(), FsError> {
    let mut zip = zip::ZipWriter::new(&mut *out);
    for (backend, root) in sources {
        pack_zip_tree(backend.as_ref(), root, b"", cx, ctx, &mut zip, password, report)?;
    }
    zip.finish()
        .map_err(|e| FsError::with_message(FsErrorKind::Protocol(e.to_string()), "zip"))?;
    Ok(())
}

trait WriteBox: Write {
    fn finish_box(&mut self) -> Result<(), FsError>;
}

struct WriteSink<'a> {
    inner: &'a mut dyn fs_backend::WriteHandle,
}

impl Write for WriteSink<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.inner.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}
impl WriteBox for WriteSink<'_> {
    fn finish_box(&mut self) -> Result<(), FsError> {
        self.inner.sync()
    }
}

struct ZipSink<'a> {
    inner: &'a mut dyn fs_backend::WriteHandle,
}
impl Write for ZipSink<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.inner.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

struct GzSink<W: WriteBox> {
    enc: Option<flate2::write::GzEncoder<W>>,
}
impl<W: WriteBox> GzSink<W> {
    fn new(w: W) -> Self {
        GzSink { enc: Some(flate2::write::GzEncoder::new(w, flate2::Compression::default())) }
    }
}
impl<W: WriteBox> Write for GzSink<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.enc.as_mut().expect("encoder").write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.enc.as_mut().expect("encoder").flush()
    }
}
impl<W: WriteBox> WriteBox for GzSink<W> {
    fn finish_box(&mut self) -> Result<(), FsError> {
        let enc = self.enc.take().ok_or_else(FsError::not_supported)?;
        let mut w = enc.finish().map_err(|e| FsError::from_io(&e, None))?;
        w.finish_box()
    }
}

struct ZstdSink<W: WriteBox> {
    enc: Option<zstd::stream::write::Encoder<'static, W>>,
}
impl<W: WriteBox> ZstdSink<W> {
    fn new(w: W) -> Result<Self, FsError> {
        Ok(ZstdSink {
            enc: Some(
                zstd::stream::write::Encoder::new(w, 3)
                    .map_err(|e| FsError::from_io(&e, None))?,
            ),
        })
    }
}
impl<W: WriteBox> Write for ZstdSink<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.enc.as_mut().expect("encoder").write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.enc.as_mut().expect("encoder").flush()
    }
}
impl<W: WriteBox> WriteBox for ZstdSink<W> {
    fn finish_box(&mut self) -> Result<(), FsError> {
        let enc = self.enc.take().ok_or_else(FsError::not_supported)?;
        let mut w = enc.finish().map_err(|e| FsError::from_io(&e, None))?;
        w.finish_box()
    }
}

fn pack_zip_tree<W: Write + Seek>(
    backend: &dyn Backend,
    path: &BPath,
    prefix: &[u8],
    cx: &OpCtx<'_>,
    ctx: &mut PackCtx<'_>,
    zip: &mut zip::ZipWriter<W>,
    password: Option<&str>,
    report: &mut PackReport,
) -> Result<(), FsError> {
    (ctx.control)()?;
    let name = child_name(path, prefix);
    // R19-9: zip names are UTF-8 strings in this writer; a name that is not
    // valid UTF-8 would be stored lossily (two names could collide on U+FFFD).
    // Leave it (and anything below it) out and say so.
    if std::str::from_utf8(&name).is_err() {
        report.warnings.push(format!(
            "{}: name is not valid UTF-8, left out of the zip",
            String::from_utf8_lossy(&name)
        ));
        return Ok(());
    }
    let st = backend.stat(path, false, cx)?;
    let mut options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o644)
        .large_file(true);
    // The DOS time field is local wall time; without this the writer stamps
    // "now" in UTC on every entry.
    if let Some(t) = st.mtime_ns.and_then(unix_ns_to_dos_local) {
        options = options.last_modified_time(t);
    }
    match st.kind {
        FileKind::Dir => {
            let dir = String::from_utf8_lossy(&name).replace('\\', "/") + "/";
            // R19-6: a folder needs its x bits, or unzip makes it unopenable.
            let _ = zip.add_directory(dir, options.unix_permissions(0o755));
            let mut names = Vec::new();
            backend.list(path, cx, &mut |e| {
                names.push(e.name);
                std::ops::ControlFlow::Continue(())
            })?;
            for n in names {
                let child = path.join(&n)?;
                pack_zip_tree(backend, &child, &name, cx, ctx, zip, password, report)?;
            }
        }
        FileKind::Symlink => {
            let target = backend.read_link(path, cx)?;
            let name = String::from_utf8_lossy(&name).into_owned();
            zip.add_symlink(&name, String::from_utf8_lossy(&target), options)
                .map_err(|e| FsError::with_message(FsErrorKind::Protocol(e.to_string()), "zip"))?;
        }
        FileKind::File => {
            let name = String::from_utf8_lossy(&name).into_owned();
            let opts = if st.size >= 0xFFFF_FFFF {
                options.large_file(true)
            } else {
                options
            };
            // X2: a password really encrypts the entry (AES-256).
            let opts = match password {
                Some(p) => opts.with_aes_encryption(zip::AesMode::Aes256, p),
                None => opts,
            };
            zip.start_file(name, opts)
                .map_err(|e| FsError::with_message(FsErrorKind::Protocol(e.to_string()), "zip"))?;
            let mut h = backend.open_read(path, cx)?;
            let mut buf = vec![0u8; STREAM_CHUNK];
            loop {
                (ctx.control)()?;
                let n = h.read(&mut buf).map_err(|e| FsError::from_io(&e, Some(path.clone())))?;
                if n == 0 {
                    break;
                }
                zip.write_all(&buf[..n])
                    .map_err(|e| FsError::from_io(&e, Some(path.clone())))?;
                (ctx.progress)(n as u64);
            }
        }
        _ => {}
    }
    Ok(())
}

fn pack_tar_tree<W: Write>(
    backend: &dyn Backend,
    path: &BPath,
    prefix: &[u8],
    cx: &OpCtx<'_>,
    ctx: &mut PackCtx<'_>,
    builder: &mut tar::Builder<W>,
    report: &mut PackReport,
) -> Result<(), FsError> {
    (ctx.control)()?;
    let st = backend.stat(path, false, cx)?;
    let name = child_name(path, prefix);
    let mut header = tar::Header::new_gnu();
    header.set_mode((st.mode.unwrap_or(0o644)) & 0o777);
    header.set_mtime((st.mtime_ns.unwrap_or(0) / 1_000_000_000).max(0) as u64);
    match st.kind {
        FileKind::Dir => {
            header.set_entry_type(tar::EntryType::Directory);
            header.set_size(0);
            let dir = String::from_utf8_lossy(&name).replace('\\', "/") + "/";
            // R19-3: append_data writes a GNU long-name entry for a path over
            // 100 bytes (set_path refused it) and sets the checksum.
            builder
                .append_data(&mut header, std::path::Path::new(&dir), std::io::empty())
                .map_err(|e| FsError::from_io(&e, None))?;
            let mut names = Vec::new();
            backend.list(path, cx, &mut |e| {
                names.push(e.name);
                std::ops::ControlFlow::Continue(())
            })?;
            for n in names {
                let child = path.join(&n)?;
                pack_tar_tree(backend, &child, &name, cx, ctx, builder, report)?;
            }
        }
        FileKind::Symlink => {
            let target = backend.read_link(path, cx)?;
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            builder
                .append_link(
                    &mut header,
                    std::path::Path::new(std::ffi::OsStr::from_bytes(&name)),
                    std::path::Path::new(std::ffi::OsStr::from_bytes(&target)),
                )
                .map_err(|e| FsError::from_io(&e, None))?;
        }
        FileKind::File => {
            header.set_entry_type(tar::EntryType::Regular);
            header.set_size(st.size);
            let grew = Arc::new(AtomicBool::new(false));
            builder
                .append_data(&mut header, std::path::Path::new(std::ffi::OsStr::from_bytes(&name)), ChunkReader {
                    backend,
                    path: path.clone(),
                    cx_token: cx.cancel.clone(),
                    control: ctx.control,
                    progress: ctx.progress,
                    handle: None,
                    remaining: st.size,
                    grew: Arc::clone(&grew),
                })
                .map_err(|e| FsError::from_io(&e, None))?;
            // M2 rest: a file that grew after stat is cut to the declared
            // size (the archive stays valid) but must be reported.
            let restat = backend.stat(path, false, cx).ok();
            let changed = grew.load(Ordering::Relaxed)
                || restat
                    .map(|now| now.size != st.size || now.mtime_ns != st.mtime_ns)
                    .unwrap_or(false);
            if changed {
                report.warnings.push(format!(
                    "{}: changed while reading",
                    String::from_utf8_lossy(&name)
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

fn child_name(path: &BPath, prefix: &[u8]) -> Vec<u8> {
    if prefix.is_empty() {
        path.file_name().unwrap_or_default().to_vec()
    } else {
        let mut n = prefix.to_vec();
        n.push(b'/');
        n.extend_from_slice(path.file_name().unwrap_or_default());
        n
    }
}

struct ChunkReader<'a> {
    backend: &'a dyn Backend,
    path: BPath,
    cx_token: CancelToken,
    control: &'a mut dyn FnMut() -> Result<(), FsError>,
    progress: &'a mut dyn FnMut(u64),
    handle: Option<Box<dyn ReadHandle>>,
    /// M2: the tar header declares this many bytes; never write more, and
    /// fail if the file shrank before providing them.
    remaining: u64,
    /// Set when the source had more bytes than the header declared.
    grew: Arc<AtomicBool>,
}

impl Read for ChunkReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cx_token.is_cancelled() {
            return Err(std::io::Error::other("blazer-cancelled"));
        }
        (self.control)().map_err(|e| std::io::Error::other(e.to_string()))?;
        // Open once and read sequentially; re-opening per read multiplied the
        // cost of every packed file by its chunk count.
        if self.handle.is_none() {
            self.handle = Some(
                self.backend
                    .open_read(&self.path, &OpCtx::new(&self.cx_token))
                    .map_err(|e| std::io::Error::other(e.to_string()))?,
            );
        }
        if self.remaining == 0 {
            return Ok(0);
        }
        let h = self.handle.as_mut().expect("open handle");
        let want = buf.len().min(STREAM_CHUNK).min(self.remaining as usize);
        let n = h
            .read(&mut buf[..want])
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "file shrank while packing",
            ));
        }
        self.remaining -= n as u64;
        if self.remaining == 0 {
            let mut extra = [0u8; 1];
            if matches!(h.read(&mut extra), Ok(1..)) {
                self.grew.store(true, Ordering::Relaxed);
            }
        }
        (self.progress)(n as u64);
        Ok(n)
    }
}

use std::os::unix::ffi::OsStrExt;

// ---------------------------------------------------------------------------
// Readers

struct BackendReader {
    handle: Box<dyn ReadHandle>,
    pos: u64,
    size: u64,
    cancel: CancelToken,
    path: BPath,
}

impl Read for BackendReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.is_cancelled() {
            // Never Interrupted: read_to_end retries that forever (C1).
            return Err(std::io::Error::other("blazer-cancelled"));
        }
        let n = self.handle.read_at(self.pos, buf).map_err(|e| {
            std::io::Error::other(format!("{}: {e}", self.path.display_lossy()))
        })?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for BackendReader {
    fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
        let pos = match from {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::Current(d) => self.pos as i64 + d,
            SeekFrom::End(d) => self.size as i64 + d,
        };
        if pos < 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "negative seek"));
        }
        self.pos = pos as u64;
        Ok(self.pos)
    }
}

// ---------------------------------------------------------------------------
// Errors

fn map_io(e: std::io::Error, p: &BPath) -> FsError {
    FsError::from_io(&e, Some(p.clone()))
}

fn map_zip(e: zip::result::ZipError, p: &BPath) -> FsError {
    match e {
        zip::result::ZipError::Io(io) => FsError::from_io(&io, Some(p.clone())),
        zip::result::ZipError::InvalidPassword => {
            FsError::at(FsErrorKind::PasswordRequired, Some(p.clone()))
        }
        zip::result::ZipError::UnsupportedArchive(m) => {
            if m.to_ascii_lowercase().contains("password") || m.to_ascii_lowercase().contains("encrypt")
            {
                FsError::at(FsErrorKind::PasswordRequired, Some(p.clone()))
            } else {
                FsError::with_message(FsErrorKind::Protocol(m.to_string()), "zip")
            }
        }
        other => FsError::with_message(FsErrorKind::Protocol(other.to_string()), "zip"),
    }
}

/// A zip entry's mtime: the extended-timestamp field (UTC seconds) when the
/// writer stored one, else the DOS date/time, which is LOCAL wall time (it was
/// read as UTC before, so entries showed one hour late in CET).
fn zip_entry_mtime_ns<R: Read>(f: &zip::read::ZipFile<'_, R>) -> Option<i64> {
    for x in f.extra_data_fields() {
        if let zip::ExtraField::ExtendedTimestamp(ts) = x {
            if let Some(t) = ts.mod_time() {
                return Some(t as i64 * 1_000_000_000);
            }
        }
    }
    f.last_modified().and_then(dos_local_to_unix_ns)
}

/// DOS date/time (local wall time) -> unix ns, using the phone's zone at that
/// date.  A wall time inside a DST gap is read as UTC (no better answer).
pub fn dos_local_to_unix_ns(d: zip::DateTime) -> Option<i64> {
    use chrono::TimeZone;
    let naive = chrono::NaiveDate::from_ymd_opt(d.year() as i32, d.month() as u32, d.day() as u32)?
        .and_hms_opt(d.hour() as u32, d.minute() as u32, d.second() as u32)?;
    let secs = match chrono::Local.from_local_datetime(&naive).earliest() {
        Some(t) => t.timestamp(),
        None => naive.and_utc().timestamp(),
    };
    Some(secs * 1_000_000_000)
}

/// unix ns -> DOS date/time in local wall time; None outside 1980..2107.
pub fn unix_ns_to_dos_local(ns: i64) -> Option<zip::DateTime> {
    use chrono::{Datelike, TimeZone, Timelike};
    let t = chrono::Local.timestamp_opt(ns.div_euclid(1_000_000_000), 0).single()?;
    zip::DateTime::from_date_and_time(
        u16::try_from(t.year()).ok()?,
        t.month() as u8,
        t.day() as u8,
        t.hour() as u8,
        t.minute() as u8,
        t.second() as u8,
    )
    .ok()
}

fn sevenz_time_ns(ticks_raw: u64) -> i64 {
    let ticks = ticks_raw as i128;
    let unix_ns = (ticks - 116_444_736_000_000_000i128) * 100;
    unix_ns.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

fn map_sevenz(e: sevenz_rust::Error, p: &BPath) -> FsError {
    use sevenz_rust::Error as E;
    match e {
        E::PasswordRequired => FsError::at(FsErrorKind::PasswordRequired, Some(p.clone())),
        E::MaybeBadPassword(_) | E::ChecksumVerificationFailed => {
            FsError::at(FsErrorKind::PasswordRequired, Some(p.clone()))
                .message("wrong archive password")
        }
        E::Io(io, _) => FsError::from_io(&io, Some(p.clone())),
        other => FsError::with_message(FsErrorKind::Protocol(other.to_string()), "7z"),
    }
}

fn zip_by_index<'a, R: Read + Seek>(
    zip: &'a mut zip::ZipArchive<R>,
    index: usize,
    password: Option<&str>,
) -> Result<(zip::read::ZipFile<'a, R>, ()), FsError> {
    let f = match password {
        Some(p) => zip.by_index_decrypt(index, p.as_bytes()),
        None => zip.by_index(index),
    };
    f.map(|f| (f, ()))
        .map_err(|e| map_zip(e, &BPath::root()))
}
