//! Engine tests against the real local backend, plus a fault-injecting
//! delegating backend for the paths that are hard to hit otherwise.

use std::io::{self, Read};
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fs_backend::{
    Backend, CopyOpts, DirEntry, NativeCopy, OpCtx, Preserve, ReadHandle, Registry, RenameFlags,
    SetAttrs, WatchGuard, WatchSink, WriteHandle, WriteOpts,
};
use fs_local::LocalBackend;
use fs_types::wire::*;
use fs_types::{BPath, Caps, FsError, FsErrorKind, FsInfo, Location, QuestionRecord, RootSpec, Stat};

use crate::{Answer, JobEngine, JobId, JobSpec};

// ---------------------------------------------------------------------------
// Environment helpers

fn tmp() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("blazer-jobs-")
        .tempdir_in(std::env::temp_dir())
        .unwrap()
}

fn bp(p: &std::path::Path) -> BPath {
    BPath::parse(p.to_str().unwrap().as_bytes()).unwrap()
}

fn local_env() -> (tempfile::TempDir, JobEngine) {
    let dir = tmp();
    let registry = Arc::new(Registry::new());
    registry.register(RootSpec::Local, Arc::new(LocalBackend::new()));
    let engine = JobEngine::new(registry, 2);
    (dir, engine)
}

fn loc(p: &std::path::Path) -> Location {
    Location::local(bp(p))
}

fn wait_until<F: Fn() -> bool>(f: F, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    f()
}

fn wait_state(engine: &JobEngine, id: JobId, pred: impl Fn(u8) -> bool, timeout: Duration) -> u8 {
    assert!(
        wait_until(|| engine.state(id).map(&pred).unwrap_or(false), timeout),
        "job did not reach the expected state, last: {:?}, error: {:?}",
        engine.snapshot(id).map(|s| s.state),
        engine.job_error(id)
    );
    engine.state(id).unwrap()
}

fn wait_finished(engine: &JobEngine, id: JobId) -> u8 {
    wait_state(
        engine,
        id,
        |s| matches!(s, STATE_DONE | STATE_FAILED | STATE_CANCELLED),
        Duration::from_secs(30),
    )
}

fn wait_parked(engine: &JobEngine, id: JobId) -> (u32, QuestionRecord) {
    wait_next_question(engine, id, None)
}

/// Wait until a question with a different id than `prev` exists.  Polling the
/// id, not the state, avoids racing the tiny window where the state is still
/// AwaitingAnswer after the slot was consumed.
fn wait_next_question(engine: &JobEngine, id: JobId, prev: Option<u32>) -> (u32, QuestionRecord) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        if let Some(q) = engine.question(id) {
            let rec = QuestionRecord::decode(q.as_slice()).expect("question must decode");
            if prev.map(|p| rec.question_id != p).unwrap_or(true) {
                return (rec.question_id, rec);
            }
        }
        if matches!(
            engine.state(id),
            Some(STATE_DONE | STATE_FAILED | STATE_CANCELLED)
        ) {
            panic!(
                "job finished while waiting for a question: {:?}",
                engine.job_error(id)
            );
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("no question arrived");
}

fn answer_job(engine: &JobEngine, id: JobId, qid: u32, a: Answer) {
    let start = Instant::now();
    loop {
        match engine.answer(id, qid, a.clone()) {
            Ok(()) => return,
            Err(e) => {
                if matches!(
                    engine.state(id),
                    Some(STATE_DONE | STATE_FAILED | STATE_CANCELLED)
                ) {
                    panic!("cannot answer, job finished: {e:?}");
                }
                if start.elapsed() > Duration::from_secs(5) {
                    panic!("cannot answer question {qid}: {e}");
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

/// Answer every error question with skip-all until the job finishes.
fn answer_errors_until_done(engine: &JobEngine, id: JobId, answered: Option<u32>) -> u8 {
    let start = Instant::now();
    let mut last_qid = answered;
    while start.elapsed() < Duration::from_secs(20) {
        match engine.state(id) {
            Some(STATE_DONE) => return STATE_DONE,
            Some(STATE_FAILED) => panic!("job failed: {:?}", engine.job_error(id)),
            Some(STATE_CANCELLED) => return STATE_CANCELLED,
            Some(STATE_AWAITING_ANSWER) => {
                if let Some(q) = engine.question(id) {
                    let rec = QuestionRecord::decode(q.as_slice()).unwrap();
                    if Some(rec.question_id) != last_qid {
                        last_qid = Some(rec.question_id);
                        if rec.kind != Q_ERROR {
                            panic!("unexpected question kind {}", rec.kind);
                        }
                        answer_job(engine, id, rec.question_id, Answer::Skip { all: true });
                    }
                }
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("job did not finish");
}

fn read_uid() -> u32 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in s.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            return rest.split_whitespace().next().unwrap().parse().unwrap_or(0);
        }
    }
    0
}

// ---------------------------------------------------------------------------
// Fault-injecting backend

struct TestBackend {
    inner: LocalBackend,
    read_delay: Option<Duration>,
    fail_after: Option<usize>,
    panic_on: std::sync::Mutex<Option<BPath>>,
    /// `remove` of exactly this path fails with AccessDenied.
    fail_remove: std::sync::Mutex<Option<BPath>>,
    /// Stats carry no file key (like SFTP).
    no_keys: std::sync::atomic::AtomicBool,
    /// `stat` of `.0` reports the file key of `.1` (a folder loop without
    /// root: a child that is "the same folder" as an ancestor).
    key_alias: std::sync::Mutex<Option<(BPath, BPath)>>,
    /// `list` of this folder never ends on its own: fake names, one per ms,
    /// until the sink says Break (or 5 s, so a broken test cannot hang).
    endless_list: std::sync::Mutex<Option<BPath>>,
    /// `stat` of these paths takes this long; `true` = it watches the
    /// cancel token / deadline (a polite network backend), `false` = it
    /// hangs regardless (a stuck one).
    slow_stat: std::sync::Mutex<Vec<(BPath, Duration, bool)>>,
    /// When a read of `.0` reaches EOF, append to it (`.1` more times): a
    /// writer that appends while the file is copied (S1).
    append_on_eof: Arc<std::sync::Mutex<Option<(BPath, usize)>>>,
    /// Runs after every successful `rename` (M2/S1 race hooks).
    after_rename: std::sync::Mutex<Option<Box<dyn Fn(&BPath, &BPath) + Send + Sync>>>,
    /// `stat` of `.0`: the next `.1` calls succeed, the `.2` after them fail
    /// with `.3` (S1 stat errors).
    stat_fail: StatFail,
    /// When a read of `.0` reaches EOF, `stat_fail` is armed with `.1`
    /// failures of kind `.2` (a stat error right before the publish).
    stat_fail_on_eof: Arc<std::sync::Mutex<Option<(BPath, usize, FsErrorKind)>>>,
    log: Arc<std::sync::Mutex<Vec<String>>>,
}

type StatFail = Arc<std::sync::Mutex<Option<(BPath, usize, usize, FsErrorKind)>>>;

impl TestBackend {
    fn new(read_delay: Option<Duration>, fail_after: Option<usize>) -> Self {
        TestBackend {
            inner: LocalBackend::new(),
            read_delay,
            fail_after,
            panic_on: std::sync::Mutex::new(None),
            fail_remove: std::sync::Mutex::new(None),
            no_keys: std::sync::atomic::AtomicBool::new(false),
            key_alias: std::sync::Mutex::new(None),
            endless_list: std::sync::Mutex::new(None),
            slow_stat: std::sync::Mutex::new(Vec::new()),
            append_on_eof: Arc::new(std::sync::Mutex::new(None)),
            after_rename: std::sync::Mutex::new(None),
            stat_fail: Arc::new(std::sync::Mutex::new(None)),
            stat_fail_on_eof: Arc::new(std::sync::Mutex::new(None)),
            log: Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    fn log(&self, what: impl Into<String>) {
        self.log.lock().unwrap().push(what.into());
    }

}

impl Backend for TestBackend {
    fn caps(&self, at: &BPath) -> Caps {
        self.inner.caps(at)
    }
    fn stat(&self, p: &BPath, follow: bool, cx: &OpCtx<'_>) -> Result<Stat, FsError> {
        if self.panic_on.lock().unwrap().as_ref() == Some(p) {
            panic!("injected panic in backend stat");
        }
        let slow = self.slow_stat.lock().unwrap().iter().find(|s| &s.0 == p).cloned();
        if let Some((_, d, polite)) = slow {
            let start = Instant::now();
            while start.elapsed() < d {
                if polite {
                    cx.check()?;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        {
            let mut script = self.stat_fail.lock().unwrap();
            if let Some((path, pass, fail, kind)) = script.as_mut() {
                if path == p {
                    if *pass > 0 {
                        *pass -= 1;
                    } else if *fail > 0 {
                        *fail -= 1;
                        return Err(FsError::at(kind.clone(), Some(p.clone())));
                    }
                }
            }
        }
        let mut st = self.inner.stat(p, follow, cx)?;
        let alias = self.key_alias.lock().unwrap().clone();
        if let Some((from, to)) = alias {
            if &from == p {
                st.key = self.inner.stat(&to, follow, cx)?.key;
            }
        }
        if self.no_keys.load(std::sync::atomic::Ordering::SeqCst) {
            st.key = None;
        }
        Ok(st)
    }
    fn list(
        &self,
        dir: &BPath,
        cx: &OpCtx<'_>,
        sink: &mut dyn FnMut(DirEntry) -> ControlFlow<()>,
    ) -> Result<(), FsError> {
        if self.endless_list.lock().unwrap().as_ref() == Some(dir) {
            let start = Instant::now();
            let mut i = 0u64;
            while start.elapsed() < Duration::from_secs(5) {
                let e = DirEntry::new(format!("e{i}").into_bytes(), Stat::default());
                if sink(e).is_break() {
                    break;
                }
                i += 1;
                std::thread::sleep(Duration::from_millis(1));
            }
            return Ok(());
        }
        // Sorted by name: tests that answer questions in order need a fixed
        // child order (the local backend gives readdir order).
        let mut all = Vec::new();
        self.inner.list(dir, cx, &mut |e| {
            all.push(e);
            ControlFlow::Continue(())
        })?;
        all.sort_by(|a, b| a.name.cmp(&b.name));
        for e in all {
            if sink(e).is_break() {
                break;
            }
        }
        Ok(())
    }
    fn read_link(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Vec<u8>, FsError> {
        self.inner.read_link(p, cx)
    }
    fn open_read(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Box<dyn ReadHandle>, FsError> {
        let inner = self.inner.open_read(p, cx)?;
        Ok(Box::new(TestRead {
            inner,
            delay: self.read_delay,
            fail_after: self.fail_after,
            read: 0,
            path: p.clone(),
            append_on_eof: Arc::clone(&self.append_on_eof),
            stat_fail: Arc::clone(&self.stat_fail),
            stat_fail_on_eof: Arc::clone(&self.stat_fail_on_eof),
        }))
    }
    fn open_write(
        &self,
        p: &BPath,
        o: WriteOpts,
        cx: &OpCtx<'_>,
    ) -> Result<Box<dyn WriteHandle>, FsError> {
        self.inner.open_write(p, o, cx)
    }
    fn mkdir(&self, p: &BPath, mode: Option<u32>, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.log(format!("mkdir {}", p.display_lossy()));
        self.inner.mkdir(p, mode, cx)
    }
    fn remove(&self, p: &BPath, is_dir: bool, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.log(format!("remove {}", p.display_lossy()));
        if self.fail_remove.lock().unwrap().as_ref() == Some(p) {
            return Err(FsError::at(fs_types::FsErrorKind::AccessDenied, Some(p.clone())));
        }
        self.inner.remove(p, is_dir, cx)
    }
    fn remove_tree(
        &self,
        p: &BPath,
        cx: &OpCtx<'_>,
        on_error: &mut dyn FnMut(&BPath, &FsError) -> fs_backend::TreeErrorAction,
        on_removed: &mut dyn FnMut(&BPath),
    ) -> Result<(), FsError> {
        self.inner.remove_tree(p, cx, on_error, on_removed)
    }
    fn rename(
        &self,
        from: &BPath,
        to: &BPath,
        f: RenameFlags,
        cx: &OpCtx<'_>,
    ) -> Result<(), FsError> {
        self.inner.rename(from, to, f, cx)?;
        if let Some(hook) = self.after_rename.lock().unwrap().as_ref() {
            hook(from, to);
        }
        Ok(())
    }
    fn copy_native(
        &self,
        from: &BPath,
        to: &BPath,
        o: &CopyOpts,
        cx: &OpCtx<'_>,
        prog: &mut dyn FnMut(u64),
    ) -> Result<NativeCopy, FsError> {
        self.inner.copy_native(from, to, o, cx, prog)
    }
    fn set_attrs(
        &self,
        p: &BPath,
        a: &SetAttrs,
        follow: bool,
        cx: &OpCtx<'_>,
    ) -> Result<(), FsError> {
        self.inner.set_attrs(p, a, follow, cx)
    }
    fn symlink(&self, target: &[u8], link: &BPath, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.symlink(target, link, cx)
    }
    fn list_xattrs(
        &self,
        p: &BPath,
        follow: bool,
        cx: &OpCtx<'_>,
    ) -> Result<Vec<Vec<u8>>, FsError> {
        self.inner.list_xattrs(p, follow, cx)
    }
    fn get_xattr(
        &self,
        p: &BPath,
        name: &[u8],
        follow: bool,
        cx: &OpCtx<'_>,
    ) -> Result<Vec<u8>, FsError> {
        self.inner.get_xattr(p, name, follow, cx)
    }
    fn sync_dir(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.log(format!("sync {}", p.display_lossy()));
        self.inner.sync_dir(p, cx)
    }
    fn statfs(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<FsInfo, FsError> {
        self.inner.statfs(p, cx)
    }
    fn watch(&self, _dir: &BPath, _sink: WatchSink) -> Result<Box<dyn WatchGuard>, FsError> {
        Err(FsError::not_supported())
    }
}

struct TestRead {
    inner: Box<dyn ReadHandle>,
    delay: Option<Duration>,
    fail_after: Option<usize>,
    read: usize,
    path: BPath,
    append_on_eof: Arc<std::sync::Mutex<Option<(BPath, usize)>>>,
    stat_fail: StatFail,
    stat_fail_on_eof: Arc<std::sync::Mutex<Option<(BPath, usize, FsErrorKind)>>>,
}

impl Read for TestRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(limit) = self.fail_after {
            if self.read >= limit {
                return Err(io::Error::other("injected read failure"));
            }
        }
        let cap = buf.len().min(64 * 1024);
        let n = self.inner.read(&mut buf[..cap])?;
        if n == 0 {
            let mut a = self.append_on_eof.lock().unwrap();
            if let Some((p, left)) = a.as_mut() {
                if *p == self.path && *left > 0 {
                    *left -= 1;
                    use std::io::Write;
                    let mut f = std::fs::OpenOptions::new()
                        .append(true)
                        .open(std::path::Path::new(&*p.display_lossy()))
                        .unwrap();
                    f.write_all(b"+MORE").unwrap();
                }
            }
            let armed = {
                let mut a = self.stat_fail_on_eof.lock().unwrap();
                if a.as_ref().is_some_and(|(p, _, _)| *p == self.path) { a.take() } else { None }
            };
            if let Some((p, n, kind)) = armed {
                *self.stat_fail.lock().unwrap() = Some((p, 0, n, kind));
            }
        }
        self.read += n;
        if let Some(d) = self.delay {
            std::thread::sleep(d);
        }
        Ok(n)
    }
}

impl ReadHandle for TestRead {
    fn size(&self) -> Option<u64> {
        self.inner.size()
    }
}

/// A source backend on `Host { tree: 1 }` with the given fault behaviour.
fn faulty_env(read_delay: Option<Duration>, fail_after: Option<usize>) -> (tempfile::TempDir, JobEngine) {
    let dir = tmp();
    let registry = Arc::new(Registry::new());
    registry.register(RootSpec::Local, Arc::new(LocalBackend::new()));
    registry.register(
        RootSpec::Host { tree: 1 },
        Arc::new(TestBackend::new(read_delay, fail_after)),
    );
    let engine = JobEngine::new(registry, 1);
    (dir, engine)
}

fn faulty_source(p: &std::path::Path) -> Location {
    Location::new(RootSpec::Host { tree: 1 }, bp(p))
}

// ---------------------------------------------------------------------------
// Tests

#[test]
fn copy_files_finishes_with_consistent_totals() {
    let (t, engine) = local_env();
    let src = t.path().join("src");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(src.join("a.txt"), b"aaa").unwrap();
    std::fs::write(src.join("b.txt"), b"bbbbb").unwrap();
    let dst = t.path().join("dst");
    std::fs::create_dir(&dst).unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src.join("a.txt")), loc(&src.join("b.txt"))],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    let s = engine.snapshot(id).unwrap();
    assert_eq!(s.state, STATE_DONE);
    assert_eq!((s.files_total, s.files_done), (2, 2));
    assert_eq!((s.bytes_total, s.bytes_done), (8, 8));
    assert_eq!(s.errors, 0);
    assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"aaa");
    assert_eq!(std::fs::read(dst.join("b.txt")).unwrap(), b"bbbbb");

    // Changed paths are reported for the media scanner.
    let mut results = Vec::new();
    assert!(engine.take_results(id, &mut results));
    let count = u32::from_le_bytes(results[0..4].try_into().unwrap());
    assert_eq!(count, 2);
}

#[test]
fn copy_directory_tree_keeps_mode_and_mtime() {
    let (t, engine) = local_env();
    let src = t.path().join("tree");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::write(src.join("one.txt"), b"1").unwrap();
    std::fs::write(src.join("sub/two.txt"), b"22").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(src.join("one.txt"), std::fs::Permissions::from_mode(0o640)).unwrap();
    let src_mtime = {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(src.join("one.txt")).unwrap().mtime()
    };
    let dst = t.path().join("out");
    std::fs::create_dir(&dst).unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src)],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    assert_eq!(std::fs::read(dst.join("tree/one.txt")).unwrap(), b"1");
    assert_eq!(std::fs::read(dst.join("tree/sub/two.txt")).unwrap(), b"22");
    use std::os::unix::fs::MetadataExt;
    assert_eq!(
        std::fs::metadata(dst.join("tree/one.txt")).unwrap().mode() & 0o777,
        0o640
    );
    assert_eq!(
        std::fs::metadata(dst.join("tree/one.txt")).unwrap().mtime(),
        src_mtime
    );
    let s = engine.snapshot(id).unwrap();
    // tree, sub, two files
    assert_eq!((s.files_total, s.files_done), (4, 4));
    assert_eq!((s.bytes_total, s.bytes_done), (3, 3));
}

#[test]
fn conflict_replace_apply_all_asks_once() {
    let (t, engine) = local_env();
    let src = t.path().join("s");
    let dst = t.path().join("d");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("a"), b"new-a").unwrap();
    std::fs::write(src.join("b"), b"new-b").unwrap();
    std::fs::write(dst.join("a"), b"old-a").unwrap();
    std::fs::write(dst.join("b"), b"old-b").unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src.join("a")), loc(&src.join("b"))],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    let (qid, q) = wait_parked(&engine, id);
    assert_eq!(q.kind, Q_CONFLICT);
    assert!(q.allowed_answers & A_REPLACE != 0);
    assert!(q.allowed_answers & A_MERGE == 0);
    engine.answer(id, qid, Answer::Replace { all: true }).unwrap();
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    assert_eq!(std::fs::read(dst.join("a")).unwrap(), b"new-a");
    assert_eq!(std::fs::read(dst.join("b")).unwrap(), b"new-b");
}

#[test]
fn conflict_keep_both_creates_a_duplicate() {
    let (t, engine) = local_env();
    let src = t.path().join("s");
    let dst = t.path().join("d");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("a.txt"), b"new").unwrap();
    std::fs::write(dst.join("a.txt"), b"old").unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src.join("a.txt"))],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    let (qid, q) = wait_parked(&engine, id);
    assert_eq!(q.kind, Q_CONFLICT);
    assert!(q.allowed_answers & A_KEEP_BOTH != 0);
    engine.answer(id, qid, Answer::KeepBoth { all: false }).unwrap();
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"old");
    assert_eq!(std::fs::read(dst.join("a (1).txt")).unwrap(), b"new");
}

