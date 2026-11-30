//! Review proofs for fs-core step 1.  Each test asserts the BUGGY behaviour, so
//! a passing test == finding reproduced.

use std::ops::ControlFlow;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fs_backend::*;
use fs_jobs::{Answer, JobEngine, JobSpec};
use fs_local::LocalBackend;
use fs_types::wire::*;
use fs_types::*;

fn bp(p: &std::path::Path) -> BPath {
    use std::os::unix::ffi::OsStrExt;
    BPath::parse(p.as_os_str().as_bytes()).unwrap()
}

fn tmp() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("rv-").tempdir_in("/tmp/claude-1000/-home-comrade-homelab/44e67710-1d5a-4a55-97c6-d94844263b48/scratchpad/review-fscore/data").unwrap()
}

// ---------------------------------------------------------------------------
// Hook backend: LocalBackend + injectable behaviour.

type Hook = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct HookBackend {
    inner: LocalBackend,
    /// stat() of this path returns NotFound once (models the stat->open race).
    lie_once: Mutex<Option<BPath>>,
    /// Run a closure right before the first list() of this path.
    before_list: Mutex<Option<(BPath, Hook)>>,
    /// stat() of this path panics.
    panic_on: Mutex<Option<BPath>>,
}

impl Backend for HookBackend {
    fn caps(&self, at: &BPath) -> Caps {
        self.inner.caps(at)
    }
    fn stat(&self, p: &BPath, follow: bool, cx: &OpCtx<'_>) -> Result<Stat, FsError> {
        if self.panic_on.lock().unwrap().as_ref() == Some(p) {
            panic!("injected panic in backend stat");
        }
        {
            let mut l = self.lie_once.lock().unwrap();
            if l.as_ref() == Some(p) {
                *l = None;
                return Err(FsError::not_found(p.clone()));
            }
        }
        self.inner.stat(p, follow, cx)
    }
    fn list(
        &self,
        dir: &BPath,
        cx: &OpCtx<'_>,
        sink: &mut dyn FnMut(DirEntry) -> ControlFlow<()>,
    ) -> Result<(), FsError> {
        let hook = {
            let mut h = self.before_list.lock().unwrap();
            if h.as_ref().map(|(p, _)| p == dir).unwrap_or(false) {
                h.take().map(|(_, f)| f)
            } else {
                None
            }
        };
        if let Some(f) = hook {
            f();
        }
        self.inner.list(dir, cx, sink)
    }
    fn read_link(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Vec<u8>, FsError> {
        self.inner.read_link(p, cx)
    }
    fn open_read(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Box<dyn ReadHandle>, FsError> {
        self.inner.open_read(p, cx)
    }
    fn open_write(&self, p: &BPath, o: WriteOpts, cx: &OpCtx<'_>) -> Result<Box<dyn WriteHandle>, FsError> {
        self.inner.open_write(p, o, cx)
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
    fn copy_native(&self, a: &BPath, b: &BPath, o: &CopyOpts, cx: &OpCtx<'_>, prog: &mut dyn FnMut(u64)) -> Result<NativeCopy, FsError> {
        self.inner.copy_native(a, b, o, cx, prog)
    }
    fn set_attrs(&self, p: &BPath, a: &SetAttrs, follow: bool, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.set_attrs(p, a, follow, cx)
    }
    fn symlink(&self, t: &[u8], l: &BPath, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.symlink(t, l, cx)
    }
    fn list_xattrs(&self, p: &BPath, f: bool, cx: &OpCtx<'_>) -> Result<Vec<Vec<u8>>, FsError> {
        self.inner.list_xattrs(p, f, cx)
    }
    fn get_xattr(&self, p: &BPath, n: &[u8], f: bool, cx: &OpCtx<'_>) -> Result<Vec<u8>, FsError> {
        self.inner.get_xattr(p, n, f, cx)
    }
    fn sync_dir(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.sync_dir(p, cx)
    }
}

fn engine_with(hook: Arc<HookBackend>, workers: usize) -> JobEngine {
    let reg = Arc::new(Registry::new());
    reg.register(RootSpec::Local, hook);
    // A second, distinct LocalBackend instance: "another backend" for the engine.
    reg.register(RootSpec::Host { tree: 7 }, Arc::new(LocalBackend::new()));
    JobEngine::new(reg, workers)
}

fn loc(p: &std::path::Path) -> Location {
    Location::local(bp(p))
}
fn host(p: &std::path::Path) -> Location {
    Location::new(RootSpec::Host { tree: 7 }, bp(p))
}

fn wait_q(e: &JobEngine, id: u64, timeout: Duration) -> Option<QuestionRecord> {
    let t = Instant::now();
    while t.elapsed() < timeout {
        if let Some(q) = e.question(id) {
            return QuestionRecord::decode(q.as_slice());
        }
        if matches!(e.state(id), Some(STATE_DONE | STATE_FAILED | STATE_CANCELLED)) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    None
}

fn wait_done(e: &JobEngine, id: u64, timeout: Duration) -> Option<u8> {
    let t = Instant::now();
    while t.elapsed() < timeout {
        let s = e.state(id)?;
        if matches!(s, STATE_DONE | STATE_FAILED | STATE_CANCELLED) {
            return Some(s);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    None
}

// ---------------------------------------------------------------------------
// P1: failed copy cleanup deletes a pre-existing target it did not create.

#[test]
fn p1_cleanup_removes_preexisting_target_after_exclusive_create_fails() {
    let t = tmp();
    std::fs::write(t.path().join("src"), b"NEW").unwrap();
    std::fs::write(t.path().join("dst"), b"SOMEONE ELSE'S FILE").unwrap();
    let hb = HookBackend::default();
    let dp = bp(&t.path().join("dst"));
    // Model the race: between the existence check and the O_EXCL open,
    // another job / app created `dst`.
    *hb.lie_once.lock().unwrap() = Some(dp.clone());
    let tok = CancelToken::new();
    let cx = OpCtx::new(&tok);
    let r = copy_node(&hb, &bp(&t.path().join("src")), &hb, &dp, &CopyOpts::default(), &cx, &mut |_| {});
    let e = r.unwrap_err();
    assert!(e.is_exists(), "open(O_EXCL) failed with EEXIST: {e}");
    // BUG: the generic cleanup unlinked the other party's file.
    assert!(!t.path().join("dst").exists(), "pre-existing file was deleted by cleanup");
}

// ---------------------------------------------------------------------------
// P2: copying a read-only directory fails for every child.

#[test]
fn p2_copy_of_readonly_directory_cannot_create_children() {
    let t = tmp();
    let src = t.path().join("ro");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(src.join("f"), b"x").unwrap();
    std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o555)).unwrap();
    let dst = t.path().join("out");
    std::fs::create_dir(&dst).unwrap();
    let e = engine_with(Arc::new(HookBackend::default()), 1);
    let id = e.submit(JobSpec::Copy { sources: vec![loc(&src)], target_dir: loc(&dst), preserve: Preserve::Basic });
    let q = wait_q(&e, id, Duration::from_secs(5));
    let msg = q.as_ref().map(|q| String::from_utf8_lossy(&q.error_message).into_owned());
    eprintln!("question: {:?}", msg);
    assert!(q.is_some() && q.as_ref().unwrap().kind == Q_ERROR, "expected an error question for the child");
    e.cancel(id);
    wait_done(&e, id, Duration::from_secs(5));
    assert!(!dst.join("ro/f").exists());
    std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _ = std::fs::set_permissions(dst.join("ro"), std::fs::Permissions::from_mode(0o755));
}

// ---------------------------------------------------------------------------
// P3: "into itself" through a symlink that points INTO the source is missed.

#[test]
fn p3_into_itself_via_symlink_into_source_is_not_detected() {
    let t = tmp();
    let src = t.path().join("a/src");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::create_dir_all(t.path().join("b")).unwrap();
    let link = t.path().join("b/link");
    std::os::unix::fs::symlink(src.join("sub"), &link).unwrap();
    let e = engine_with(Arc::new(HookBackend::default()), 1);
    let id = e.submit(JobSpec::Copy { sources: vec![loc(&src)], target_dir: loc(&link), preserve: Preserve::Basic });
    let first_q = wait_q(&e, id, Duration::from_secs(3));
    // Let it run a bit, then measure how deep the self-feeding copy got.
    std::thread::sleep(Duration::from_millis(1500));
    e.cancel(id);
    wait_done(&e, id, Duration::from_secs(20));
    let mut depth = 0;
    let mut p = src.clone();
    loop {
        let n = p.join("sub/src");
        if n.exists() { depth += 1; p = n; } else { break; }
    }
    eprintln!("first question kind = {:?}; nested src/sub/src depth = {depth}", first_q.map(|q| q.kind));
    assert!(depth >= 5, "copy recursed into its own output");
}

// ---------------------------------------------------------------------------
// P5: recursive delete follows a directory that was swapped for a symlink.

#[test]
fn p5_delete_crosses_into_outside_dir_through_swapped_symlink() {
    let t = tmp();
    let tree = t.path().join("tree");
    std::fs::create_dir_all(tree.join("sub")).unwrap();
    std::fs::write(tree.join("sub/junk"), b"x").unwrap();
    let outside = t.path().join("precious");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("photo.jpg"), b"KEEP").unwrap();

    let hb = Arc::new(HookBackend::default());
    let sub = tree.join("sub");
    let outside2 = outside.clone();
    let sub2 = sub.clone();
    // The race window: after delete_node stat()ed `sub` as a directory and
    // before it lists it, another process replaces `sub` with a symlink.
    // (Only arm it for the delete phase: the scan lists `sub` first.)
    let e = engine_with(Arc::clone(&hb), 1);
    let arm = Arc::clone(&hb);
    let sub_bp = bp(&sub);
    *hb.before_list.lock().unwrap() = Some((
        sub_bp.clone(),
        Box::new(move || {
            // first list() is the scan: re-arm for the second (the delete).
            *arm.before_list.lock().unwrap() = Some((
                sub_bp,
                Box::new(move || {
                    std::fs::rename(&sub2, sub2.with_file_name("sub.old")).unwrap();
                    std::os::unix::fs::symlink(&outside2, &sub2).unwrap();
                }),
            ));
        }),
    ));
    let id = e.submit(JobSpec::Delete { paths: vec![loc(&tree)] });
    // Answer any error question with Skip.
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(5) {
        if let Some(q) = e.question(id) {
            let q = QuestionRecord::decode(q.as_slice()).unwrap();
            let _ = e.answer(id, q.question_id, Answer::Skip { all: true });
        }
        if matches!(e.state(id), Some(STATE_DONE | STATE_FAILED | STATE_CANCELLED)) { break; }
        std::thread::sleep(Duration::from_millis(5));
    }
    eprintln!("state {:?}", e.state(id));
    assert!(!outside.join("photo.jpg").exists(), "file OUTSIDE the deleted tree was removed");
}

// ---------------------------------------------------------------------------
// P6: intermediate directories need READ permission (O_RDONLY walk), not
// just search permission.

#[test]
fn p6_search_only_parent_breaks_every_operation() {
    let t = tmp();
    let a = t.path().join("xonly");
    std::fs::create_dir_all(a.join("inner")).unwrap();
    std::fs::write(a.join("inner/f"), b"x").unwrap();
    std::fs::set_permissions(&a, std::fs::Permissions::from_mode(0o111)).unwrap();
    let std_ok = std::fs::metadata(a.join("inner/f")).is_ok();
    let std_list = std::fs::read_dir(a.join("inner")).is_ok();
    let b = LocalBackend::new();
    let tok = CancelToken::new();
    let cx = OpCtx::new(&tok);
    let r = b.stat(&bp(&a.join("inner/f")), false, &cx);
    let mut n = 0;
    let l = b.list(&bp(&a.join("inner")), &cx, &mut |_| { n += 1; ControlFlow::Continue(()) });
    std::fs::set_permissions(&a, std::fs::Permissions::from_mode(0o755)).unwrap();
    eprintln!("std stat ok={std_ok} std read_dir ok={std_list}; backend stat={:?} list={:?}", r.as_ref().err().map(|e| e.to_string()), l.as_ref().err().map(|e| e.to_string()));
    assert!(std_ok && std_list);
    assert!(r.is_err() && l.is_err(), "backend fails where the kernel path walk succeeds");
}

// ---------------------------------------------------------------------------
// P7: a panic inside a worker leaves the job non-terminal forever.

#[test]
fn p7_worker_panic_leaves_job_stuck() {
    let t = tmp();
    let src = t.path().join("s");
    std::fs::write(&src, b"x").unwrap();
    let dst = t.path().join("d");
    std::fs::create_dir(&dst).unwrap();
    let hb = Arc::new(HookBackend::default());
    *hb.panic_on.lock().unwrap() = Some(bp(&src));
    let e = engine_with(Arc::clone(&hb), 2);
    let id = e.submit(JobSpec::Copy { sources: vec![loc(&src)], target_dir: loc(&dst), preserve: Preserve::Basic });
    let s = wait_done(&e, id, Duration::from_secs(2));
    eprintln!("after 2 s: terminal={:?} state={:?}", s, e.state(id));
    assert!(s.is_none(), "job never reaches a terminal state");
    assert!(!e.forget(id), "and can never be forgotten");
}

// ---------------------------------------------------------------------------
// P8: submit() blocks the caller when the 64-slot queue is full.

#[test]
fn p8_submit_blocks_caller_when_queue_full() {
    let t = tmp();
    let src = t.path().join("s");
    std::fs::write(&src, b"x").unwrap();
    let dst = t.path().join("d");
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(dst.join("s"), b"old").unwrap(); // conflict -> parks
    let e = Arc::new(engine_with(Arc::new(HookBackend::default()), 1));
    let first = e.submit(JobSpec::Copy { sources: vec![loc(&src)], target_dir: loc(&dst), preserve: Preserve::Basic });
    assert!(wait_q(&e, first, Duration::from_secs(3)).is_some());
    let (tx, rx) = std::sync::mpsc::channel();
    let e2 = Arc::clone(&e);
    let (s2, d2) = (src.clone(), dst.clone());
    std::thread::spawn(move || {
        for i in 0..70 {
            e2.submit(JobSpec::Copy { sources: vec![loc(&s2)], target_dir: loc(&d2), preserve: Preserve::Basic });
            let _ = tx.send(i);
        }
    });
    let mut last = None;
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(2) {
        if let Ok(i) = rx.recv_timeout(Duration::from_millis(50)) { last = Some(i); }
    }
    eprintln!("submits that returned within 2 s: {:?}", last.map(|i| i + 1));
    assert!(last.unwrap_or(0) < 69, "submit() blocked the calling thread");
    for id in e.job_ids() { e.cancel(id); }
}

// ---------------------------------------------------------------------------
// P9: cross-backend move with Replace, source unlink fails -> old target gone,
// new copy removed, source kept.  The operation "failed" but destroyed data.

#[test]
fn p9_failed_move_with_replace_destroys_old_target() {
    let t = tmp();
    let sdir = t.path().join("sdir");
    std::fs::create_dir(&sdir).unwrap();
    std::fs::write(sdir.join("x"), b"NEW").unwrap();
    std::fs::set_permissions(&sdir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let dst = t.path().join("d");
    std::fs::create_dir(&dst).unwrap();
    std::fs::write(dst.join("x"), b"OLD VERSION").unwrap();
    let e = engine_with(Arc::new(HookBackend::default()), 1);
    // Source through the second backend instance -> copy + unlink path.
    let id = e.submit(JobSpec::Move { sources: vec![host(&sdir.join("x"))], target_dir: loc(&dst) });
    let mut answered = vec![];
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(5) {
        if let Some(q) = e.question(id) {
            let q = QuestionRecord::decode(q.as_slice()).unwrap();
            let a = if q.kind == Q_CONFLICT { Answer::Replace { all: false } } else { Answer::Skip { all: false } };
            answered.push((q.kind, String::from_utf8_lossy(&q.error_message).into_owned()));
            let _ = e.answer(id, q.question_id, a);
        }
        if matches!(e.state(id), Some(STATE_DONE | STATE_FAILED | STATE_CANCELLED)) { break; }
        std::thread::sleep(Duration::from_millis(5));
    }
    std::fs::set_permissions(&sdir, std::fs::Permissions::from_mode(0o755)).unwrap();
    eprintln!("questions: {answered:?}");
    assert!(sdir.join("x").exists(), "source kept");
    assert!(!dst.join("x").exists(), "old target AND new copy both gone");
}

// ---------------------------------------------------------------------------
// P10: copy_file_range on a non-reflink filesystem densifies sparse files.

#[test]
fn p10_sparse_file_is_densified_on_tmpfs() {
    use std::os::unix::fs::{FileExt, MetadataExt};
    let t = tempfile::Builder::new().prefix("rv-").tempdir_in("/tmp/claude-1000/-home-comrade-homelab/44e67710-1d5a-4a55-97c6-d94844263b48/scratchpad/review-fscore/data").unwrap();
    let s = t.path().join("sparse");
    let f = std::fs::File::create(&s).unwrap();
    f.write_at(b"x", 64 * 1024 * 1024).unwrap();
    drop(f);
    let b = LocalBackend::new();
    let tok = CancelToken::new();
    let cx = OpCtx::new(&tok);
    copy_node(&b, &bp(&s), &b, &bp(&t.path().join("copy")), &CopyOpts::default(), &cx, &mut |_| {}).unwrap();
    let a = std::fs::metadata(&s).unwrap().blocks();
    let c = std::fs::metadata(t.path().join("copy")).unwrap().blocks();
    eprintln!("blocks: source {a}, copy {c}");
    assert!(c > a * 100, "holes were filled");
}

// ---------------------------------------------------------------------------
// P11: deep tree -> recursion depth (stack) before MAX_DEPTH.

#[test]
#[ignore]
fn p11_deep_tree_copy_stack() {
    let t = tmp();
    let root = t.path().join("deep");
    std::fs::create_dir(&root).unwrap();
    // Build depth N with relative mkdir via a chdir-free openat chain.
    let n: usize = std::env::var("RV_DEPTH").ok().and_then(|s| s.parse().ok()).unwrap_or(2000);
    let b = LocalBackend::new();
    let tok = CancelToken::new();
    let cx = OpCtx::new(&tok);
    let mut p = bp(&root);
    for _ in 0..n {
        p = p.join(b"d").unwrap();
        b.mkdir(&p, None, &cx).unwrap();
    }
    let dst = t.path().join("out");
    std::fs::create_dir(&dst).unwrap();
    let e = engine_with(Arc::new(HookBackend::default()), 1);
    let id = e.submit(JobSpec::Copy { sources: vec![loc(&root)], target_dir: loc(&dst), preserve: Preserve::Basic });
    let s = wait_done(&e, id, Duration::from_secs(600));
    eprintln!("depth {n}: state {:?} err {:?}", s, e.job_error(id));
}

// P12: read-only lookup is lexical: /sdcard (a symlink) resolves to the "/"
// mount, which is read-only on Android.
#[test]
fn p12_sdcard_symlink_path_reported_read_only() {
    let mi = "\
1 0 253:0 / / ro,relatime shared:1 - ext4 /dev/root ro,seclabel\n\
40 1 0:30 / /storage/emulated rw,nosuid,nodev,noexec,noatime shared:30 - fuse /dev/fuse rw,user_id=0,group_id=0\n";
    let t = fs_local::MountTable::from_mountinfo(mi);
    let sd = BPath::parse(b"/sdcard/Download/a.jpg").unwrap();
    let real = BPath::parse(b"/storage/emulated/0/Download/a.jpg").unwrap();
    assert!(!t.is_read_only(&real));
    assert!(t.is_read_only(&sd), "same file, reported read-only via the /sdcard alias");
}

// P13: one failed re-list ends the watcher thread for good while the guard
// is still alive; later changes are never reported.
#[test]
fn p13_watcher_dies_silently_after_one_relist_error() {
    let t = tmp();
    let d = t.path().join("w");
    std::fs::create_dir(&d).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let b = LocalBackend::new();
    let _guard = b.watch(&bp(&d), Box::new(move |diff| { let _ = tx.send(diff); })).unwrap();
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o000)).unwrap(); // ATTRIB on the dir
    let first = rx.recv_timeout(Duration::from_secs(3));
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    std::fs::write(d.join("new.txt"), b"x").unwrap();
    let second = rx.recv_timeout(Duration::from_secs(3));
    eprintln!("first: overflow={:?}; second: {:?}", first.as_ref().map(|d| d.overflow), second.as_ref().map(|d| d.added.len()));
    assert!(first.map(|d| d.overflow).unwrap_or(false));
    assert!(second.is_err(), "create after recovery was never reported");
}
