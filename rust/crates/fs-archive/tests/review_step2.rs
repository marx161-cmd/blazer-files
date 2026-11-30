//! Regression tests ported from the step-2 review proofs (A1, A2, A4-A6, C1,
//! C2, R1-R3, R5, R7).  Every test asserts the FIXED behaviour.

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fs_archive::{ArchiveBackend, ExtractConflict, ExtractCtx};
use fs_backend::{Backend, CancelToken, OpCtx};
use fs_local::LocalBackend;
use fs_types::{BPath, Location};

fn bp(p: &Path) -> BPath {
    use std::os::unix::ffi::OsStrExt;
    BPath::parse(p.as_os_str().as_bytes()).unwrap()
}

fn open(path: &Path) -> (ArchiveBackend, LocalBackend, CancelToken) {
    let backend = ArchiveBackend::new(Location::local(bp(path)), Arc::new(LocalBackend::new()));
    (backend, LocalBackend::new(), CancelToken::new())
}

fn extract(
    b: &ArchiveBackend,
    dest: &LocalBackend,
    target: &Path,
    cx: &OpCtx<'_>,
    policy: ExtractConflict,
) -> Result<fs_archive::ExtractStats, fs_types::FsError> {
    let mut ask = |_: &fs_archive::ArchiveEntry| Ok(policy);
    let mut ctl = || Ok(());
    let mut prog = |_: u64| {};
    let mut ctx = ExtractCtx {
        ask: &mut ask,
        control: &mut ctl,
        progress: &mut prog,
    };
    b.extract(dest, &bp(target), cx, &mut ctx)
}

fn zip_with(path: &Path, entries: &[(&str, Option<&str>, &[u8])]) {
    let f = std::fs::File::create(path).unwrap();
    let mut w = zip::ZipWriter::new(f);
    let o = zip::write::SimpleFileOptions::default();
    for (name, link, data) in entries {
        match link {
            Some(l) => w.add_symlink(*name, *l, o).unwrap(),
            None => {
                w.start_file(*name, o).unwrap();
                w.write_all(data).unwrap();
            }
        }
    }
    w.finish().unwrap();
}

fn tar_with(path: &Path, entries: &[(&str, Option<&str>, &[u8])]) {
    let f = std::fs::File::create(path).unwrap();
    let mut b = tar::Builder::new(f);
    for (name, link, data) in entries {
        let mut h = tar::Header::new_gnu();
        h.set_mode(0o644);
        match link {
            Some(l) => {
                h.set_entry_type(tar::EntryType::Symlink);
                h.set_size(0);
                b.append_link(&mut h, name, l).unwrap();
            }
            None => {
                h.set_entry_type(tar::EntryType::Regular);
                h.set_size(data.len() as u64);
                b.append_data(&mut h, name, *data).unwrap();
            }
        }
    }
    b.finish().unwrap();
}

const CHAIN: &[(&str, Option<&str>, &[u8])] = &[
    ("l1", Some("."), b""),
    ("l1/l2", Some(".."), b""),
    ("l1/l2/PWNED.txt", None, b"written outside the extraction target"),
];

/// X1/A1: a chain of symlink entries can never write outside the target.
#[test]
fn symlink_chain_stays_inside_the_target_tar_and_zip() {
    for kind in ["tar", "zip"] {
        let t = tempfile::tempdir().unwrap();
        let arch = t.path().join(format!("evil.{kind}"));
        if kind == "tar" {
            tar_with(&arch, CHAIN)
        } else {
            zip_with(&arch, CHAIN)
        }
        let target = t.path().join("box/out");
        std::fs::create_dir_all(&target).unwrap();
        let (b, local, token) = open(&arch);
        let cx = OpCtx::new(&token);
        let stats = extract(&b, &local, &target, &cx, ExtractConflict::Skip).unwrap();
        assert!(
            !t.path().join("box/PWNED.txt").exists(),
            "{kind}: escaped the target"
        );
        // At most the harmless `l1 -> .` link is created; the file below the
        // link entry is refused.
        assert!(stats.written <= 1, "{kind}: wrote {}", stats.written);
        assert!(stats.skipped >= 1);
    }
}