#[test]
fn conflict_skip_all_does_not_swallow_io_errors() {
    if read_uid() == 0 {
        eprintln!("skipping: running as root");
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let (t, engine) = local_env();
    let src = t.path().join("s");
    let dst = t.path().join("d");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("a.txt"), b"conflict").unwrap();
    std::fs::write(src.join("locked.txt"), b"unreadable").unwrap();
    std::fs::set_permissions(src.join("locked.txt"), std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::write(dst.join("a.txt"), b"old").unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src.join("a.txt")), loc(&src.join("locked.txt"))],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    let (qid, q) = wait_parked(&engine, id);
    assert_eq!(q.kind, Q_CONFLICT);
    answer_job(&engine, id, qid, Answer::Skip { all: true });

    // The unreadable file must still produce an error question.
    let (qid, q) = wait_next_question(&engine, id, Some(qid));
    assert_eq!(q.kind, Q_ERROR, "skip-all for a conflict must not skip errors");
    assert_eq!(q.error_code, fs_types::FsErrorKind::AccessDenied.code());
    answer_job(&engine, id, qid, Answer::Skip { all: true });
    std::fs::set_permissions(src.join("locked.txt"), std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(wait_finished(&engine, id), STATE_DONE);
    assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"old");
    assert!(!dst.join("locked.txt").exists());
}

#[test]
fn scan_error_does_not_abort_the_job() {
    if read_uid() == 0 {
        eprintln!("skipping: running as root");
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let (t, engine) = local_env();
    let src = t.path().join("s");
    std::fs::create_dir_all(src.join("bad")).unwrap();
    std::fs::write(src.join("ok.txt"), b"fine").unwrap();
    std::fs::write(src.join("bad/inside.txt"), b"hidden").unwrap();
    std::fs::set_permissions(src.join("bad"), std::fs::Permissions::from_mode(0o000)).unwrap();
    let dst = t.path().join("d");
    std::fs::create_dir(&dst).unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src)],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    let (qid, q) = wait_parked(&engine, id);
    assert_eq!(q.kind, Q_ERROR);
    assert!(q.allowed_answers & A_RETRY != 0);
    assert!(q.allowed_answers & A_SKIP != 0);
    answer_job(&engine, id, qid, Answer::Skip { all: true });
    let state = answer_errors_until_done(&engine, id, Some(qid));
    std::fs::set_permissions(src.join("bad"), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(state, STATE_DONE);
    assert_eq!(std::fs::read(dst.join("s/ok.txt")).unwrap(), b"fine");
    let s = engine.snapshot(id).unwrap();
    assert!(s.errors >= 1);
}

#[test]
fn copy_into_itself_is_refused() {
    let (t, engine) = local_env();
    let tree = t.path().join("tree");
    std::fs::create_dir_all(tree.join("sub")).unwrap();
    std::fs::write(tree.join("file"), b"x").unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&tree)],
        target_dir: loc(&tree.join("sub")),
        preserve: Preserve::Basic,
    });
    let (qid, q) = wait_parked(&engine, id);
    assert_eq!(q.kind, Q_INTO_ITSELF);
    assert_eq!(q.src_name, b"tree");
    answer_job(&engine, id, qid, Answer::Skip { all: true });
    assert_eq!(wait_finished(&engine, id), STATE_DONE);
    assert!(!tree.join("sub/tree").exists());
    assert!(tree.join("file").exists());
}

#[test]
fn copy_onto_the_same_inode_is_a_noop() {
    let (t, engine) = local_env();
    let src = t.path().join("s");
    let dst = t.path().join("d");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("a"), b"same").unwrap();
    std::fs::hard_link(src.join("a"), dst.join("a")).unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src.join("a"))],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    assert_eq!(std::fs::read(dst.join("a")).unwrap(), b"same");
    let s = engine.snapshot(id).unwrap();
    assert!(s.skipped >= 1);
    assert_eq!(s.files_done, 0);
}

#[test]
fn copy_into_the_same_directory_uses_duplicate_naming() {
    let (t, engine) = local_env();
    let dir = t.path().join("here");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), b"content").unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&dir.join("a.txt"))],
        target_dir: loc(&dir),
        preserve: Preserve::Basic,
    });
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"content");
    assert_eq!(std::fs::read(dir.join("a (1).txt")).unwrap(), b"content");
}

#[test]
fn delete_tree_never_follows_symlinks() {
    let (t, engine) = local_env();
    let tree = t.path().join("tree");
    std::fs::create_dir_all(tree.join("sub")).unwrap();
    std::fs::write(tree.join("sub/file"), b"x").unwrap();
    let outside = t.path().join("outside");
    std::fs::write(&outside, b"keep me").unwrap();
    std::os::unix::fs::symlink(&outside, tree.join("link-out")).unwrap();
    std::os::unix::fs::symlink(&tree, tree.join("loop")).unwrap();

    let id = engine.submit(JobSpec::Delete { paths: vec![loc(&tree)] });
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    assert!(!tree.exists());
    assert_eq!(std::fs::read(&outside).unwrap(), b"keep me");
}

#[test]
fn rename_mkdir_and_create_file() {
    let (t, engine) = local_env();
    let dir = t.path().join("d");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("old"), b"x").unwrap();

    let id = engine.submit(JobSpec::Rename {
        path: loc(&dir.join("old")),
        new_name: b"new".to_vec(),
    });
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    assert!(dir.join("new").exists());
    assert!(!dir.join("old").exists());

    let id = engine.submit(JobSpec::Mkdir { path: loc(&dir.join("made")) });
    assert_eq!(wait_finished(&engine, id), STATE_DONE);
    assert!(dir.join("made").is_dir());

    let id = engine.submit(JobSpec::CreateFile { path: loc(&dir.join("made/empty")) });
    assert_eq!(wait_finished(&engine, id), STATE_DONE);
    assert_eq!(std::fs::metadata(dir.join("made/empty")).unwrap().len(), 0);

    // Rename onto an existing name must fail (no replace).
    std::fs::write(dir.join("exists"), b"y").unwrap();
    let id = engine.submit(JobSpec::Rename {
        path: loc(&dir.join("new")),
        new_name: b"exists".to_vec(),
    });
    assert_eq!(wait_finished(&engine, id), STATE_FAILED);
    assert_eq!(
        engine.job_error(id).unwrap().kind,
        fs_types::FsErrorKind::Exists
    );
    assert!(dir.join("new").exists());
}

