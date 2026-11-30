//! Review-10 regressions for fs-archive.

mod support;

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use fs_archive::{ArchiveBackend, ExtractConflict};
use fs_backend::Backend;
use fs_local::LocalBackend;
use support::*;

fn zip_with(path: &Path, entries: &[(&str, &[u8])]) {
    let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let o = zip::write::SimpleFileOptions::default();
    for (name, data) in entries {
        w.start_file(*name, o).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap();
}

/// M1 re-proof: the fault must target the temp sibling, not the final name.
#[test]
fn remote_replace_fault_on_the_temp_keeps_the_original() {
    let t = tempfile::tempdir().unwrap();
    let arch = t.path().join("a.zip");
    zip_with(&arch, &[("thesis.docx", &vec![b'N'; 200_000])]);
    let out = t.path().join("share");
    std::fs::create_dir_all(&out).unwrap();
    let original = b"THE ONLY COPY OF MY THESIS".repeat(100);
    std::fs::write(out.join("thesis.docx"), &original).unwrap();
    let remote = Remoteish::new();
    remote.faults.lock().unwrap().fail_write_prefix =
        Some((b".blazer-tmp-".to_vec(), 65536));
    let (r, asked) = extract_with(&arch, &remote, &out, ExtractConflict::Replace);
    let now = std::fs::read(out.join("thesis.docx")).unwrap();
    assert!(r.is_err(), "the temp fault must fire");
    assert_eq!(asked, 1);
    assert_eq!(now, original);
    let names: Vec<String> = std::fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["thesis.docx".to_string()], "temp left behind");
}

/// NEW-4: SFTP's mkdir of an existing directory is a generic Failure.  A
/// second file in the same folder (and a pre-existing folder) must still work.
#[test]
fn sftp_style_mkdir_of_an_existing_dir_is_success() {
    let t = tempfile::tempdir().unwrap();
    let arch = t.path().join("photos.zip");
    zip_with(
        &arch,
        &[
            ("trip/a.jpg", b"a"),
            ("trip/b.jpg", b"b"),
            ("trip/c.jpg", b"c"),
            ("trip/2024/d.jpg", b"d"),
        ],
    );
    let out = t.path().join("share");
    std::fs::create_dir_all(out.join("trip")).unwrap(); // already there
    let remote = Remoteish::new();
    remote.faults.lock().unwrap().sftp_mkdir_failure = true;
    let (r, _) = extract_with(&arch, &remote, &out, ExtractConflict::Skip);
    eprintln!("sftp-style extract: {r:?}");
    assert!(r.is_ok(), "{r:?}");
    for (p, data) in [
        ("trip/a.jpg", &b"a"[..]),
        ("trip/b.jpg", &b"b"[..]),
        ("trip/c.jpg", &b"c"[..]),
        ("trip/2024/d.jpg", &b"d"[..]),
    ] {
        assert_eq!(std::fs::read(out.join(p)).unwrap(), data, "{p}");
    }
}

/// NEW-9: a destination volume below max(256 MiB, 2%) stops extraction with a
/// typed NoSpace error before anything is written.
#[test]
fn free_space_floor_stops_before_writing() {
    let t = tempfile::tempdir().unwrap();
    let arch = t.path().join("a.zip");
    zip_with(&arch, &[("big.bin", &vec![b'Z'; 1 << 20])]);
    let out = t.path().join("share");
    std::fs::create_dir_all(&out).unwrap();
    let remote = Remoteish::new();
    remote.faults.lock().unwrap().fake_statfs = Some(fs_types::FsInfo {
        block_size: 4096,
        total_bytes: 1 << 30,
        free_bytes: 0,
        available_bytes: 0,
        total_inodes: 0,
        free_inodes: 0,
        read_only: false,
    });
    let (r, _) = extract_with(&arch, &remote, &out, ExtractConflict::Skip);
    eprintln!("low-space extract: {r:?}");
    let err = r.unwrap_err();
    assert_eq!(err.kind, fs_types::FsErrorKind::NoSpace, "{err}");
    assert!(std::fs::read_dir(&out).unwrap().next().is_none(), "wrote despite the floor");
}

