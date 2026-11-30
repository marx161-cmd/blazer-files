#![allow(dead_code)]
//! Shared helpers for the review-07 proofs.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use fs_backend::{
    Backend, CancelToken, DirEntry, OpCtx, ReadHandle, RenameFlags, SetAttrs, WriteHandle,
    WriteOpts,
};
use fs_jobs::{JobEngine, JobSpec};
use fs_local::LocalBackend;
use fs_sort::*;
use fs_types::wire::*;
use fs_types::{BPath, Caps, FsError, Location, Stat};

pub fn tmp() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("rv10-").tempdir().unwrap()
}

pub fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

pub fn bp(p: &Path) -> BPath {
    BPath::parse(s(p).as_bytes()).unwrap()
}

pub fn loc(p: &Path) -> Location {
    Location::local_bytes(s(p).as_bytes()).unwrap()
}

pub fn wait(engine: &JobEngine, id: u64) -> u8 {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(60) {
        if let Some(st) = engine.state(id) {
            if matches!(st, STATE_DONE | STATE_FAILED | STATE_CANCELLED) {
                return st;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("job hung");
}

pub fn wait_question(engine: &JobEngine, id: u64, secs: u64) -> Option<u32> {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(secs) {
        if let Some(snap) = engine.snapshot(id) {
            if snap.question_id != 0 {
                return Some(snap.question_id);
            }
        }
        if matches!(engine.state(id), Some(STATE_DONE | STATE_FAILED | STATE_CANCELLED)) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    None
}

pub fn move_rule(id: u64, src: &str, dest: &str, recursive: bool, policy: ConflictPolicy) -> SortRule {
    SortRule {
        id,
        name: format!("r{id}"),
        enabled: true,
        sources: vec![SourceSpec { path: src.into(), recursive, max_depth: 32 }],
        action: Action::Move {
            dest: DestSpec { root: dest.into(), template: String::new(), mirror_source_subdirs: false },
        },
        matcher: Matcher::default(),
        conflict: policy,
        triggers: Triggers::default(),
        schema_version: 1,
    }
}

pub fn engine() -> JobEngine {
    JobEngine::new(Arc::new(local_registry()), 2)
}

/// list + plan with the given view, execute, wait.
pub fn run_rule_with(
    engine: &JobEngine,
    r: &SortRule,
    view: &dyn DestView,
    journal: &Path,
    run_id: u64,
) -> (Plan, u8) {
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let now = SystemTime::now() + Duration::from_secs(1);
    let listing = list_rule_files(&backend, r, now, &cx).unwrap();
    let p = plan(r, &listing, view, now).unwrap();
    let id = execute(engine, r, &p, journal, run_id).unwrap();
    let st = wait(engine, id);
    (p, st)
}

pub fn empty_view() -> FsDestView {
    FsDestView { paths: HashSet::new() }
}

pub fn zip_with(path: &Path, entries: &[(&str, Option<&str>, &[u8])]) {
    let f = std::fs::File::create(path).unwrap();
    let mut w = zip::ZipWriter::new(f);
    let o = zip::write::SimpleFileOptions::default();
    for (name, link, data) in entries {
        match link {
            Some(l) => w.add_symlink(*name, *l, o).unwrap(),
            None => {
                if name.ends_with('/') {
                    w.add_directory(*name, o).unwrap();
                } else {
                    w.start_file(*name, o).unwrap();
                    w.write_all(data).unwrap();
                }
            }
        }
    }
    w.finish().unwrap();
}

pub fn tar_with(path: &Path, entries: &[(&str, Option<&str>, &[u8])]) {
    std::fs::write(path, tar_bytes(entries)).unwrap();
}

pub fn tar_bytes(entries: &[(&str, Option<&str>, &[u8])]) -> Vec<u8> {
    let mut b = tar::Builder::new(Vec::new());
    for (name, link, data) in entries {
        let mut h = tar::Header::new_gnu();
        h.set_mode(0o755);
        match link {
            Some(l) => {
                h.set_entry_type(tar::EntryType::Symlink);
                h.set_size(0);
                b.append_link(&mut h, name, l).unwrap();
            }
            None if name.ends_with('/') => {
                h.set_entry_type(tar::EntryType::Directory);
                h.set_size(0);
                b.append_data(&mut h, name, &b""[..]).unwrap();
            }
            None => {
                h.set_entry_type(tar::EntryType::Regular);
                h.set_size(data.len() as u64);
                b.append_data(&mut h, name, *data).unwrap();
            }
        }
    }
    b.into_inner().unwrap()
}

// ---------------------------------------------------------------------------
// A "remote-like" backend: LocalBackend underneath, but WITHOUT write_beneath
// (so fs-archive takes its remote extraction path, exactly as for SMB/SFTP),
// with optional fault injection.

#[derive(Default)]
pub struct Faults {
    /// Writes to a path whose name is in here fail after this many bytes.
    pub fail_write_after: HashMap<Vec<u8>, u64>,
    /// stat() of a path whose name is in here reports size minus this.
    pub stat_size_minus: HashMap<Vec<u8>, u64>,
    /// Review 10: writes to ANY name starting with this prefix fail after the
    /// given byte count (the remote extract path now writes `.blazer-tmp-*`).
    pub fail_write_prefix: Option<(Vec<u8>, u64)>,
}

pub struct Remoteish {
    pub inner: LocalBackend,
    pub faults: Mutex<Faults>,
}

impl Remoteish {
    pub fn new() -> Self {
        Remoteish { inner: LocalBackend::new(), faults: Mutex::new(Faults::default()) }
    }
}

struct FailingWrite {
    inner: Box<dyn WriteHandle>,
    left: Option<u64>,
}

impl Write for FailingWrite {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Some(left) = self.left.as_mut() {
            if *left == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    "injected: connection dropped",
                ));
            }
            let n = (buf.len() as u64).min(*left) as usize;
            let w = self.inner.write(&buf[..n])?;
            *left -= w as u64;
            return Ok(w);
        }
        self.inner.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

impl WriteHandle for FailingWrite {
    fn finish(self: Box<Self>) -> Result<(), FsError> {
        self.inner.finish()
    }
    fn sync(&mut self) -> Result<(), FsError> {
        self.inner.sync()
    }
}

impl Backend for Remoteish {
    fn caps(&self, at: &BPath) -> Caps {
        self.inner.caps(at)
    }
    fn stat(&self, p: &BPath, follow: bool, cx: &OpCtx<'_>) -> Result<Stat, FsError> {
        let mut st = self.inner.stat(p, follow, cx)?;
        if let Some(minus) = p
            .file_name()
            .and_then(|n| self.faults.lock().unwrap().stat_size_minus.get(n).copied())
        {
            st.size = st.size.saturating_sub(minus);
        }
        // A protocol backend has no (dev, ino).
        st.key = None;
        Ok(st)
    }
    fn list(
        &self,
        dir: &BPath,
        cx: &OpCtx<'_>,
        sink: &mut dyn FnMut(DirEntry) -> std::ops::ControlFlow<()>,
    ) -> Result<(), FsError> {
        self.inner.list(dir, cx, sink)
    }
    fn read_link(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Vec<u8>, FsError> {
        self.inner.read_link(p, cx)
    }
    fn open_read(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Box<dyn ReadHandle>, FsError> {
        self.inner.open_read(p, cx)
    }
    fn open_write(&self, p: &BPath, o: WriteOpts, cx: &OpCtx<'_>) -> Result<Box<dyn WriteHandle>, FsError> {
        let inner = self.inner.open_write(p, o, cx)?;
        let f = self.faults.lock().unwrap();
        let left = p.file_name().and_then(|n| {
            f.fail_write_after.get(n).copied().or_else(|| {
                f.fail_write_prefix
                    .as_ref()
                    .filter(|(pre, _)| n.starts_with(pre))
                    .map(|(_, k)| *k)
            })
        });
        drop(f);
        Ok(Box::new(FailingWrite { inner, left }))
    }
    fn mkdir(&self, p: &BPath, mode: Option<u32>, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.mkdir(p, mode, cx)
    }
    fn remove(&self, p: &BPath, is_dir: bool, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.remove(p, is_dir, cx)
    }
    fn rename(&self, a: &BPath, b: &BPath, f: RenameFlags, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.rename(a, b, f, cx)
    }
    fn set_attrs(&self, p: &BPath, a: &SetAttrs, follow: bool, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.set_attrs(p, a, follow, cx)
    }
    fn symlink(&self, target: &[u8], link: &BPath, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.symlink(target, link, cx)
    }
}

/// Answer every extraction question with `answer`; count questions.
pub struct Asker {
    pub answer: fs_archive::ExtractConflict,
    pub asked: usize,
}

pub fn extract_with(
    archive: &Path,
    dest: &dyn Backend,
    target: &Path,
    answer: fs_archive::ExtractConflict,
) -> (Result<fs_archive::ExtractStats, FsError>, usize) {
    let local: Arc<dyn Backend> = Arc::new(LocalBackend::new());
    let ab = fs_archive::ArchiveBackend::new(loc(archive), Arc::clone(&local));
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut asked = 0usize;
    let mut ask = |_e: &fs_archive::ArchiveEntry| {
        asked += 1;
        Ok(answer)
    };
    let mut control = || Ok(());
    let mut progress = |_d: u64| {};
    let mut ctx = fs_archive::ExtractCtx { ask: &mut ask, control: &mut control, progress: &mut progress };
    let r = ab.extract(dest, &bp(target), &cx, &mut ctx);
    drop(ctx);
    (r, asked)
}

pub fn extract_local(archive: &Path, target: &Path, answer: fs_archive::ExtractConflict)
    -> (Result<fs_archive::ExtractStats, FsError>, usize) {
    let local = LocalBackend::new();
    extract_with(archive, &local, target, answer)
}

pub fn submit_extract(engine: &JobEngine, archive: &Path, target: &Path) -> u64 {
    engine.submit(JobSpec::Extract {
        archives: vec![loc(archive)],
        target_dir: loc(target),
        password: None,
    })
}

pub fn cpu_seconds() -> f64 {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    ru.ru_utime.tv_sec as f64
        + ru.ru_stime.tv_sec as f64
        + (ru.ru_utime.tv_usec + ru.ru_stime.tv_usec) as f64 / 1e6
}

pub fn set_mtime(p: &Path, t: SystemTime) {
    let f = std::fs::OpenOptions::new().write(true).open(p).unwrap();
    f.set_modified(t).unwrap();
}