#[test]
fn cancel_mid_copy_leaves_no_partial_target() {
    let (t, engine) = faulty_env(Some(Duration::from_millis(2)), None);
    let src = t.path().join("big.bin");
    std::fs::write(&src, vec![9u8; 4 * 1024 * 1024]).unwrap();
    let dst = t.path().join("d");
    std::fs::create_dir(&dst).unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![faulty_source(&src)],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    assert!(wait_until(
        || engine
            .snapshot(id)
            .map(|s| s.bytes_done > 0 && !matches!(s.state, STATE_DONE | STATE_CANCELLED))
            .unwrap_or(false),
        Duration::from_secs(10)
    ));
    let start = Instant::now();
    engine.cancel(id);
    let state = wait_finished(&engine, id);
    assert_eq!(state, STATE_CANCELLED);
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(!dst.join("big.bin").exists(), "partial target must be removed");
    let leftovers: Vec<_> = std::fs::read_dir(&dst)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(leftovers.is_empty(), "leftovers: {leftovers:?}");
}

#[test]
fn atomic_replace_keeps_the_old_target_when_the_source_fails() {
    let (t, engine) = faulty_env(None, Some(2));
    let src = t.path().join("src.bin");
    std::fs::write(&src, b"NEW CONTENT").unwrap();
    let dst = t.path().join("d");
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(dst.join("src.bin"), b"OLD CONTENT").unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![faulty_source(&src)],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    // First the conflict question, then the injected read failure.
    let (qid, q) = wait_parked(&engine, id);
    assert_eq!(q.kind, Q_CONFLICT);
    answer_job(&engine, id, qid, Answer::Replace { all: false });
    let (qid2, q2) = wait_next_question(&engine, id, Some(qid));
    assert_eq!(q2.kind, Q_ERROR);
    answer_job(&engine, id, qid2, Answer::Skip { all: true });
    assert_eq!(wait_finished(&engine, id), STATE_DONE);
    assert_eq!(std::fs::read(dst.join("src.bin")).unwrap(), b"OLD CONTENT");
    let leftovers: Vec<_> = std::fs::read_dir(&dst)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(leftovers, vec!["src.bin".to_string()]);
}

#[test]
fn progress_snapshots_stay_consistent_while_copying() {
    let (t, engine) = faulty_env(Some(Duration::from_micros(200)), None);
    let src = t.path().join("f.bin");
    std::fs::write(&src, vec![1u8; 8 * 1024 * 1024]).unwrap();
    let dst = t.path().join("d");
    std::fs::create_dir(&dst).unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![faulty_source(&src)],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    let mut seen_mid = false;
    while !matches!(
        engine.state(id),
        Some(STATE_DONE | STATE_FAILED | STATE_CANCELLED)
    ) {
        let s = engine.snapshot(id).unwrap();
        assert!(
            s.bytes_done <= s.bytes_total,
            "bytes_done {} > bytes_total {}",
            s.bytes_done,
            s.bytes_total
        );
        assert!(
            s.files_done <= s.files_total,
            "files_done {} > files_total {}",
            s.files_done,
            s.files_total
        );
        if s.bytes_done > 0 && s.state == STATE_RUNNING {
            seen_mid = true;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(wait_finished(&engine, id), STATE_DONE);
    let s = engine.snapshot(id).unwrap();
    assert_eq!((s.bytes_done, s.bytes_total), (8 * 1024 * 1024, 8 * 1024 * 1024));
    assert!(seen_mid);
}

#[test]
fn pause_stops_progress_and_resume_finishes() {
    let (t, engine) = faulty_env(Some(Duration::from_millis(2)), None);
    let src = t.path().join("f.bin");
    std::fs::write(&src, vec![2u8; 2 * 1024 * 1024]).unwrap();
    let dst = t.path().join("d");
    std::fs::create_dir(&dst).unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![faulty_source(&src)],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    assert!(wait_until(
        || engine.snapshot(id).map(|s| s.bytes_done > 0).unwrap_or(false),
        Duration::from_secs(10)
    ));
    engine.pause(id);
    std::thread::sleep(Duration::from_millis(150));
    let a = engine.snapshot(id).unwrap().bytes_done;
    std::thread::sleep(Duration::from_millis(200));
    let b = engine.snapshot(id).unwrap().bytes_done;
    assert_eq!(a, b, "paused job must not copy more data");
    assert!(engine.snapshot(id).unwrap().flags & SNAP_FLAG_PAUSED != 0);
    engine.resume(id);
    assert_eq!(wait_finished(&engine, id), STATE_DONE);
    assert_eq!(std::fs::read(dst.join("f.bin")).unwrap().len(), 2 * 1024 * 1024);
}

#[test]
fn cancel_while_parked_on_a_question_ends_quickly() {
    let (t, engine) = local_env();
    let src = t.path().join("s");
    let dst = t.path().join("d");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("a"), b"new").unwrap();
    std::fs::write(dst.join("a"), b"old").unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src.join("a"))],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    let _ = wait_parked(&engine, id);
    let start = Instant::now();
    engine.cancel(id);
    let state = wait_state(&engine, id, |s| s == STATE_CANCELLED, Duration::from_secs(2));
    assert_eq!(state, STATE_CANCELLED);
    assert!(start.elapsed() < Duration::from_secs(1));
    assert_eq!(std::fs::read(dst.join("a")).unwrap(), b"old");
}

#[test]
fn snapshot_all_encodes_records_and_names() {
    let (t, engine) = local_env();
    let src = t.path().join("s");
    let dst = t.path().join("d");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("name-me.txt"), b"new").unwrap();
    std::fs::write(dst.join("name-me.txt"), b"old").unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src.join("name-me.txt"))],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    let _ = wait_parked(&engine, id);

    let mut buf = vec![0xAAu8; 7];
    engine.snapshot_all(&mut buf);
    assert!(
        buf.len() >= 7 + SNAPSHOT_LEN,
        "record + arena expected, got {} bytes",
        buf.len()
    );
    assert_eq!(&buf[..7], &[0xAAu8; 7]);
    let rec = JobSnapshot::decode(&buf[7..7 + SNAPSHOT_LEN]).unwrap();
    assert_eq!(rec.job_id, id);
    assert_eq!(rec.state, STATE_AWAITING_ANSWER);
    assert_eq!(rec.flags & SNAP_FLAG_HAS_QUESTION, SNAP_FLAG_HAS_QUESTION);
    assert_eq!(rec.question_id, rec.question_id.max(1));
    let name_off = rec.current_name_off as usize;
    let name_len = rec.current_name_len as usize;
    assert_eq!(
        &buf[name_off..name_off + name_len],
        b"name-me.txt",
        "current name is in the trailing arena"
    );
    engine.cancel(id);
    let _ = wait_finished(&engine, id);
}

#[test]
fn question_carries_names_kind_and_allowed_answers() {
    let (t, engine) = local_env();
    let src = t.path().join("s");
    let dst = t.path().join("d");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("a.txt"), b"new").unwrap();
    std::fs::write(dst.join("a.txt"), b"old").unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src.join("a.txt"))],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    let (_, q) = wait_parked(&engine, id);
    assert_eq!(q.src_name, b"a.txt");
    assert_eq!(q.dst_name, b"a.txt");
    assert_eq!(q.suggested_name, b"a.txt");
    assert!(q.dst.is_some());
    assert_eq!(q.src.kind(), fs_types::FileKind::File);
    assert_eq!(q.src.size, 3);
    assert_eq!(q.error_code, 0);
    // Invalid answers are rejected.
    assert!(engine.answer(id, q.question_id, Answer::Retry).is_err());
    answer_job(&engine, id, q.question_id, Answer::Cancel);
    assert_eq!(wait_finished(&engine, id), STATE_CANCELLED);
}

#[test]
fn move_across_filesystems_removes_the_source() {
    use std::os::unix::fs::MetadataExt;
    let (t, engine) = local_env();
    let shm = match tempfile::Builder::new()
        .prefix("blazer-jobs-shm-")
        .tempdir_in("/dev/shm")
    {
        Ok(d) => d,
        Err(e) => {
            eprintln!("skipping cross-fs move: /dev/shm unavailable: {e}");
            return;
        }
    };
    if std::fs::metadata(t.path()).unwrap().dev()
        == std::fs::metadata(shm.path()).unwrap().dev()
    {
        eprintln!("skipping cross-fs move: only one filesystem available");
        return;
    }
    let src = t.path().join("m.bin");
    std::fs::write(&src, vec![4u8; 2 * 1024 * 1024]).unwrap();
    let dst = shm.path().to_path_buf();
    let id = engine.submit(JobSpec::Move {
        sources: vec![loc(&src)],
        target_dir: loc(&dst),
    });
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    assert!(!src.exists());
    assert_eq!(std::fs::metadata(dst.join("m.bin")).unwrap().len(), 2 * 1024 * 1024);
}

#[test]
fn skip_totals_reduce_and_job_still_completes() {
    let (t, engine) = local_env();
    let src = t.path().join("s");
    let dst = t.path().join("d");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("a"), b"1111").unwrap();
    std::fs::write(src.join("b"), b"2222").unwrap();
    std::fs::write(dst.join("a"), b"old").unwrap();
    std::fs::write(dst.join("b"), b"old").unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src.join("a")), loc(&src.join("b"))],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    let (qid, _) = wait_parked(&engine, id);
    engine.answer(id, qid, Answer::Skip { all: true }).unwrap();
    assert_eq!(wait_finished(&engine, id), STATE_DONE);
    let s = engine.snapshot(id).unwrap();
    assert_eq!(s.skipped, 2);
    assert_eq!(s.files_total, 0);
    assert_eq!(s.bytes_total, 0);
    assert_eq!(s.files_done, 0);
    assert_eq!(std::fs::read(dst.join("a")).unwrap(), b"old");
}

#[test]
fn forget_only_removes_finished_jobs() {
    let (t, engine) = local_env();
    let dir = t.path().join("d");
    std::fs::create_dir(&dir).unwrap();
    let id = engine.submit(JobSpec::Mkdir { path: loc(&dir.join("x")) });
    assert_eq!(wait_finished(&engine, id), STATE_DONE);
    assert!(engine.forget(id));
    assert!(engine.snapshot(id).is_none());
}

#[test]
fn rename_rejects_slashes_and_dotdot() {
    let (t, engine) = local_env();
    let dir = t.path().join("d");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("a"), b"x").unwrap();
    for bad in [b"x/y".to_vec(), b"..".to_vec(), Vec::new()] {
        let id = engine.submit(JobSpec::Rename {
            path: loc(&dir.join("a")),
            new_name: bad,
        });
        assert_eq!(wait_finished(&engine, id), STATE_FAILED);
        assert_eq!(
            engine.job_error(id).unwrap().kind,
            fs_types::FsErrorKind::InvalidName
        );
    }
    assert!(dir.join("a").exists());
}

#[test]
fn move_within_one_directory_renames_without_copying() {
    let (t, engine) = local_env();
    let src = t.path().join("s");
    let dst = t.path().join("d");
    std::fs::create_dir(&src).unwrap();
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(src.join("f"), vec![7u8; 1024 * 1024]).unwrap();

    let id = engine.submit(JobSpec::Move {
        sources: vec![loc(&src.join("f"))],
        target_dir: loc(&dst),
    });
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    assert!(!src.join("f").exists());
    assert_eq!(std::fs::metadata(dst.join("f")).unwrap().len(), 1024 * 1024);
    let s = engine.snapshot(id).unwrap();
    // The rename copies no bytes but the totals must still be complete.
    assert_eq!(s.bytes_done, 1024 * 1024);
    assert_eq!(s.bytes_total, 1024 * 1024);
    assert_eq!((s.files_done, s.files_total), (1, 1));
}

#[test]
fn move_directory_on_one_filesystem_renames_the_subtree() {
    let (t, engine) = local_env();
    let src = t.path().join("tree");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::write(src.join("a"), b"1").unwrap();
    std::fs::write(src.join("sub/b"), b"22").unwrap();
    let dst = t.path().join("dst");
    std::fs::create_dir(&dst).unwrap();

    let id = engine.submit(JobSpec::Move {
        sources: vec![loc(&src)],
        target_dir: loc(&dst),
    });
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    assert!(!src.exists());
    assert_eq!(std::fs::read(dst.join("tree/a")).unwrap(), b"1");
    assert_eq!(std::fs::read(dst.join("tree/sub/b")).unwrap(), b"22");
    let s = engine.snapshot(id).unwrap();
    assert_eq!((s.files_done, s.files_total), (4, 4));
    assert_eq!((s.bytes_done, s.bytes_total), (3, 3));
}

