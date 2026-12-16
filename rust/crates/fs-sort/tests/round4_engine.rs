//! Round-4 engine pass (2026-12-16), sorter side: M2 (a file arriving at a
//! replaced name after the keep-aside is never replaced) and G1 (unattended
//! runs replace again, through the no-replace publish).  Every test checks
//! the FILES ON DISK and the journal.

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use fs_backend::{
    Backend, CancelToken, CopyOpts, DirEntry, NativeCopy, OpCtx, ReadHandle, Registry, RenameFlags, SetAttrs,
    TreeErrorAction, WriteHandle, WriteOpts,
};
use fs_jobs::JobEngine;
use fs_local::LocalBackend;
use fs_sort::*;
use fs_types::wire::{STATE_CANCELLED, STATE_DONE, STATE_FAILED};
use fs_types::{BPath, Caps, FileKey, FsError, FsInfo, RootSpec, Stat};

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// The local backend, plus: right before a rename whose target is `.0`,
/// write `.1` there (a file arriving between the keep-aside and the publish:
/// the camera, a download, another rule).  Fires once.
#[derive(Default)]
struct Arrival {
    inner: LocalBackend,
    at: Mutex<Option<(PathBuf, Vec<u8>)>>,
}

impl Backend for Arrival {
    fn caps(&self, at: &BPath) -> Caps {
        self.inner.caps(at)
    }
    fn stat(&self, p: &BPath, follow: bool, cx: &OpCtx<'_>) -> Result<Stat, FsError> {
        self.inner.stat(p, follow, cx)
    }
    fn list(&self, dir: &BPath, cx: &OpCtx<'_>, sink: &mut dyn FnMut(DirEntry) -> ControlFlow<()>) -> Result<(), FsError> {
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
    fn rename(&self, from: &BPath, to: &BPath, f: RenameFlags, cx: &OpCtx<'_>) -> Result<(), FsError> {
        let mut at = self.at.lock().unwrap();
        if at.as_ref().is_some_and(|(p, _)| s(p) == to.display_lossy()) {
            let (p, bytes) = at.take().unwrap();
            std::fs::write(p, bytes).unwrap();
        }
        drop(at);
        self.inner.rename(from, to, f, cx)
    }
    fn copy_native(&self, from: &BPath, to: &BPath, o: &CopyOpts, cx: &OpCtx<'_>, prog: &mut dyn FnMut(u64)) -> Result<NativeCopy, FsError> {
        self.inner.copy_native(from, to, o, cx, prog)
    }
    fn set_attrs(&self, p: &BPath, a: &SetAttrs, follow: bool, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.set_attrs(p, a, follow, cx)
    }
    fn statfs(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<FsInfo, FsError> {
        self.inner.statfs(p, cx)
    }
    fn list_xattrs(&self, p: &BPath, follow: bool, cx: &OpCtx<'_>) -> Result<Vec<Vec<u8>>, FsError> {
        self.inner.list_xattrs(p, follow, cx)
    }
    fn get_xattr(&self, p: &BPath, name: &[u8], follow: bool, cx: &OpCtx<'_>) -> Result<Vec<u8>, FsError> {
        self.inner.get_xattr(p, name, follow, cx)
    }
    fn sync_dir(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.sync_dir(p, cx)
    }
    fn remove_dir_checked(&self, p: &BPath, expected: Option<FileKey>, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.remove_dir_checked(p, expected, cx)
    }
    fn remove_tree(
        &self,
        p: &BPath,
        cx: &OpCtx<'_>,
        on_error: &mut dyn FnMut(&BPath, &FsError) -> TreeErrorAction,
        on_removed: &mut dyn FnMut(&BPath),
    ) -> Result<(), FsError> {
        self.inner.remove_tree(p, cx, on_error, on_removed)
    }
}

fn engine_with(b: Arc<Arrival>) -> JobEngine {
    let reg = Registry::new();
    reg.register(RootSpec::Local, b as Arc<dyn Backend>);
    JobEngine::new(Arc::new(reg), 1)
}

fn wait(engine: &JobEngine, id: u64) -> u8 {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(60) {
        if let Some(st @ (STATE_DONE | STATE_FAILED | STATE_CANCELLED)) = engine.state(id) {
            return st;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("job {id} did not finish");
}

fn rule(id: u64, src: &str, dest: &str, copy: bool) -> SortRule {
    let d = DestSpec { root: dest.into(), template: String::new(), mirror_source_subdirs: false };
    SortRule {
        id,
        name: format!("rule {id}"),
        enabled: true,
        sources: vec![SourceSpec { path: src.into(), recursive: false, max_depth: 32 }],
        action: if copy { Action::Copy { dest: d } } else { Action::Move { dest: d } },
        matcher: Matcher::default(),
        conflict: ConflictPolicy::Overwrite,
        triggers: Triggers::default(),
        schema_version: 1,
    }
}

fn preview(r: &SortRule) -> Plan {
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let now = SystemTime::now() + Duration::from_secs(1);
    let listing = list_rule_files(&backend, r, now, &OpCtx::new(&token)).unwrap();
    plan(r, &listing, &DiskDestView, now).unwrap()
}

fn lines(j: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(j).unwrap().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

fn tagged(j: &Path, tag: &str) -> Vec<serde_json::Value> {
    lines(j).into_iter().filter_map(|v| v.get(tag).cloned()).collect()
}

struct Fx {
    _t: tempfile::TempDir,
    src: PathBuf,
    dest: PathBuf,
    keep: PathBuf,
    journal: PathBuf,
}

fn fx() -> Fx {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("in");
    let dest = t.path().join("out");
    let keep = t.path().join("vol").join(TRASH_DIR);
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    let journal = t.path().join("j.jsonl");
    Fx { src, dest, keep, journal, _t: t }
}

/// M2, manual run (the path that existed before): Copy and Move with
/// Replace; a file arrives at `out/a.jpg` after the old one was kept aside
/// and before the new one is published.  The arrival must survive, the
/// item fails with the reason, the kept file stays in the trash (its name is
/// taken), and the source is untouched.
#[test]
fn m2_an_arrival_after_the_keep_aside_is_never_replaced() {
    for copy in [true, false] {
        let f = fx();
        std::fs::write(f.src.join("a.jpg"), b"new from the rule").unwrap();
        std::fs::write(f.dest.join("a.jpg"), b"old").unwrap();
        let r = rule(1, &s(&f.src), &s(&f.dest), copy);
        let p = preview(&r);
        assert!(matches!(p.items[0].conflict, ConflictOutcome::Overwrite(_)));
        let b = Arc::new(Arrival::default());
        *b.at.lock().unwrap() = Some((f.dest.join("a.jpg"), b"ARRIVED: camera".to_vec()));
        let e = engine_with(Arc::clone(&b));
        let id = execute_keep(&e, &r, &p, &f.journal, 31, Some(&f.keep)).unwrap();
        wait(&e, id);
        // wait for the run's put-back thread
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(std::fs::read(f.dest.join("a.jpg")).unwrap(), b"ARRIVED: camera", "copy={copy}: the arrival survives");
        assert_eq!(std::fs::read(f.keep.join("31").join("a.jpg")).unwrap(), b"old", "copy={copy}: the old file is kept");
        assert_eq!(std::fs::read(f.src.join("a.jpg")).unwrap(), b"new from the rule", "copy={copy}: source untouched");
        let names: Vec<String> = std::fs::read_dir(&f.dest).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["a.jpg".to_string()], "copy={copy}: no temp left");
        let done = tagged(&f.journal, "Done");
        assert_eq!(done.len(), 1, "{done:?}");
        assert_eq!(done[0]["outcome"], "failed");
        assert!(done[0]["error"].as_str().unwrap().contains(fs_jobs::NAME_TAKEN_AGAIN), "{done:?}");
        let kb = tagged(&f.journal, "KeptBack");
        assert_eq!(kb.len(), 1, "{kb:?}");
        assert_eq!(kb[0]["state"], KEPT_LEFT);
        let runs = journal_runs(&f.journal).unwrap();
        assert_eq!((runs[0].failed, runs[0].replaced, runs[0].kept_aside), (1, 0, 1), "{runs:?}");
    }
}
