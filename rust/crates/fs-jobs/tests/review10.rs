//! Review-10 regressions in fs-jobs: NEW-3 (a compare error is per-item) and
//! M2 rest (a tar entry that changed while packing is reported).

use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fs_archive::ArchiveFormat;
use fs_backend::{Backend, DirEntry, OpCtx, ReadHandle, RenameFlags, SetAttrs, WriteHandle, WriteOpts};
use fs_jobs::{JobEngine, JobSpec, RunItem, RunOp, SortConflict};
use fs_local::LocalBackend;
use fs_types::wire::*;
use fs_types::{BPath, Caps, FileKind, FsError, Location, RootSpec, Stat};

fn engine_with(reg: fs_backend::Registry) -> JobEngine {
    JobEngine::new(Arc::new(reg), 2)
}

fn engine() -> JobEngine {
    let reg = fs_backend::Registry::new();
    reg.register(RootSpec::Local, Arc::new(LocalBackend::new()));
    engine_with(reg)
}

fn loc(p: &Path) -> Location {
    Location::local_bytes(p.to_string_lossy().as_bytes()).unwrap()
}

fn wait(engine: &JobEngine, id: u64) -> u8 {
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

/// NEW-3: an unreadable destination during SkipIfIdentical is one failed item;
/// later items are still processed.
#[test]
fn unreadable_destination_is_a_per_item_failure() {
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("SKIPPED: root ignores the mode bits");
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("Download");
    let dest = t.path().join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("a.jpg"), b"same size AAAA").unwrap();
    std::fs::write(dest.join("a.jpg"), b"same size BBBB").unwrap();
    std::fs::set_permissions(dest.join("a.jpg"), std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::write(src.join("b.jpg"), b"no conflict").unwrap();
    std::fs::write(src.join("c.jpg"), b"no conflict").unwrap();

    let engine = engine();
    let items = ["a.jpg", "b.jpg", "c.jpg"]
        .iter()
        .map(|n| RunItem {
            src: loc(&src.join(n)),
            dst: loc(&dest.join(n)),
            op: RunOp::Move,
            expected: None,
            conflict: SortConflict::SkipIfIdentical,
        })
        .collect();
    let id = engine.submit(JobSpec::RunPlan { items, sink: None });
    let st = wait(&engine, id);
    std::fs::set_permissions(dest.join("a.jpg"), std::fs::Permissions::from_mode(0o644)).unwrap();
    eprintln!(
        "state {st}; src = {:?}; dest = {:?}",
        std::fs::read_dir(&src).unwrap().map(|e| e.unwrap().file_name()).collect::<Vec<_>>(),
        std::fs::read_dir(&dest).unwrap().map(|e| e.unwrap().file_name()).collect::<Vec<_>>()
    );
    assert_ne!(st, STATE_FAILED, "the whole run failed instead of one item");
    assert!(src.join("a.jpg").exists(), "the unreadable item was moved");
    assert!(dest.join("b.jpg").exists() && dest.join("c.jpg").exists(), "later items were dropped");
    assert!(!src.join("b.jpg").exists() && !src.join("c.jpg").exists());
}

// ---------------------------------------------------------------------------
// M2 rest: a backend whose stat reports 1000 bytes less than the file, so the
// tar entry is cut to the declared size; the job must report the entry.

struct Growing(LocalBackend);

impl Growing {
    fn tweak(&self, p: &BPath, st: &mut Stat) {
        if p.file_name() == Some(b"a.bin".as_slice()) {
            st.size = st.size.saturating_sub(1000);
        }
    }
}

impl Backend for Growing {
    fn caps(&self, at: &BPath) -> Caps {
        self.0.caps(at)
    }
    fn stat(&self, p: &BPath, follow: bool, cx: &OpCtx<'_>) -> Result<Stat, FsError> {
        let mut st = self.0.stat(p, follow, cx)?;
        self.tweak(p, &mut st);
        Ok(st)
    }
    fn list(
        &self,
        dir: &BPath,
        cx: &OpCtx<'_>,
        sink: &mut dyn FnMut(DirEntry) -> std::ops::ControlFlow<()>,
    ) -> Result<(), FsError> {
        self.0.list(dir, cx, sink)
    }
    fn read_link(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Vec<u8>, FsError> {
        self.0.read_link(p, cx)
    }
    fn open_read(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Box<dyn ReadHandle>, FsError> {
        self.0.open_read(p, cx)
    }
    fn open_write(
        &self,
        p: &BPath,
        o: WriteOpts,
        cx: &OpCtx<'_>,
    ) -> Result<Box<dyn WriteHandle>, FsError> {
        self.0.open_write(p, o, cx)
    }
    fn mkdir(&self, p: &BPath, m: Option<u32>, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.0.mkdir(p, m, cx)
    }
    fn remove(&self, p: &BPath, d: bool, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.0.remove(p, d, cx)
    }
    fn rename(&self, a: &BPath, b: &BPath, f: RenameFlags, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.0.rename(a, b, f, cx)
    }
    fn set_attrs(
        &self,
        p: &BPath,
        a: &SetAttrs,
        follow: bool,
        cx: &OpCtx<'_>,
    ) -> Result<(), FsError> {
        self.0.set_attrs(p, a, follow, cx)
    }
}

#[test]
fn pack_reports_a_file_that_grew_while_reading() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("album");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.bin"), vec![b'A'; 10_000]).unwrap();
    std::fs::write(dir.join("c.txt"), b"notes").unwrap();

    let reg = fs_backend::Registry::new();
    reg.register(RootSpec::Local, Arc::new(LocalBackend::new()));
    reg.register_factory("host", |_spec| Some(Arc::new(Growing(LocalBackend::new())) as Arc<dyn Backend>));
    let engine = engine_with(reg);
    let host = RootSpec::Host { tree: 1 };
    let src = Location::new(
        host,
        BPath::parse(dir.to_string_lossy().as_bytes()).unwrap(),
    );
    let out = t.path().join("out.tar");
    let id = engine.submit(JobSpec::Pack {
        sources: vec![src],
        output: loc(&out),
        format: ArchiveFormat::Tar,
        password: None,
    });
    assert_eq!(wait(&engine, id), STATE_DONE);
    let warnings = engine.warnings(id);
    eprintln!("warnings: {warnings:?}");
    assert!(
        warnings.iter().any(|w| w.contains("a.bin") && w.contains("changed while reading")),
        "{warnings:?}"
    );
    // The archive is valid and the entry is the declared size.
    let mut a = tar::Archive::new(std::fs::File::open(&out).unwrap());
    let mut sizes = Vec::new();
    for e in a.entries().unwrap() {
        let e = e.unwrap();
        sizes.push((String::from_utf8_lossy(&e.path_bytes()).into_owned(), e.size()));
    }
    assert!(sizes.iter().any(|(n, sz)| n.ends_with("a.bin") && *sz == 9000), "{sizes:?}");
    assert!(sizes.iter().any(|(n, _)| n.ends_with("c.txt")), "{sizes:?}");
    let _ = std::io::stdout().flush();
    let _ = FileKind::File;
}