#[test]
fn move_directory_across_filesystems_is_recursive_and_post_order() {
    use std::os::unix::fs::MetadataExt;
    let (t, engine) = local_env();
    let shm = match tempfile::Builder::new()
        .prefix("blazer-jobs-tree-")
        .tempdir_in("/dev/shm")
    {
        Ok(d) => d,
        Err(e) => {
            eprintln!("skipping cross-fs tree move: /dev/shm unavailable: {e}");
            return;
        }
    };
    if std::fs::metadata(t.path()).unwrap().dev()
        == std::fs::metadata(shm.path()).unwrap().dev()
    {
        eprintln!("skipping cross-fs tree move: only one filesystem available");
        return;
    }
    let src = t.path().join("tree");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::write(src.join("a"), b"1").unwrap();
    std::fs::write(src.join("sub/b"), vec![7u8; 256 * 1024]).unwrap();
    let dst = shm.path().to_path_buf();

    let id = engine.submit(JobSpec::Move {
        sources: vec![loc(&src)],
        target_dir: loc(&dst),
    });
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    assert!(!src.exists(), "source tree must be removed post-order");
    assert_eq!(std::fs::read(dst.join("tree/a")).unwrap(), b"1");
    assert_eq!(
        std::fs::read(dst.join("tree/sub/b")).unwrap().len(),
        256 * 1024
    );
    let s = engine.snapshot(id).unwrap();
    assert_eq!((s.files_done, s.files_total), (4, 4));
}

// ---------------------------------------------------------------------------
// Review regressions (proofs ported as inverted tests: they must pass now)

fn local_env_workers(n: usize) -> (tempfile::TempDir, JobEngine) {
    let dir = tmp();
    let registry = Arc::new(Registry::new());
    registry.register(RootSpec::Local, Arc::new(LocalBackend::new()));
    (dir, JobEngine::new(registry, n))
}

fn hook_env() -> (tempfile::TempDir, Arc<TestBackend>, JobEngine) {
    let dir = tmp();
    let backend = Arc::new(TestBackend::new(None, None));
    let registry = Arc::new(Registry::new());
    registry.register(RootSpec::Local, Arc::clone(&backend) as Arc<dyn Backend>);
    let engine = JobEngine::new(registry, 2);
    (dir, backend, engine)
}

#[test]
fn p7_worker_panic_ends_the_job_and_the_engine_stays_usable() {
    let (t, backend, engine) = hook_env();
    let src = t.path().join("s");
    std::fs::write(&src, b"x").unwrap();
    let dst = t.path().join("d");
    std::fs::create_dir(&dst).unwrap();
    *backend.panic_on.lock().unwrap() = Some(bp(&src));

    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src)],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    assert_eq!(
        wait_finished(&engine, id),
        STATE_FAILED,
        "a panicking job must end Failed"
    );
    assert_eq!(
        engine.job_error(id).unwrap().kind,
        fs_types::FsErrorKind::Internal
    );
    assert!(engine.forget(id), "a failed job must be forgettable");

    // The worker survived, and a later job still runs.
    *backend.panic_on.lock().unwrap() = None;
    let id2 = engine.submit(JobSpec::Mkdir {
        path: loc(&t.path().join("made")),
    });
    assert_eq!(wait_finished(&engine, id2), STATE_DONE);
    assert!(t.path().join("made").is_dir());

    let id3 = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src)],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    assert_eq!(wait_finished(&engine, id3), STATE_DONE);
    assert_eq!(std::fs::read(dst.join("s")).unwrap(), b"x");
}

#[test]
fn p8_submit_never_blocks_when_the_queue_is_busy() {
    let (t, engine) = local_env_workers(1);
    let src = t.path().join("s");
    std::fs::write(&src, b"x").unwrap();
    let dst = t.path().join("d");
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(dst.join("s"), b"old").unwrap();
    // The single worker parks on the first conflict.
    let first = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src)],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    let _ = wait_parked(&engine, first);

    let (tx, rx) = std::sync::mpsc::channel();
    let engine2 = Arc::new(engine);
    let e2 = Arc::clone(&engine2);
    let (s2, d2) = (src.clone(), dst.clone());
    std::thread::spawn(move || {
        for i in 0..70 {
            e2.submit(JobSpec::Copy {
                sources: vec![loc(&s2)],
                target_dir: loc(&d2),
                preserve: Preserve::Basic,
            });
            let _ = tx.send(i);
        }
    });
    let mut last = None;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        if let Ok(i) = rx.recv_timeout(Duration::from_millis(50)) {
            last = Some(i);
        }
    }
    assert_eq!(last, Some(69), "submit() must never block the caller");
    for id in engine2.job_ids() {
        engine2.cancel(id);
    }
}

#[test]
fn r1_queue_cap_marks_jobs_busy_instead_of_blocking() {
    let (t, engine) = local_env_workers(1);
    let src = t.path().join("s");
    std::fs::write(&src, b"x").unwrap();
    let dst = t.path().join("d");
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(dst.join("s"), b"old").unwrap();
    let parked = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src)],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    let _ = wait_parked(&engine, parked);

    let mut last_id = 0;
    for _ in 0..1030 {
        last_id = engine.submit(JobSpec::Copy {
            sources: vec![loc(&src)],
            target_dir: loc(&dst),
            preserve: Preserve::Basic,
        });
    }
    let e = engine
        .job_error(last_id)
        .expect("the job past the queue cap must be failed immediately");
    assert_eq!(e.kind, fs_types::FsErrorKind::Busy);
    for id in engine.job_ids() {
        engine.cancel(id);
    }
}

#[test]
fn w1_readonly_source_directory_still_copies_its_children() {
    use std::os::unix::fs::PermissionsExt;
    let (t, engine) = local_env();
    let src = t.path().join("ro");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(src.join("f"), b"child").unwrap();
    std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o555)).unwrap();
    let dst = t.path().join("out");
    std::fs::create_dir(&dst).unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src)],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    let state = wait_finished(&engine, id);
    std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(state, STATE_DONE, "{:?}", engine.job_error(id));
    assert_eq!(std::fs::read(dst.join("ro/f")).unwrap(), b"child");
    // The real mode is applied post-order.
    assert_eq!(
        std::fs::metadata(dst.join("ro")).unwrap().permissions().mode() & 0o777,
        0o555
    );
    let _ = std::fs::set_permissions(dst.join("ro"), std::fs::Permissions::from_mode(0o755));
}

#[test]
fn c2_into_itself_through_a_symlink_into_the_source_is_refused() {
    let (t, engine) = local_env();
    let src = t.path().join("a/src");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::create_dir_all(t.path().join("b")).unwrap();
    let link = t.path().join("b/link");
    std::os::unix::fs::symlink(src.join("sub"), &link).unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src)],
        target_dir: loc(&link),
        preserve: Preserve::Basic,
    });
    let (qid, q) = wait_parked(&engine, id);
    assert_eq!(q.kind, Q_INTO_ITSELF, "a symlink into the source must be caught");
    answer_job(&engine, id, qid, Answer::Skip { all: true });
    assert_eq!(wait_finished(&engine, id), STATE_DONE);
    assert!(
        !src.join("sub/src").exists(),
        "the copy must not have fed on its own output"
    );
}

#[test]
fn w6_paste_through_an_alias_duplicates_instead_of_skipping() {
    let (t, engine) = local_env();
    let real = t.path().join("real");
    std::fs::create_dir(&real).unwrap();
    std::fs::write(real.join("a.txt"), b"content").unwrap();
    let alias = t.path().join("alias");
    std::os::unix::fs::symlink(&real, &alias).unwrap();

    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&real.join("a.txt"))],
        target_dir: loc(&alias),
        preserve: Preserve::Basic,
    });
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    assert_eq!(std::fs::read(real.join("a.txt")).unwrap(), b"content");
    assert_eq!(
        std::fs::read(real.join("a (1).txt")).unwrap(),
        b"content",
        "pasting through an alias must duplicate, not skip"
    );
}

#[test]
fn c1_deep_tree_copy_and_delete_are_iterative() {
    use fs_backend::CancelToken;
    let (t, engine) = local_env();
    let root = t.path().join("deep");
    std::fs::create_dir(&root).unwrap();
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut p = bp(&root);
    for _ in 0..700 {
        p = p.join(b"d").unwrap();
        backend.mkdir(&p, None, &cx).unwrap();
    }
    std::fs::write(root.join("marker"), b"m").unwrap();
    let dst = t.path().join("out");
    std::fs::create_dir(&dst).unwrap();

    // This depth overflows a 2 MiB worker stack with the old recursive walk.
    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&root)],
        target_dir: loc(&dst),
        preserve: Preserve::Basic,
    });
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    let mut check = dst.join("deep");
    for _ in 0..700 {
        check = check.join("d");
    }
    assert!(check.is_dir());
    assert_eq!(std::fs::read(dst.join("deep/marker")).unwrap(), b"m");

    // And the same depth deletes iteratively.
    let id = engine.submit(JobSpec::Delete {
        paths: vec![loc(&dst.join("deep"))],
    });
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    assert!(!dst.join("deep").exists());
}

#[test]
fn t1_target_is_synced_before_the_source_is_unlinked() {
    use std::os::unix::fs::MetadataExt;
    let (t, backend, engine) = hook_env();
    let shm = match tempfile::Builder::new()
        .prefix("blazer-jobs-sync-")
        .tempdir_in("/dev/shm")
    {
        Ok(d) => d,
        Err(e) => {
            eprintln!("SKIPPED fsync-order test: /dev/shm unavailable: {e}");
            return;
        }
    };
    if std::fs::metadata(t.path()).unwrap().dev() == std::fs::metadata(shm.path()).unwrap().dev() {
        eprintln!("SKIPPED fsync-order test: only one filesystem available");
        return;
    }
    let src = t.path().join("m.bin");
    std::fs::write(&src, vec![3u8; 1024 * 1024]).unwrap();
    let id = engine.submit(JobSpec::Move {
        sources: vec![loc(&src)],
        target_dir: loc(shm.path()),
    });
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    let log = backend.log.lock().unwrap().clone();
    let dst_dir = shm.path().display().to_string();
    let sync_at = log
        .iter()
        .position(|l| l.starts_with("sync ") && l.contains(&dst_dir))
        .unwrap_or_else(|| panic!("no sync of the target directory in {log:?}"));
    let remove_at = log
        .iter()
        .position(|l| l == &format!("remove {}", src.display()))
        .unwrap_or_else(|| panic!("no source unlink in {log:?}"));
    assert!(
        sync_at < remove_at,
        "the target directory must be fsynced before the source is unlinked: {log:?}"
    );
}