/// NEW-9 during extraction: a volume that is fine at the start but drops
/// below the floor mid-entry must stop with NoSpace (the progress/control
/// wrapper) rather than filling it.
#[test]
fn free_space_floor_stops_during_a_large_entry() {
    let t = tempfile::tempdir().unwrap();
    let arch = t.path().join("a.zip");
    zip_with(&arch, &[("big.bin", &vec![b'Z'; 24 << 20])]);
    let out = t.path().join("share");
    std::fs::create_dir_all(&out).unwrap();
    let remote = Arc::new(Remoteish::new());
    {
        let mut f = remote.faults.lock().unwrap();
        f.fake_statfs = Some(fs_types::FsInfo {
            block_size: 4096,
            total_bytes: 1 << 40,
            free_bytes: 1 << 39,
            available_bytes: 1 << 39,
            total_inodes: 0,
            free_inodes: 0,
            read_only: false,
        });
    }
    // Let the first statfs pass, then drop the free space once writing starts.
    let token = fs_backend::CancelToken::new();
    let cx = fs_backend::OpCtx::new(&token);
    let ab = ArchiveBackend::new(loc(&arch), Arc::new(LocalBackend::new()));
    let mut asked = 0usize;
    let mut ask = |_e: &fs_archive::ArchiveEntry| {
        asked += 1;
        Ok(ExtractConflict::Skip)
    };
    let mut control = || Ok(());
    let mut progress = |_n: u64| {};
    let mut ctx = fs_archive::ExtractCtx {
        ask: &mut ask,
        control: &mut control,
        progress: &mut progress,
    };
    // A backend whose statfs turns low after 8 MiB of progress is modelled by
    // flipping the fault from the progress wrapper via a second thread; use a
    // simpler deterministic wrapper: the first call is high, later calls are
    // low.
    struct LowAfter {
        inner: LocalBackend,
        calls: std::sync::atomic::AtomicU64,
    }
    impl Backend for LowAfter {
        fn caps(&self, at: &fs_types::BPath) -> fs_types::Caps {
            self.inner.caps(at)
        }
        fn stat(
            &self,
            p: &fs_types::BPath,
            follow: bool,
            cx: &fs_backend::OpCtx<'_>,
        ) -> Result<fs_types::Stat, fs_types::FsError> {
            self.inner.stat(p, follow, cx)
        }
        fn list(
            &self,
            dir: &fs_types::BPath,
            cx: &fs_backend::OpCtx<'_>,
            sink: &mut dyn FnMut(fs_backend::DirEntry) -> std::ops::ControlFlow<()>,
        ) -> Result<(), fs_types::FsError> {
            self.inner.list(dir, cx, sink)
        }
        fn open_read(
            &self,
            p: &fs_types::BPath,
            cx: &fs_backend::OpCtx<'_>,
        ) -> Result<Box<dyn fs_backend::ReadHandle>, fs_types::FsError> {
            self.inner.open_read(p, cx)
        }
        fn open_write(
            &self,
            p: &fs_types::BPath,
            o: fs_backend::WriteOpts,
            cx: &fs_backend::OpCtx<'_>,
        ) -> Result<Box<dyn fs_backend::WriteHandle>, fs_types::FsError> {
            self.inner.open_write(p, o, cx)
        }
        fn mkdir(
            &self,
            p: &fs_types::BPath,
            m: Option<u32>,
            cx: &fs_backend::OpCtx<'_>,
        ) -> Result<(), fs_types::FsError> {
            self.inner.mkdir(p, m, cx)
        }
        fn remove(
            &self,
            p: &fs_types::BPath,
            d: bool,
            cx: &fs_backend::OpCtx<'_>,
        ) -> Result<(), fs_types::FsError> {
            self.inner.remove(p, d, cx)
        }
        fn rename(
            &self,
            a: &fs_types::BPath,
            b: &fs_types::BPath,
            f: fs_backend::RenameFlags,
            cx: &fs_backend::OpCtx<'_>,
        ) -> Result<(), fs_types::FsError> {
            self.inner.rename(a, b, f, cx)
        }
        fn read_link(
            &self,
            p: &fs_types::BPath,
            cx: &fs_backend::OpCtx<'_>,
        ) -> Result<Vec<u8>, fs_types::FsError> {
            self.inner.read_link(p, cx)
        }
        fn set_attrs(
            &self,
            p: &fs_types::BPath,
            a: &fs_backend::SetAttrs,
            follow: bool,
            cx: &fs_backend::OpCtx<'_>,
        ) -> Result<(), fs_types::FsError> {
            self.inner.set_attrs(p, a, follow, cx)
        }
        fn statfs(
            &self,
            _p: &fs_types::BPath,
            _cx: &fs_backend::OpCtx<'_>,
        ) -> Result<fs_types::FsInfo, fs_types::FsError> {
            let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(fs_types::FsInfo {
                block_size: 4096,
                total_bytes: 1 << 40,
                free_bytes: if n == 0 { 1 << 39 } else { 0 },
                available_bytes: if n == 0 { 1 << 39 } else { 0 },
                total_inodes: 0,
                free_inodes: 0,
                read_only: false,
            })
        }
    }
    let dest = LowAfter {
        inner: LocalBackend::new(),
        calls: std::sync::atomic::AtomicU64::new(0),
    };
    let r = ab.extract(&dest, &bp(&out), &cx, &mut ctx);
    eprintln!("mid-extraction low space: {r:?}");
    assert!(r.is_err(), "the mid-entry floor did not fire");
    let _ = asked;
    let _ = remote;
}
