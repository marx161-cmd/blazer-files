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
use fs_types::{BPath, Caps, FsError, FsInfo, Location, QuestionRecord, RootSpec, Stat};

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
    log: Arc<std::sync::Mutex<Vec<String>>>,
}

impl TestBackend {
    fn new(read_delay: Option<Duration>, fail_after: Option<usize>) -> Self {
        TestBackend {
            inner: LocalBackend::new(),
            read_delay,
            fail_after,
            panic_on: std::sync::Mutex::new(None),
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
        self.inner.stat(p, follow, cx)
    }
    fn list(
        &self,
        dir: &BPath,
        cx: &OpCtx<'_>,
        sink: &mut dyn FnMut(DirEntry) -> ControlFlow<()>,
    ) -> Result<(), FsError> {
        self.inner.list(dir, cx, sink)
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
        self.inner.rename(from, to, f, cx)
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