#[test]
fn p9_failed_source_unlink_after_replace_keeps_the_new_target() {
    if read_uid() == 0 {
        eprintln!("SKIPPED: running as root, a 0555 source directory is still writable");
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let (t, engine) = faulty_env(None, None);
    let sdir = t.path().join("sdir");
    std::fs::create_dir(&sdir).unwrap();
    std::fs::write(sdir.join("x"), b"NEW").unwrap();
    std::fs::set_permissions(&sdir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let dst = t.path().join("d");
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(dst.join("x"), b"OLD VERSION").unwrap();

    let id = engine.submit(JobSpec::Move {
        sources: vec![faulty_source(&sdir.join("x"))],
        target_dir: loc(&dst),
    });
    let mut answered = Vec::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if let Some(q) = engine.question(id) {
            let rec = QuestionRecord::decode(q.as_slice()).unwrap();
            if !answered.contains(&rec.question_id) {
                answered.push(rec.question_id);
                let a = if rec.kind == Q_CONFLICT {
                    Answer::Replace { all: false }
                } else {
                    Answer::Skip { all: true }
                };
                answer_job(&engine, id, rec.question_id, a);
            }
        }
        if matches!(
            engine.state(id),
            Some(STATE_DONE | STATE_FAILED | STATE_CANCELLED)
        ) {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    std::fs::set_permissions(&sdir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        std::fs::read(sdir.join("x")).unwrap(),
        b"NEW",
        "the source must survive a failed unlink"
    );
    assert_eq!(
        std::fs::read(dst.join("x")).unwrap(),
        b"NEW",
        "the new target must not be undone after an atomic replace"
    );
}

// ---------------------------------------------------------------------------
// Round 4: per-item outcomes, submit-time policy and targets, pre-scan

mod outcomes {
    use super::*;
    use crate::outcome::{ItemOutcome, Presence, Resolution, SkipWhy};
    use crate::spec::{policy, JobOptions, TargetOverride};

    /// Host tree 1 = the fault backend (sources), Local = destinations.
    fn host_env(
        read_delay: Option<Duration>,
        fail_after: Option<usize>,
    ) -> (tempfile::TempDir, Arc<TestBackend>, JobEngine) {
        let dir = tmp();
        let backend = Arc::new(TestBackend::new(read_delay, fail_after));
        let registry = Arc::new(Registry::new());
        registry.register(RootSpec::Local, Arc::new(LocalBackend::new()));
        registry.register(RootSpec::Host { tree: 1 }, Arc::clone(&backend) as Arc<dyn Backend>);
        (dir, backend, JobEngine::new(registry, 1))
    }

    fn copy(sources: Vec<Location>, dst: &std::path::Path) -> JobSpec {
        JobSpec::Copy { sources, target_dir: loc(dst), preserve: Preserve::Basic }
    }

    fn names(dir: &std::path::Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn keep_both_folder_with_a_failed_child_records_the_renamed_destination() {
        // Reads fail after 2 bytes: "a" copies, "bbbbbb" fails.
        let (t, _b, engine) = host_env(None, Some(2));
        let src = t.path().join("src/dir");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a"), b"a").unwrap();
        std::fs::write(src.join("b"), b"bbbbbb").unwrap();
        let dst = t.path().join("dst");
        std::fs::create_dir_all(dst.join("dir")).unwrap();
        std::fs::write(dst.join("dir/own"), b"user's").unwrap();

        let id = engine.submit(copy(vec![faulty_source(&src)], &dst));
        let (q1, rec) = wait_parked(&engine, id);
        assert_eq!(rec.kind, Q_CONFLICT);
        answer_job(&engine, id, q1, Answer::KeepBoth { all: true });
        let (q2, rec2) = wait_next_question(&engine, id, Some(q1));
        assert_eq!(rec2.kind, Q_ERROR);
        answer_job(&engine, id, q2, Answer::Skip { all: true });
        assert_eq!(wait_finished(&engine, id), STATE_DONE);

        let r = engine.item_report(id).unwrap();
        assert!(r.recorded);
        assert_eq!(r.items.len(), 1);
        let top = &r.items[0];
        assert!(top.top_level);
        assert_eq!(top.outcome, ItemOutcome::Done);
        assert!(!top.complete, "a child failed");
        assert_eq!(top.resolution, Resolution::Renamed);
        assert_eq!(top.dst, Some(bp(&dst.join("dir (1)"))));
        assert_eq!(top.unfinished_descendants, 1);
        assert!(top.children_walked);
        assert!(!r.truncated);
        assert_eq!(r.descendants.len(), 1);
        let d = &r.descendants[0];
        assert_eq!(d.src, bp(&src.join("b")));
        assert_eq!(d.dst, Some(bp(&dst.join("dir (1)/b"))), "the failed child belongs in dir (1)");
        assert!(matches!(d.outcome, ItemOutcome::Failed { .. }));
        assert_eq!(d.src_state, Presence::Present);
        assert_eq!(d.dst_state, Presence::Absent);
        assert_eq!(r.policy & policy::KEEP_BOTH_ALL, policy::KEEP_BOTH_ALL);
        assert_eq!(names(&dst.join("dir")), vec!["own"], "the user's folder is untouched");

        // The retry: exactly that child, to its recorded destination.
        let (_t2, engine2) = local_env();
        let id2 = engine2.submit_with(
            copy(vec![loc(&src.join("b"))], &dst),
            JobOptions {
                policy: r.policy,
                targets: vec![Some(TargetOverride { path: d.dst.clone().unwrap(), replace: false })],
                ..Default::default()
            },
        );
        assert_eq!(wait_finished(&engine2, id2), STATE_DONE, "{:?}", engine2.job_error(id2));
        assert_eq!(std::fs::read(dst.join("dir (1)/b")).unwrap(), b"bbbbbb");
        assert_eq!(names(&dst.join("dir (1)")), vec!["a", "b"]);
        assert_eq!(names(&dst.join("dir")), vec!["own"]);
        assert_eq!(names(&dst), vec!["dir", "dir (1)"]);
        let r2 = engine2.item_report(id2).unwrap();
        assert_eq!(r2.items[0].outcome, ItemOutcome::Done);
        assert_eq!(r2.items[0].resolution, Resolution::New);
    }

    #[test]
    fn merge_into_an_existing_folder_records_existing_and_a_replace_retry_asks_nothing() {
        let (t, _b, engine) = host_env(None, Some(2));
        let src = t.path().join("src/dir");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("ok"), b"o").unwrap();
        std::fs::write(src.join("bad"), b"bad bytes").unwrap();
        let dst = t.path().join("dst");
        std::fs::create_dir_all(dst.join("dir")).unwrap();

        let id = engine.submit(copy(vec![faulty_source(&src)], &dst));
        let (q1, _) = wait_parked(&engine, id);
        answer_job(&engine, id, q1, Answer::Merge { all: false });
        answer_errors_until_done(&engine, id, Some(q1));
        let r = engine.item_report(id).unwrap();
        let top = &r.items[0];
        assert_eq!(top.resolution, Resolution::Existing);
        assert_eq!(top.dst, Some(bp(&dst.join("dir"))));
        assert!(!top.complete);
        assert_eq!(r.descendants.len(), 1);
        assert_eq!(r.descendants[0].dst, Some(bp(&dst.join("dir/bad"))));
        assert_eq!(r.policy & policy::MERGE_ALL, 0, "a single Merge is not sticky");

        // Re-submitting the whole folder with replace = merge: no question.
        let (_t2, engine2) = local_env();
        let id2 = engine2.submit_with(
            copy(vec![loc(&src)], &dst),
            JobOptions {
                policy: 0,
                targets: vec![Some(TargetOverride { path: bp(&dst.join("dir")), replace: true })],
                ..Default::default()
            },
        );
        // The child "ok" now conflicts (FileOntoFile) and is asked: only the
        // folder itself was answered.  Skip it.
        let (q, rec) = wait_parked(&engine2, id2);
        assert_eq!(rec.kind, Q_CONFLICT);
        assert_eq!(rec.src_name, b"ok".to_vec());
        answer_job(&engine2, id2, q, Answer::Skip { all: false });
        assert_eq!(wait_finished(&engine2, id2), STATE_DONE);
        assert_eq!(std::fs::read(dst.join("dir/bad")).unwrap(), b"bad bytes");
        let r2 = engine2.item_report(id2).unwrap();
        assert_eq!(r2.items[0].resolution, Resolution::Existing);
        assert_eq!(r2.descendants.len(), 1);
        assert_eq!(r2.descendants[0].outcome, ItemOutcome::Skipped(SkipWhy::Conflict));
    }

    #[test]
    fn replace_all_and_skip_all_policies_are_reported_and_honoured_at_submit() {
        let (t, engine) = local_env();
        let src = t.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        for n in ["x", "y"] {
            std::fs::write(src.join(n), b"NEW").unwrap();
        }
        let dst = t.path().join("dst");
        std::fs::create_dir_all(&dst).unwrap();
        for n in ["x", "y"] {
            std::fs::write(dst.join(n), b"OLD").unwrap();
        }
        let id = engine.submit(copy(vec![loc(&src.join("x"))], &dst));
        let (q, _) = wait_parked(&engine, id);
        answer_job(&engine, id, q, Answer::Replace { all: true });
        assert_eq!(wait_finished(&engine, id), STATE_DONE);
        let r = engine.item_report(id).unwrap();
        assert_eq!(r.items[0].outcome, ItemOutcome::Done);
        assert_eq!(r.items[0].resolution, Resolution::Existing);
        assert_eq!(r.policy, policy::REPLACE_ALL);

        // A job submitted with that policy replaces without asking.
        let id2 = engine.submit_with(
            copy(vec![loc(&src.join("y"))], &dst),
            JobOptions { policy: r.policy, ..Default::default() },
        );
        assert_eq!(wait_finished(&engine, id2), STATE_DONE);
        assert_eq!(std::fs::read(dst.join("y")).unwrap(), b"NEW");

        // Skip all: the conflict is the user's own decision.
        std::fs::write(dst.join("y"), b"OLD").unwrap();
        let id3 = engine.submit_with(
            copy(vec![loc(&src.join("y"))], &dst),
            JobOptions { policy: policy::SKIP_REPLACE_ALL, ..Default::default() },
        );
        assert_eq!(wait_finished(&engine, id3), STATE_DONE);
        assert_eq!(std::fs::read(dst.join("y")).unwrap(), b"OLD");
        let r3 = engine.item_report(id3).unwrap();
        assert_eq!(r3.items[0].outcome, ItemOutcome::Skipped(SkipWhy::Conflict));
        assert_eq!(r3.policy, policy::SKIP_REPLACE_ALL);
    }

    #[test]
    fn a_target_list_of_the_wrong_length_fails_the_job() {
        let (t, engine) = local_env();
        std::fs::write(t.path().join("a"), b"a").unwrap();
        let dst = t.path().join("d");
        std::fs::create_dir(&dst).unwrap();
        let id = engine.submit_with(
            copy(vec![loc(&t.path().join("a"))], &dst),
            JobOptions { policy: 0, targets: vec![None, None], ..Default::default() },
        );
        assert_eq!(wait_finished(&engine, id), STATE_FAILED);
        assert!(names(&dst).is_empty());
    }

    #[test]
    fn same_name_sources_from_two_folders_get_one_record_each() {
        let (t, engine) = local_env();
        for d in ["A", "B"] {
            std::fs::create_dir_all(t.path().join(d)).unwrap();
            std::fs::write(t.path().join(d).join("x.jpg"), d.as_bytes()).unwrap();
        }
        let dst = t.path().join("dst");
        std::fs::create_dir(&dst).unwrap();
        let id = engine.submit(copy(
            vec![loc(&t.path().join("A/x.jpg")), loc(&t.path().join("B/x.jpg"))],
            &dst,
        ));
        let (q, _) = wait_parked(&engine, id);
        answer_job(&engine, id, q, Answer::KeepBoth { all: false });
        assert_eq!(wait_finished(&engine, id), STATE_DONE);
        let r = engine.item_report(id).unwrap();
        assert_eq!(r.items[0].src, bp(&t.path().join("A/x.jpg")));
        assert_eq!(r.items[0].dst, Some(bp(&dst.join("x.jpg"))));
        assert_eq!(r.items[0].resolution, Resolution::New);
        assert_eq!(r.items[1].src, bp(&t.path().join("B/x.jpg")));
        assert_eq!(r.items[1].dst, Some(bp(&dst.join("x (1).jpg"))));
        assert_eq!(r.items[1].resolution, Resolution::Renamed);
        assert!(r.items.iter().all(|i| i.outcome == ItemOutcome::Done && i.complete));
    }

    #[test]
    fn cancel_mid_file_records_cancelled_without_a_partial_destination_and_later_items_not_started() {
        let (t, _b, engine) = host_env(Some(Duration::from_millis(2)), None);
        let big = t.path().join("big.bin");
        std::fs::write(&big, vec![9u8; 4 * 1024 * 1024]).unwrap();
        let later = t.path().join("later.txt");
        std::fs::write(&later, b"l").unwrap();
        let dst = t.path().join("d");
        std::fs::create_dir(&dst).unwrap();
        let id = engine.submit(copy(vec![faulty_source(&big), faulty_source(&later)], &dst));
        assert!(wait_until(
            || engine.snapshot(id).map(|s| s.bytes_done > 0).unwrap_or(false),
            Duration::from_secs(10)
        ));
        engine.cancel(id);
        assert_eq!(wait_finished(&engine, id), STATE_CANCELLED);
        let r = engine.item_report(id).unwrap();
        assert_eq!(r.items[0].outcome, ItemOutcome::Cancelled);
        assert_eq!(r.items[0].dst, Some(bp(&dst.join("big.bin"))));
        // A cancel never stats (the backend may be why): unknown, and the
        // partial copy is removed.
        assert_eq!(r.items[0].dst_state, Presence::Unknown);
        assert_eq!(r.items[0].src_state, Presence::Unknown);
        assert!(!dst.join("big.bin").exists(), "the partial copy is removed");
        assert_eq!(r.items[1].outcome, ItemOutcome::NotStarted);
        assert_eq!(r.items[1].dst, Some(bp(&dst.join("later.txt"))));
        assert!(names(&dst).is_empty());
    }

    #[test]
    fn cancel_mid_folder_records_the_file_in_progress_and_every_child_not_reached() {
        let (t, _b, engine) = host_env(Some(Duration::from_millis(2)), None);
        let src = t.path().join("dir");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("a.bin"), vec![1u8; 4 * 1024 * 1024]).unwrap();
        std::fs::write(src.join("z.txt"), b"z").unwrap();
        std::fs::write(src.join("sub/s.txt"), b"s").unwrap();
        let dst = t.path().join("d");
        std::fs::create_dir(&dst).unwrap();
        let id = engine.submit(copy(vec![faulty_source(&src)], &dst));
        // More than the two 1-byte files: a.bin is in progress.
        assert!(wait_until(
            || engine.snapshot(id).map(|s| s.bytes_done > 1024).unwrap_or(false),
            Duration::from_secs(10)
        ));
        engine.cancel(id);
        assert_eq!(wait_finished(&engine, id), STATE_CANCELLED);
        let r = engine.item_report(id).unwrap();
        let top = &r.items[0];
        assert_eq!(top.outcome, ItemOutcome::Cancelled);
        assert!(!top.complete);
        assert_eq!(top.dst, Some(bp(&dst.join("dir"))));
        assert_eq!(top.dst_state, Presence::Present);
        assert!(top.children_walked);
        // Every child of `dir` is unfinished: the one in progress, the rest
        // never reached (the listing order is the backend's).
        let mut srcs: Vec<BPath> = r.descendants.iter().map(|d| d.src.clone()).collect();
        srcs.sort();
        let mut want = vec![bp(&src.join("a.bin")), bp(&src.join("sub")), bp(&src.join("z.txt"))];
        want.sort();
        // Children copied before a.bin started (small ones listed first) are
        // done and absent from the list; a.bin itself must be there.
        assert!(srcs.contains(&bp(&src.join("a.bin"))), "{srcs:?}");
        assert!(srcs.iter().all(|s| want.contains(s)), "{srcs:?}");
        let a = r.descendants.iter().find(|d| d.src == bp(&src.join("a.bin"))).unwrap();
        assert_eq!(a.outcome, ItemOutcome::Cancelled);
        assert_eq!(a.dst, Some(bp(&dst.join("dir/a.bin"))));
        assert_eq!(a.dst_state, Presence::Unknown, "no stat after a cancel");
        assert!(!dst.join("dir/a.bin").exists());
        assert_eq!(top.unfinished_descendants as usize, r.descendants.len());
        for d in &r.descendants {
            if d.src != bp(&src.join("a.bin")) {
                assert_eq!(d.outcome, ItemOutcome::NotStarted);
                let name = d.src.file_name().unwrap().to_vec();
                assert_eq!(d.dst, Some(bp(&dst.join("dir")).join(&name).unwrap()));
            }
        }
    }

    #[test]
    fn move_fallback_failing_between_copy_and_delete_says_what_exists_where() {
        // Source on the fault backend, destination local: the move copies,
        // then removing the source fails.
        let (t, b, engine) = host_env(None, None);
        let src = t.path().join("m.txt");
        std::fs::write(&src, b"MOVE ME").unwrap();
        let dst = t.path().join("d");
        std::fs::create_dir(&dst).unwrap();
        *b.fail_remove.lock().unwrap() = Some(bp(&src));
        let id = engine.submit(JobSpec::Move { sources: vec![faulty_source(&src)], target_dir: loc(&dst) });
        let (q, rec) = wait_parked(&engine, id);
        assert_eq!(rec.kind, Q_ERROR);
        answer_job(&engine, id, q, Answer::Skip { all: false });
        assert_eq!(wait_finished(&engine, id), STATE_DONE);
        let r = engine.item_report(id).unwrap();
        let top = &r.items[0];
        assert!(matches!(top.outcome, ItemOutcome::Failed { code, .. } if code == fs_types::FsErrorKind::AccessDenied.code()));
        assert_eq!(top.src_state, Presence::Present, "the source survived");
        assert_eq!(top.dst_state, Presence::Absent, "a new target is undone");
        assert!(src.exists());
        assert!(!dst.join("m.txt").exists());

        // Same after a Replace: the new copy must stay, and the record says
        // it is a complete copy with the source kept (S1: no Retry question,
        // a retry never copies it again).
        std::fs::write(dst.join("m.txt"), b"OLD").unwrap();
        let id2 = engine.submit(JobSpec::Move { sources: vec![faulty_source(&src)], target_dir: loc(&dst) });
        let (q1, rec1) = wait_parked(&engine, id2);
        assert_eq!(rec1.kind, Q_CONFLICT);
        answer_job(&engine, id2, q1, Answer::Replace { all: false });
        assert_eq!(wait_finished(&engine, id2), STATE_DONE);
        let r2 = engine.item_report(id2).unwrap();
        let top2 = &r2.items[0];
        assert!(matches!(top2.outcome, ItemOutcome::CopiedSourceKept { code, .. } if code == fs_types::FsErrorKind::AccessDenied.code()), "{top2:?}");
        assert_eq!(top2.resolution, Resolution::Existing);
        assert_eq!(top2.src_state, Presence::Present);
        assert_eq!(top2.dst_state, Presence::Present);
        assert_eq!(std::fs::read(dst.join("m.txt")).unwrap(), b"MOVE ME");
    }

    #[test]
    fn move_folder_with_a_failed_child_keeps_the_rest_and_a_merge_retry_finishes_it() {
        let (t, b, engine) = host_env(None, None);
        let src = t.path().join("dir");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("ok"), b"o").unwrap();
        std::fs::write(src.join("stuck"), b"s").unwrap();
        let dst = t.path().join("d");
        std::fs::create_dir_all(dst.join("dir")).unwrap();
        std::fs::write(dst.join("dir/own"), b"user").unwrap();
        *b.fail_remove.lock().unwrap() = Some(bp(&src.join("stuck")));
        let id = engine.submit(JobSpec::Move { sources: vec![faulty_source(&src)], target_dir: loc(&dst) });
        let (q1, _) = wait_parked(&engine, id);
        answer_job(&engine, id, q1, Answer::KeepBoth { all: false });
        answer_errors_until_done(&engine, id, Some(q1));
        let r = engine.item_report(id).unwrap();
        let top = &r.items[0];
        assert_eq!(top.dst, Some(bp(&dst.join("dir (1)"))));
        assert!(!top.complete);
        assert_eq!(r.descendants.len(), 1);
        assert_eq!(r.descendants[0].src, bp(&src.join("stuck")));
        assert_eq!(names(&src), vec!["stuck"], "only the failed child is left in the source");

        // Retry the folder itself into its recorded destination, merging.
        *b.fail_remove.lock().unwrap() = None;
        let id2 = engine.submit_with(
            JobSpec::Move { sources: vec![faulty_source(&src)], target_dir: loc(&dst) },
            JobOptions {
                policy: r.policy,
                targets: vec![Some(TargetOverride { path: top.dst.clone().unwrap(), replace: true })],
                ..Default::default()
            },
        );
        assert_eq!(wait_finished(&engine, id2), STATE_DONE, "{:?}", engine.job_error(id2));
        assert!(!src.exists());
        assert_eq!(names(&dst.join("dir (1)")), vec!["ok", "stuck"]);
        assert_eq!(names(&dst.join("dir")), vec!["own"]);
        let r2 = engine.item_report(id2).unwrap();
        assert_eq!(r2.items[0].outcome, ItemOutcome::Done);
        assert!(r2.items[0].complete);
    }

    #[test]
    fn a_cancel_at_a_conflict_leaves_the_rest_not_started() {
        let (t, engine) = local_env();
        for n in ["a", "b"] {
            std::fs::write(t.path().join(n), n.as_bytes()).unwrap();
        }
        let dst = t.path().join("d");
        std::fs::create_dir(&dst).unwrap();
        std::fs::write(dst.join("a"), b"old").unwrap();
        let id = engine.submit(copy(vec![loc(&t.path().join("a")), loc(&t.path().join("b"))], &dst));
        let (q, _) = wait_parked(&engine, id);
        answer_job(&engine, id, q, Answer::Cancel);
        assert_eq!(wait_finished(&engine, id), STATE_CANCELLED);
        let r = engine.item_report(id).unwrap();
        assert_eq!(r.items[0].outcome, ItemOutcome::Cancelled);
        assert_eq!(r.items[0].resolution, Resolution::Planned);
        assert_eq!(r.items[1].outcome, ItemOutcome::NotStarted);
    }

    #[test]
    fn move_onto_itself_and_a_missing_source() {
        let (t, engine) = local_env();
        let d = t.path().join("d");
        std::fs::create_dir(&d).unwrap();
        std::fs::write(d.join("here"), b"h").unwrap();
        let id = engine.submit(JobSpec::Move {
            sources: vec![loc(&d.join("here")), loc(&t.path().join("gone"))],
            target_dir: loc(&d),
        });
        assert_eq!(wait_finished(&engine, id), STATE_DONE);
        let r = engine.item_report(id).unwrap();
        assert_eq!(r.items[0].outcome, ItemOutcome::Skipped(SkipWhy::AlreadyThere));
        assert!(r.items[0].complete);
        assert!(matches!(r.items[1].outcome, ItemOutcome::Failed { code, .. } if code == fs_types::FsErrorKind::NotFound.code()));
        assert_eq!(r.items[1].src_state, Presence::Absent);
    }

    #[test]
    fn jobs_other_than_copy_move_record_nothing() {
        let (t, engine) = local_env();
        let id = engine.submit(JobSpec::Mkdir { path: loc(&t.path().join("m")) });
        assert_eq!(wait_finished(&engine, id), STATE_DONE);
        assert!(!engine.item_report(id).unwrap().recorded);
        assert!(engine.item_report(987_654).is_none());
    }

    #[test]
    fn descendant_list_is_capped_with_a_flag_and_counts_stay_exact() {
        use crate::outcome::{ItemRecord, ItemReport, DESCENDANT_CAP};
        let mut r = ItemReport::default();
        r.init(vec![ItemRecord::not_started(0, true, BPath::root(), None)]);
        for _ in 0..DESCENDANT_CAP + 5 {
            r.push_descendant(ItemRecord::not_started(0, false, BPath::root(), None));
        }
        assert!(r.truncated);
        assert_eq!(r.descendants.len(), DESCENDANT_CAP);
        assert_eq!(r.items[0].unfinished_descendants as usize, DESCENDANT_CAP + 5);
        // Replacing the top record keeps its count.
        r.set_top(0, ItemRecord::not_started(0, true, BPath::root(), None));
        assert_eq!(r.items[0].unfinished_descendants as usize, DESCENDANT_CAP + 5);
    }
}

mod prescan_tests {
    use super::*;
    use crate::prescan::{prescan, PrescanLimits};

    fn registry() -> Registry {
        let r = Registry::new();
        r.register(RootSpec::Local, Arc::new(LocalBackend::new()));
        r
    }

    #[test]
    fn counts_files_folders_and_bytes() {
        let t = tmp();
        let d = t.path().join("dir");
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("a"), vec![0u8; 100]).unwrap();
        std::fs::write(d.join("sub/b"), vec![0u8; 23]).unwrap();
        std::fs::write(t.path().join("c"), vec![0u8; 7]).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", d.join("link")).unwrap();
        let token = fs_backend::CancelToken::new();
        let mut calls = 0;
        let r = prescan(
            &registry(),
            &[loc(&d), loc(&t.path().join("c")), loc(&t.path().join("missing"))],
            PrescanLimits::default(),
            &token,
            &mut |_| calls += 1,
        )
        .unwrap();
        assert!(r.complete);
        assert_eq!(r.dirs, 2);
        assert_eq!(r.files, 4, "a, b, c and the link (not followed)");
        assert_eq!(r.bytes, 130);
        assert_eq!(r.unreadable, 1);
        assert!(calls >= 1);
    }

    #[test]
    fn stops_at_the_entry_limit_and_on_cancel() {
        let t = tmp();
        let d = t.path().join("many");
        std::fs::create_dir(&d).unwrap();
        for i in 0..50 {
            std::fs::write(d.join(format!("f{i}")), b"x").unwrap();
        }
        let token = fs_backend::CancelToken::new();
        let limits = PrescanLimits { max_entries: 10, max_time: Duration::from_secs(10) };
        let r = prescan(&registry(), &[loc(&d)], limits, &token, &mut |_| {}).unwrap();
        assert!(!r.complete);
        assert_eq!(r.entries(), 10);

        let zero = PrescanLimits { max_entries: 1_000_000, max_time: Duration::ZERO };
        let r = prescan(&registry(), &[loc(&d)], zero, &token, &mut |_| {}).unwrap();
        assert!(!r.complete, "a zero time budget stops at once");

        token.cancel();
        let e = prescan(&registry(), &[loc(&d)], PrescanLimits::default(), &token, &mut |_| {}).unwrap_err();
        assert!(e.is_interrupted());
    }

    /// Review item 4: limits and cancel are checked inside a listing, so a
    /// huge (here endless) folder cannot hold the count.
    #[test]
    fn limits_and_cancel_stop_a_listing_that_does_not_end() {
        let t = tmp();
        let d = t.path().join("endless");
        std::fs::create_dir(&d).unwrap();
        let backend = Arc::new(TestBackend::new(None, None));
        *backend.endless_list.lock().unwrap() = Some(bp(&d));
        let reg = Registry::new();
        reg.register(RootSpec::Host { tree: 1 }, Arc::clone(&backend) as Arc<dyn Backend>);
        let src = [faulty_source(&d)];
        let token = fs_backend::CancelToken::new();

        let start = Instant::now();
        let r = prescan(&reg, &src, PrescanLimits { max_entries: 1_000_000, max_time: Duration::from_millis(200) }, &token, &mut |_| {}).unwrap();
        assert!(!r.complete);
        assert!(start.elapsed() < Duration::from_secs(2), "time limit took {:?}", start.elapsed());

        let start = Instant::now();
        let r = prescan(&reg, &src, PrescanLimits { max_entries: 10, max_time: Duration::from_secs(60) }, &token, &mut |_| {}).unwrap();
        assert!(!r.complete);
        assert!(start.elapsed() < Duration::from_secs(2), "entry limit took {:?}", start.elapsed());

        let c = token.clone();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            c.cancel();
        });
        let start = Instant::now();
        let e = prescan(&reg, &src, PrescanLimits { max_entries: 1_000_000, max_time: Duration::from_secs(60) }, &token, &mut |_| {}).unwrap_err();
        canceller.join().unwrap();
        assert!(e.is_interrupted());
        assert!(start.elapsed() < Duration::from_secs(2), "cancel took {:?}", start.elapsed());
    }
}