/// D3/A2: existing files are never deleted or truncated without a question.
#[test]
fn extract_never_overwrites_without_a_question() {
    let t = tempfile::tempdir().unwrap();
    let target = t.path().join("Download");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("thesis.docx"), b"MY THESIS").unwrap();
    std::fs::write(target.join("notes.txt"), b"MY NOTES").unwrap();
    let arch = t.path().join("a.zip");
    zip_with(
        &arch,
        &[
            ("thesis.docx", Some("notes.txt"), b""),
            ("notes.txt", None, b"archive content"),
        ],
    );
    let (b, local, token) = open(&arch);
    let cx = OpCtx::new(&token);
    let stats = extract(&b, &local, &target, &cx, ExtractConflict::Skip).unwrap();
    assert_eq!(stats.skipped, 2);
    assert_eq!(std::fs::read(target.join("thesis.docx")).unwrap(), b"MY THESIS");
    assert_eq!(std::fs::read(target.join("notes.txt")).unwrap(), b"MY NOTES");

    // An explicit Replace is allowed, but only the named node is replaced.
    let stats = extract(&b, &local, &target, &cx, ExtractConflict::Replace).unwrap();
    assert_eq!(stats.replaced, 2);
    assert_eq!(
        std::fs::read(target.join("notes.txt")).unwrap(),
        b"archive content"
    );
    assert!(std::fs::symlink_metadata(target.join("thesis.docx"))
        .unwrap()
        .file_type()
        .is_symlink());
}

/// C2: a 152-byte zip that declares a 1 TiB entry must not allocate from the
/// header; opening it and reading 4 bytes is fine.
#[test]
fn declared_size_zip_is_bounded() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/declared.zip");
    let (b, _local, token) = open(&fixture);
    let cx = OpCtx::new(&token);
    let entries = b.entries(&cx).unwrap();
    assert_eq!(entries.len(), 1);
    assert!(entries[0].size > 1_000_000_000_000);
    let mut h = b.open_read(&entries[0].path, &cx).unwrap();
    let mut buf = [0u8; 4];
    let n = h.read_at(0, &mut buf).unwrap();
    assert!(n <= 4);
}

/// R3: browsing a zip whose "symlink" entry expands to 1 GiB must stay
/// bounded: the link target is read with a 4096-byte cap.
#[test]
fn symlink_bomb_listing_is_bounded() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bomb.zip");
    let (b, _local, token) = open(&fixture);
    let cx = OpCtx::new(&token);
    let start = Instant::now();
    let entries = b.entries(&cx).unwrap();
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(entries.len(), 1);
    match &entries[0].link {
        Some(link) => assert!(link.len() <= fs_archive::MAX_LINK_TARGET as usize),
        None => assert!(entries[0].bad, "an over-long target must be rejected"),
    }
}

/// C3: the 15 corrupt 7z files that used to panic must be typed errors.
#[test]
fn corrupt_7z_is_a_typed_error_never_a_panic() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/7z_panics");
    let mut n = 0;
    for e in std::fs::read_dir(&dir).unwrap() {
        let path = e.unwrap().path();
        let (b, local, token) = open(&path);
        let cx = OpCtx::new(&token);
        let out = path.with_extension("out");
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = b.entries(&cx);
            let _ = extract(&b, &local, &out, &cx, ExtractConflict::Skip);
        }));
        assert!(r.is_ok(), "{} panicked", path.display());
        let _ = std::fs::remove_dir_all(&out);
        n += 1;
    }
    assert_eq!(n, 15);
}