mod outcomes_listing {
    use super::*;
    use crate::outcome::{ItemOutcome, Presence, Resolution};

    #[test]
    fn a_folder_whose_listing_failed_is_unfinished_as_a_whole() {
        use std::os::unix::fs::PermissionsExt;
        if read_uid() == 0 {
            eprintln!("skipping: root lists a mode-000 folder");
            return;
        }
        let (t, engine) = local_env();
        let src = t.path().join("top");
        std::fs::create_dir_all(src.join("shut")).unwrap();
        std::fs::write(src.join("shut/x"), b"x").unwrap();
        std::fs::set_permissions(src.join("shut"), std::fs::Permissions::from_mode(0o300)).unwrap();
        let dst = t.path().join("d");
        std::fs::create_dir(&dst).unwrap();
        let id = engine.submit(JobSpec::Copy { sources: vec![loc(&src)], target_dir: loc(&dst), preserve: Preserve::Basic });
        answer_errors_until_done(&engine, id, None);
        std::fs::set_permissions(src.join("shut"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let r = engine.item_report(id).unwrap();
        let top = &r.items[0];
        assert_eq!(top.outcome, ItemOutcome::Done);
        assert!(!top.complete);
        assert!(top.children_walked);
        assert_eq!(r.descendants.len(), 1);
        let d = &r.descendants[0];
        assert_eq!(d.src, bp(&src.join("shut")));
        assert!(matches!(d.outcome, ItemOutcome::Failed { .. }));
        assert_eq!(d.is_dir, Some(true));
        assert!(!d.children_walked, "its children were never read");
        assert_eq!(d.resolution, Resolution::New);
        assert_eq!(d.dst_state, Presence::Present, "created before the listing failed");
    }
}

mod listing_retry {
    use super::*;

    #[test]
    fn retry_after_a_listing_error_lists_again_without_a_loop_or_a_conflict() {
        use std::os::unix::fs::PermissionsExt;
        if read_uid() == 0 {
            eprintln!("skipping: root lists a mode-000 folder");
            return;
        }
        let (t, engine) = local_env();
        let src = t.path().join("shut");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("x"), b"x").unwrap();
        let dst = t.path().join("d");
        std::fs::create_dir(&dst).unwrap();
        // Listable for the scan, then not for the transfer: answer the scan
        // question only after closing it.
        std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o300)).unwrap();
        let id = engine.submit(JobSpec::Copy { sources: vec![loc(&src)], target_dir: loc(&dst), preserve: Preserve::Basic });
        // Scan error (listing) first: skip it, the transfer lists again.
        let (q1, r1) = wait_parked(&engine, id);
        assert_eq!(r1.kind, Q_ERROR);
        answer_job(&engine, id, q1, Answer::Skip { all: false });
        // The transfer's listing error: open the folder, then Retry.
        let (q2, r2) = wait_next_question(&engine, id, Some(q1));
        assert_eq!(r2.kind, Q_ERROR, "a listing error, not a conflict");
        std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o755)).unwrap();
        answer_job(&engine, id, q2, Answer::Retry);
        assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
        assert!(engine.question(id).is_none());
        assert_eq!(std::fs::read(dst.join("shut/x")).unwrap(), b"x");
        assert_eq!(std::fs::read_dir(&dst).unwrap().count(), 1, "no second folder");
        let r = engine.item_report(id).unwrap();
        assert_eq!(r.items[0].outcome, crate::outcome::ItemOutcome::Done);
        assert!(r.items[0].complete);
        assert_eq!(engine.snapshot(id).unwrap().errors, 2, "the two answered errors");
    }

    #[test]
    fn retry_after_a_failed_mkdir_creates_the_folder_instead_of_reporting_a_loop() {
        use std::os::unix::fs::PermissionsExt;
        if read_uid() == 0 {
            eprintln!("skipping: root writes into a mode-500 folder");
            return;
        }
        let (t, engine) = local_env();
        let src = t.path().join("dir");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("x"), b"x").unwrap();
        let dst = t.path().join("d");
        std::fs::create_dir(&dst).unwrap();
        std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o500)).unwrap();
        let id = engine.submit(JobSpec::Copy { sources: vec![loc(&src)], target_dir: loc(&dst), preserve: Preserve::Basic });
        let (q, r) = wait_parked(&engine, id);
        assert_eq!(r.kind, Q_ERROR);
        std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o755)).unwrap();
        answer_job(&engine, id, q, Answer::Retry);
        assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
        assert_eq!(std::fs::read(dst.join("dir/x")).unwrap(), b"x");
        let rep = engine.item_report(id).unwrap();
        assert_eq!(rep.items[0].outcome, crate::outcome::ItemOutcome::Done);
        assert!(rep.items[0].complete);
    }
}

// ---------------------------------------------------------------------------
// Round 4 review fixes: retries never overwrite what the user kept

mod retry_review {
    use super::*;
    use crate::outcome::{ItemOutcome, SkipWhy};
    use crate::spec::{policy, JobOptions, TargetOverride};

    fn host_env() -> (tempfile::TempDir, Arc<TestBackend>, JobEngine) {
        let dir = tmp();
        let backend = Arc::new(TestBackend::new(None, None));
        let registry = Arc::new(Registry::new());
        registry.register(RootSpec::Local, Arc::new(LocalBackend::new()));
        registry.register(RootSpec::Host { tree: 1 }, Arc::clone(&backend) as Arc<dyn Backend>);
        (dir, backend, JobEngine::new(registry, 1))
    }

    fn names(dir: &std::path::Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    fn read(p: std::path::PathBuf) -> String {
        String::from_utf8(std::fs::read(p).unwrap()).unwrap()
    }

    /// The reviewer's case: a move merged into a folder holding the user's
    /// a.txt (answered Skip) and b.txt (answered Replace all), one child
    /// failed.  The retry the app now builds: only the failed child, to its
    /// recorded destination, plus the source folders to rmdir if empty.
    #[test]
    fn move_retry_with_deliberate_skips_keeps_the_users_file_and_its_source() {
        let (t, b, engine) = host_env();
        let src = t.path().join("src/dir");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("a.txt"), b"SRC-A").unwrap();
        std::fs::write(src.join("b.txt"), b"SRC-B").unwrap();
        std::fs::write(src.join("sub/c.txt"), b"SRC-C").unwrap();
        let dst = t.path().join("dst");
        std::fs::create_dir_all(dst.join("dir")).unwrap();
        std::fs::write(dst.join("dir/a.txt"), b"USER-A").unwrap();
        std::fs::write(dst.join("dir/b.txt"), b"USER-B").unwrap();
        *b.fail_remove.lock().unwrap() = Some(bp(&src.join("sub/c.txt")));

        let id = engine.submit(JobSpec::Move { sources: vec![faulty_source(&src)], target_dir: loc(&dst) });
        let (q1, r1) = wait_parked(&engine, id);
        assert_eq!((r1.kind, r1.src_name.as_slice()), (Q_CONFLICT, &b"dir"[..]));
        answer_job(&engine, id, q1, Answer::Merge { all: false });
        let (q2, r2) = wait_next_question(&engine, id, Some(q1));
        assert_eq!((r2.kind, r2.src_name.as_slice()), (Q_CONFLICT, &b"a.txt"[..]));
        answer_job(&engine, id, q2, Answer::Skip { all: false });
        let (q3, r3) = wait_next_question(&engine, id, Some(q2));
        assert_eq!((r3.kind, r3.src_name.as_slice()), (Q_CONFLICT, &b"b.txt"[..]));
        answer_job(&engine, id, q3, Answer::Replace { all: true });
        let (q4, r4) = wait_next_question(&engine, id, Some(q3));
        assert_eq!(r4.kind, Q_ERROR);
        answer_job(&engine, id, q4, Answer::Skip { all: false });
        assert_eq!(wait_finished(&engine, id), STATE_DONE);

        let r = engine.item_report(id).unwrap();
        assert_eq!(r.policy, policy::REPLACE_ALL);
        assert_eq!(r.descendants.len(), 2);
        let a = r.descendants.iter().find(|d| d.src == bp(&src.join("a.txt"))).unwrap();
        assert_eq!(a.outcome, ItemOutcome::Skipped(SkipWhy::Conflict));
        let c = r.descendants.iter().find(|d| d.src == bp(&src.join("sub/c.txt"))).unwrap();
        assert!(matches!(c.outcome, ItemOutcome::Failed { .. }));

        // The retry: c.txt alone, sticky Replace all kept (no folder in it).
        *b.fail_remove.lock().unwrap() = None;
        let id2 = engine.submit_with(
            JobSpec::Move { sources: vec![faulty_source(&src.join("sub/c.txt"))], target_dir: loc(&dst) },
            JobOptions {
                policy: r.policy,
                targets: vec![Some(TargetOverride { path: c.dst.clone().unwrap(), replace: false })],
                prune: vec![faulty_source(&src.join("sub")), faulty_source(&src)],
            },
        );
        assert_eq!(wait_finished(&engine, id2), STATE_DONE, "{:?}", engine.job_error(id2));
        // On disk: the user's a.txt untouched, its source kept, the rest moved.
        assert_eq!(read(dst.join("dir/a.txt")), "USER-A");
        assert_eq!(read(dst.join("dir/b.txt")), "SRC-B");
        assert_eq!(read(dst.join("dir/sub/c.txt")), "SRC-C");
        assert_eq!(names(&src), vec!["a.txt"], "the emptied sub/ is removed, a.txt stays");
        assert_eq!(read(src.join("a.txt")), "SRC-A");
    }

    #[test]
    fn prune_never_removes_a_folder_that_is_not_empty_nor_one_outside_the_sources() {
        let (t, engine) = local_env();
        let src = t.path().join("s");
        std::fs::create_dir_all(src.join("full")).unwrap();
        std::fs::create_dir_all(t.path().join("unrelated")).unwrap();
        std::fs::write(src.join("full/keep"), b"k").unwrap();
        std::fs::write(src.join("m"), b"m").unwrap();
        let dst = t.path().join("d");
        std::fs::create_dir(&dst).unwrap();
        let id = engine.submit_with(
            JobSpec::Move { sources: vec![loc(&src.join("m"))], target_dir: loc(&dst) },
            JobOptions {
                prune: vec![loc(&src.join("full")), loc(&t.path().join("unrelated")), loc(&src)],
                ..Default::default()
            },
        );
        assert_eq!(wait_finished(&engine, id), STATE_DONE);
        assert_eq!(read(dst.join("m")), "m");
        assert_eq!(read(src.join("full/keep")), "k");
        assert!(t.path().join("unrelated").is_dir(), "not an ancestor of a source: ignored");
        assert!(src.is_dir(), "still holds full/");
    }

    /// Inherited sticky answers never touch an item with a recorded target:
    /// no `dir (1)` split, no silent Skip.  They answer only their own kind.
    #[test]
    fn inherited_policy_never_answers_an_exact_target_and_keep_both_only_for_files() {
        let (t, engine) = local_env();
        let src = t.path().join("s/dir");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("x"), b"NEW").unwrap();
        let dst = t.path().join("d");
        std::fs::create_dir_all(dst.join("dir")).unwrap();
        std::fs::write(dst.join("dir/x"), b"OLD").unwrap();

        for bits in [policy::KEEP_BOTH_ALL, policy::SKIP_MERGE_ALL] {
            let id = engine.submit_with(
                JobSpec::Copy { sources: vec![loc(&src)], target_dir: loc(&dst), preserve: Preserve::Basic },
                JobOptions {
                    policy: bits,
                    targets: vec![Some(TargetOverride { path: bp(&dst.join("dir")), replace: false })],
                    ..Default::default()
                },
            );
            let (q, rec) = wait_parked(&engine, id);
            assert_eq!((rec.kind, rec.src_name.as_slice()), (Q_CONFLICT, &b"dir"[..]), "policy {bits} must ask");
            answer_job(&engine, id, q, Answer::Cancel);
            assert_eq!(wait_finished(&engine, id), STATE_CANCELLED);
            assert_eq!(names(&dst), vec!["dir"], "policy {bits}: no split folder");
        }