/// R5: extracting a multi-entry tar.gz is one streaming pass, not O(N^2).
#[test]
fn tar_gz_extract_is_not_quadratic() {
    let t = tempfile::tempdir().unwrap();
    let mut times = Vec::new();
    for n in [400usize, 1600] {
        let mut b = tar::Builder::new(Vec::new());
        let data = vec![7u8; 4096];
        for i in 0..n {
            let mut h = tar::Header::new_gnu();
            h.set_mode(0o644);
            h.set_size(data.len() as u64);
            b.append_data(&mut h, format!("d/f{i:05}.bin"), &data[..])
                .unwrap();
        }
        let raw = b.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&raw).unwrap();
        let arch = t.path().join(format!("n{n}.tar.gz"));
        std::fs::write(&arch, gz.finish().unwrap()).unwrap();
        let out = t.path().join(format!("out{n}"));
        std::fs::create_dir_all(&out).unwrap();
        let (b, local, token) = open(&arch);
        let cx = OpCtx::new(&token);
        let t0 = Instant::now();
        let stats = extract(&b, &local, &out, &cx, ExtractConflict::Skip).unwrap();
        let dt = t0.elapsed();
        assert_eq!(stats.written, n);
        times.push(dt);
    }
    // 4x the entries must not cost anywhere near 16x the time.
    assert!(
        times[1] < times[0] * 10 + Duration::from_secs(2),
        "400 entries {:?}, 1600 entries {:?}",
        times[0],
        times[1]
    );
}

/// C1: cancelling an entry read stops the extract promptly instead of spinning.
#[test]
fn cancel_during_extract_stops_the_worker() {
    let t = tempfile::tempdir().unwrap();
    let arch = t.path().join("big.zip");
    {
        let mut w = zip::ZipWriter::new(std::fs::File::create(&arch).unwrap());
        let o = zip::write::SimpleFileOptions::default().large_file(true);
        w.start_file("video.mp4", o).unwrap();
        let z = vec![0u8; 1 << 20];
        for _ in 0..64 {
            w.write_all(&z).unwrap();
        }
        w.finish().unwrap();
    }
    let out = t.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let token = CancelToken::new();
    let token2 = token.clone();
    let done = Arc::new(AtomicBool::new(false));
    let done2 = Arc::clone(&done);
    let arch2 = arch.clone();
    let out2 = out.clone();
    let h = std::thread::spawn(move || {
        let (b, local, _t) = open(&arch2);
        let cx = OpCtx::new(&token2);
        let mut ask = |_: &fs_archive::ArchiveEntry| Ok(ExtractConflict::Skip);
        let mut ctl = || -> Result<(), fs_types::FsError> {
            token2.check()?;
            Ok(())
        };
        let mut prog = |_: u64| {};
        let mut ctx = ExtractCtx {
            ask: &mut ask,
            control: &mut ctl,
            progress: &mut prog,
        };
        let _ = b.extract(&local, &bp(&out2), &cx, &mut ctx);
        done2.store(true, Ordering::SeqCst);
    });
    std::thread::sleep(Duration::from_millis(200));
    token.cancel();
    let start = Instant::now();
    while !done.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(done.load(Ordering::SeqCst), "extract never stopped after cancel");
    h.join().unwrap();
}

/// R1/R7: reading 4 bytes of a large single .gz entry is streaming.
#[test]
fn single_gz_read_is_streaming() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("video.bin.gz");
    {
        let f = std::fs::File::create(&path).unwrap();
        let mut gz = flate2::write::GzEncoder::new(f, flate2::Compression::fast());
        let z = vec![0u8; 1 << 20];
        for _ in 0..64 {
            gz.write_all(&z).unwrap();
        }
        gz.finish().unwrap();
    }
    let (b, _local, token) = open(&path);
    let cx = OpCtx::new(&token);
    let entries = b.entries(&cx).unwrap();
    let mut h = b.open_read(&entries[0].path, &cx).unwrap();
    let mut buf = [0u8; 4];
    assert_eq!(h.read_at(0, &mut buf).unwrap(), 4);
    assert_eq!(buf, [0u8; 4]);
}