        // Without an exact target, inherited Keep both all: a folder conflict
        // is asked (never split), the file inside is kept both.
        let id = engine.submit_with(
            JobSpec::Copy { sources: vec![loc(&src)], target_dir: loc(&dst), preserve: Preserve::Basic },
            JobOptions { policy: policy::KEEP_BOTH_ALL, ..Default::default() },
        );
        let (q, rec) = wait_parked(&engine, id);
        assert_eq!((rec.kind, rec.src_name.as_slice()), (Q_CONFLICT, &b"dir"[..]));
        answer_job(&engine, id, q, Answer::Merge { all: false });
        assert_eq!(wait_finished(&engine, id), STATE_DONE);
        assert_eq!(names(&dst), vec!["dir"]);
        assert_eq!(names(&dst.join("dir")), vec!["x", "x (1)"]);
        assert_eq!(read(dst.join("dir/x")), "OLD");
        assert_eq!(read(dst.join("dir/x (1)")), "NEW");
    }

    /// Review item 7: the failed-child move with a STICKY first answer, retried
    /// the way the app now does it.
    #[test]
    fn move_folder_with_a_failed_child_and_a_sticky_keep_both() {
        let (t, b, engine) = host_env();
        let src = t.path().join("dir");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("ok"), b"o").unwrap();
        std::fs::write(src.join("stuck"), b"s").unwrap();
        let dst = t.path().join("d");
        std::fs::create_dir_all(dst.join("dir")).unwrap();
        std::fs::write(dst.join("dir/own"), b"user").unwrap();
        *b.fail_remove.lock().unwrap() = Some(bp(&src.join("stuck")));
        let id = engine.submit(JobSpec::Move { sources: vec![faulty_source(&src)], target_dir: loc(&dst) });
        let (q1, _) = wait_parked(&engine, id);
        answer_job(&engine, id, q1, Answer::KeepBoth { all: true });
        answer_errors_until_done(&engine, id, Some(q1));
        let r = engine.item_report(id).unwrap();
        assert_eq!(r.policy & policy::KEEP_BOTH_ALL, policy::KEEP_BOTH_ALL);
        let stuck = &r.descendants[0];
        assert_eq!(stuck.dst, Some(bp(&dst.join("dir (1)/stuck"))));

        *b.fail_remove.lock().unwrap() = None;
        let id2 = engine.submit_with(
            JobSpec::Move { sources: vec![faulty_source(&src.join("stuck"))], target_dir: loc(&dst) },
            JobOptions {
                policy: r.policy,
                targets: vec![Some(TargetOverride { path: stuck.dst.clone().unwrap(), replace: false })],
                prune: vec![faulty_source(&src)],
            },
        );
        assert_eq!(wait_finished(&engine, id2), STATE_DONE, "{:?}", engine.job_error(id2));
        assert!(!src.exists(), "emptied and pruned");
        assert_eq!(names(&dst), vec!["dir", "dir (1)"], "no dir (2)");
        assert_eq!(names(&dst.join("dir (1)")), vec!["ok", "stuck"]);
        assert_eq!(names(&dst.join("dir")), vec!["own"]);

        // The same retry as a whole folder (what the app no longer sends)
        // with the inherited Keep both all must not split it either: asked.
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("late"), b"l").unwrap();
        let id3 = engine.submit_with(
            JobSpec::Move { sources: vec![faulty_source(&src)], target_dir: loc(&dst) },
            JobOptions {
                policy: r.policy,
                targets: vec![Some(TargetOverride { path: bp(&dst.join("dir (1)")), replace: false })],
                ..Default::default()
            },
        );
        let (q, rec) = wait_parked(&engine, id3);
        assert_eq!(rec.kind, Q_CONFLICT);
        answer_job(&engine, id3, q, Answer::Cancel);
        assert_eq!(wait_finished(&engine, id3), STATE_CANCELLED);
        assert_eq!(names(&dst), vec!["dir", "dir (1)"]);
        assert_eq!(read(src.join("late")), "l");
    }
}

// ---------------------------------------------------------------------------
// Review item 6: a copy into its own folder on a backend without file keys

mod keyless_duplicate {
    use super::*;

    #[test]
    fn duplicate_into_its_own_folder_without_keys_is_named_and_never_replaces_the_source() {
        let dir = tmp();
        let backend = Arc::new(TestBackend::new(None, None));
        backend.no_keys.store(true, std::sync::atomic::Ordering::SeqCst);
        let registry = Arc::new(Registry::new());
        registry.register(RootSpec::Host { tree: 1 }, Arc::clone(&backend) as Arc<dyn Backend>);
        let engine = JobEngine::new(registry, 1);
        let d = dir.path().join("d");
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("x.txt"), b"ORIGINAL").unwrap();
        std::fs::write(d.join("sub/y"), b"Y").unwrap();

        let id = engine.submit(JobSpec::Copy {
            sources: vec![faulty_source(&d.join("x.txt")), faulty_source(&d.join("sub"))],
            target_dir: faulty_source(&d),
            preserve: fs_backend::Preserve::Basic,
        });
        // No question at all: a key-less stat of the same path is the same item.
        assert!(wait_until(
            || engine.question(id).is_some() || matches!(engine.state(id), Some(STATE_DONE | STATE_FAILED | STATE_CANCELLED)),
            Duration::from_secs(20)
        ));
        assert!(engine.question(id).is_none(), "asked a conflict for a copy onto itself");
        assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
        assert_eq!(std::fs::read(d.join("x.txt")).unwrap(), b"ORIGINAL");
        assert_eq!(std::fs::read(d.join("x (1).txt")).unwrap(), b"ORIGINAL");
        assert_eq!(std::fs::read(d.join("sub/y")).unwrap(), b"Y");
        assert_eq!(std::fs::read(d.join("sub (1)/y")).unwrap(), b"Y");

        // A Replace-all policy can never turn it into a replace of itself.
        let id2 = engine.submit_with(
            JobSpec::Copy {
                sources: vec![faulty_source(&d.join("x.txt"))],
                target_dir: faulty_source(&d),
                preserve: fs_backend::Preserve::Basic,
            },
            crate::spec::JobOptions { policy: crate::spec::policy::REPLACE_ALL, ..Default::default() },
        );
        assert_eq!(wait_finished(&engine, id2), STATE_DONE, "{:?}", engine.job_error(id2));
        assert_eq!(std::fs::read(d.join("x.txt")).unwrap(), b"ORIGINAL");
        assert_eq!(std::fs::read(d.join("x (2).txt")).unwrap(), b"ORIGINAL");
    }
}

// ---------------------------------------------------------------------------
// Review item 3: presence stats never hold up a cancel, and are bounded

mod presence_bounds {
    use super::*;
    use crate::outcome::{ItemOutcome, Presence};

    fn host_env(read_delay: Option<Duration>, fail_after: Option<usize>) -> (tempfile::TempDir, Arc<TestBackend>, JobEngine) {
        let dir = tmp();
        let backend = Arc::new(TestBackend::new(read_delay, fail_after));
        let registry = Arc::new(Registry::new());
        registry.register(RootSpec::Local, Arc::new(LocalBackend::new()));
        registry.register(RootSpec::Host { tree: 1 }, Arc::clone(&backend) as Arc<dyn Backend>);
        (dir, backend, JobEngine::new(registry, 1))
    }

    #[test]
    fn a_cancel_is_not_held_up_by_a_stuck_backend() {
        let (t, b, engine) = host_env(Some(Duration::from_millis(2)), None);
        let src = t.path().join("dir");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("big.bin"), vec![3u8; 4 * 1024 * 1024]).unwrap();
        std::fs::write(src.join("later"), b"l").unwrap();
        let dst = t.path().join("d");
        std::fs::create_dir(&dst).unwrap();
        let id = engine.submit(JobSpec::Copy {
            sources: vec![faulty_source(&src)],
            target_dir: loc(&dst),
            preserve: fs_backend::Preserve::Basic,
        });
        assert!(wait_until(
            || engine.snapshot(id).map(|s| s.bytes_done > 0).unwrap_or(false),
            Duration::from_secs(10)
        ));
        // The backend hangs now (and ignores the token), as a dead network /
        // root backend does.
        for p in [src.clone(), src.join("big.bin"), src.join("later")] {
            b.slow_stat.lock().unwrap().push((bp(&p), Duration::from_millis(1500), false));
        }
        let start = Instant::now();
        engine.cancel(id);
        assert_eq!(wait_finished(&engine, id), STATE_CANCELLED);
        assert!(start.elapsed() < Duration::from_millis(1000), "cancel took {:?}", start.elapsed());
        let r = engine.item_report(id).unwrap();
        assert_eq!(r.items[0].outcome, ItemOutcome::Cancelled);
        assert_eq!(r.items[0].src_state, Presence::Unknown);
    }

    #[test]
    fn a_slow_presence_stat_is_cut_short_and_recorded_unknown() {
        // Reads fail after 2 bytes: the item fails, then its presence is looked at.
        let (t, b, engine) = host_env(None, Some(2));
        let f = t.path().join("f.bin");
        std::fs::write(&f, b"0123456789").unwrap();
        let dst = t.path().join("d");
        std::fs::create_dir(&dst).unwrap();
        let id = engine.submit(JobSpec::Copy {
            sources: vec![faulty_source(&f)],
            target_dir: loc(&dst),
            preserve: fs_backend::Preserve::Basic,
        });
        let (q, rec) = wait_parked(&engine, id);
        assert_eq!(rec.kind, Q_ERROR);
        b.slow_stat.lock().unwrap().push((bp(&f), Duration::from_secs(10), true));
        let start = Instant::now();
        answer_job(&engine, id, q, Answer::Skip { all: false });
        assert_eq!(wait_finished(&engine, id), STATE_DONE);
        assert!(start.elapsed() < Duration::from_secs(3), "presence took {:?}", start.elapsed());
        let r = engine.item_report(id).unwrap();
        assert!(matches!(r.items[0].outcome, ItemOutcome::Failed { .. }));
        assert_eq!(r.items[0].src_state, Presence::Unknown);
        assert_eq!(r.items[0].dst_state, Presence::Absent, "the fast side is still looked at");
        assert!(f.exists());
    }
}

// ---------------------------------------------------------------------------
// Review nit 5a: a subfolder cancelled during its post-order source delete

mod post_order_cancel {
    use super::*;
    use crate::outcome::ItemOutcome;

    #[test]
    fn a_subfolder_cancelled_while_its_emptied_source_is_removed_is_recorded() {
        let dir = tmp();
        let backend = Arc::new(TestBackend::new(None, None));
        let registry = Arc::new(Registry::new());
        registry.register(RootSpec::Local, Arc::new(LocalBackend::new()));
        registry.register(RootSpec::Host { tree: 1 }, Arc::clone(&backend) as Arc<dyn Backend>);
        let engine = JobEngine::new(registry, 1);
        let src = dir.path().join("dir");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("a"), b"a").unwrap();
        std::fs::write(src.join("sub/f"), b"f").unwrap();
        std::fs::write(src.join("z"), b"z").unwrap();
        let dst = dir.path().join("d");
        std::fs::create_dir(&dst).unwrap();
        *backend.fail_remove.lock().unwrap() = Some(bp(&src.join("sub")));

        let id = engine.submit(JobSpec::Move { sources: vec![faulty_source(&src)], target_dir: loc(&dst) });
        let (q, rec) = wait_parked(&engine, id);
        assert_eq!(rec.kind, Q_ERROR, "removing the emptied sub/ failed");
        answer_job(&engine, id, q, Answer::Cancel);
        assert_eq!(wait_finished(&engine, id), STATE_CANCELLED);

        // On disk: sub/f moved, the emptied source sub/ still there, z not moved.
        assert_eq!(std::fs::read(dst.join("dir/sub/f")).unwrap(), b"f");
        assert!(src.join("sub").is_dir());
        assert!(!src.join("sub/f").exists());
        assert!(src.join("z").exists());
        let r = engine.item_report(id).unwrap();
        let sub = r.descendants.iter().find(|d| d.src == bp(&src.join("sub"))).expect("sub/ is recorded");
        assert_eq!(sub.outcome, ItemOutcome::Cancelled);
        assert_eq!(sub.is_dir, Some(true));
        assert!(sub.children_walked, "its children are all accounted for");
        assert_eq!(sub.dst, Some(bp(&dst.join("dir/sub"))));
        let z = r.descendants.iter().find(|d| d.src == bp(&src.join("z"))).expect("z is recorded");
        assert_eq!(z.outcome, ItemOutcome::NotStarted);
        assert_eq!(r.items[0].outcome, ItemOutcome::Cancelled);
        assert_eq!(r.items[0].unfinished_descendants as usize, r.descendants.len());
    }
}

// ---------------------------------------------------------------------------
// Review item 7: a real folder loop is still caught after 7d2c1ac

mod folder_loop {
    use super::*;
    use crate::outcome::ItemOutcome;

    #[test]
    fn a_child_that_is_its_own_ancestor_is_a_loop_and_the_rest_is_copied() {
        let dir = tmp();
        let backend = Arc::new(TestBackend::new(None, None));
        let registry = Arc::new(Registry::new());
        registry.register(RootSpec::Local, Arc::new(LocalBackend::new()));
        registry.register(RootSpec::Host { tree: 1 }, Arc::clone(&backend) as Arc<dyn Backend>);
        let engine = JobEngine::new(registry, 1);
        let top = dir.path().join("top");
        std::fs::create_dir_all(top.join("mid/again")).unwrap();
        std::fs::write(top.join("mid/again/inner"), b"i").unwrap();
        std::fs::write(top.join("ok"), b"ok").unwrap();
        // top/mid/again "is" top (the same directory key): a loop.
        *backend.key_alias.lock().unwrap() = Some((bp(&top.join("mid/again")), bp(&top)));
        let dst = dir.path().join("d");
        std::fs::create_dir(&dst).unwrap();

        let id = engine.submit(JobSpec::Copy {
            sources: vec![faulty_source(&top)],
            target_dir: loc(&dst),
            preserve: fs_backend::Preserve::Basic,
        });
        assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
        assert!(engine.question(id).is_none());
        assert_eq!(std::fs::read(dst.join("top/ok")).unwrap(), b"ok");
        assert!(dst.join("top/mid").is_dir());
        assert!(!dst.join("top/mid/again").exists(), "the loop is not entered");
        let r = engine.item_report(id).unwrap();
        assert!(!r.items[0].complete);
        assert_eq!(r.descendants.len(), 1);
        let l = &r.descendants[0];
        assert_eq!(l.src, bp(&top.join("mid/again")));
        assert!(
            matches!(l.outcome, ItemOutcome::Failed { code, .. } if code == fs_types::FsErrorKind::Loop.code()),
            "{:?}",
            l.outcome
        );
    }
}

mod engine_r4;
