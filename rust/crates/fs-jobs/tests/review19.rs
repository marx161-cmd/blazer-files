//! Review-19 regressions (study/19_review_core_net_archive_sort.md), fixed on
//! branch step4-ui before the archives UI:
//! - R19-1: Skip on one entry of a solid 7z leaves the next entries intact;
//! - R19-3: tar / tar.zst pack a path over 100 bytes;
//! - R19-4: a pack cancelled (or given a bad name) at the exists question
//!   leaves no `.blazer-pack-*` behind;
//! - R19-6: zip pack stores folders with their x bits.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fs_archive::ArchiveFormat;
use fs_jobs::{Answer, JobEngine, JobSpec};
use fs_local::LocalBackend;
use fs_types::wire::*;
use fs_types::{Location, RootSpec};

fn engine() -> JobEngine {
    let reg = fs_backend::Registry::new();
    reg.register(RootSpec::Local, Arc::new(LocalBackend::new()));
    JobEngine::new(Arc::new(reg), 2)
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

fn wait_question(engine: &JobEngine, id: u64) -> u32 {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(30) {
        if let Some(snap) = engine.snapshot(id) {
            if snap.question_id != 0 {
                return snap.question_id;
            }
        }
        assert!(
            !matches!(engine.state(id), Some(STATE_DONE | STATE_FAILED | STATE_CANCELLED)),
            "job ended without asking"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("no question");
}

fn names(d: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(d)
        .map(|r| r.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

#[test]
fn r19_1_skip_in_a_solid_7z_keeps_the_next_entries() {
    let Ok(_) = std::process::Command::new("7z").arg("i").output() else {
        eprintln!("SKIPPED: no 7z binary to make a solid archive");
        return;
    };
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    for (n, c) in [("a.txt", b'A'), ("b.txt", b'B'), ("c.txt", b'C')] {
        std::fs::write(src.join(n), vec![c; 5000]).unwrap();
    }
    let arch = t.path().join("docs.7z");
    let st = std::process::Command::new("7z")
        .args(["a", "-ms=on", "-bd", "-bso0"])
        .arg(&arch)
        .arg(src.join("a.txt"))
        .arg(src.join("b.txt"))
        .arg(src.join("c.txt"))
        .status()
        .unwrap();
    assert!(st.success());
    let out = t.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("a.txt"), b"the user's own a.txt").unwrap();

    let engine = engine();
    let id = engine.submit(JobSpec::Extract { archives: vec![loc(&arch)], target_dir: loc(&out), password: None });
    let q = wait_question(&engine, id);
    engine.answer(id, q, Answer::Skip { all: false }).unwrap();
    assert_eq!(wait(&engine, id), STATE_DONE);
    assert_eq!(std::fs::read(out.join("a.txt")).unwrap(), b"the user's own a.txt");
    assert_eq!(std::fs::read(out.join("b.txt")).unwrap(), vec![b'B'; 5000]);
    assert_eq!(std::fs::read(out.join("c.txt")).unwrap(), vec![b'C'; 5000]);
}

#[test]
fn r19_3_tar_packs_a_path_over_100_bytes() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("Camera");
    let deep = dir.join("2024-07-14 Summer holiday at the lake with everyone").join("Day 3 - boat trip");
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join("IMG_20240714_153012_HDR.jpg"), b"jpeg").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        "2024-07-14 Summer holiday at the lake with everyone/Day 3 - boat trip/IMG_20240714_153012_HDR.jpg",
        dir.join("a link whose target is far longer than one hundred bytes.jpg"),
    )
    .unwrap();
    let engine = engine();
    for (fmt, name) in [(ArchiveFormat::Tar, "c.tar"), (ArchiveFormat::TarZst, "c.tar.zst"), (ArchiveFormat::TarGz, "c.tar.gz")] {
        let out = t.path().join(name);
        let id = engine.submit(JobSpec::Pack { sources: vec![loc(&dir)], output: loc(&out), format: fmt, password: None });
        assert_eq!(wait(&engine, id), STATE_DONE, "{name}");
        let back = t.path().join(format!("back-{name}"));
        let id = engine.submit(JobSpec::Extract { archives: vec![loc(&out)], target_dir: loc(&back), password: None });
        assert_eq!(wait(&engine, id), STATE_DONE, "{name}");
        let file = back
            .join("Camera/2024-07-14 Summer holiday at the lake with everyone/Day 3 - boat trip/IMG_20240714_153012_HDR.jpg");
        assert_eq!(std::fs::read(file).unwrap(), b"jpeg", "{name}");
    }
}

#[test]
fn r19_4_pack_cancelled_at_the_exists_question_leaves_no_temp() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("album");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("big.bin"), vec![7u8; 1_000_000]).unwrap();
    let outdir = t.path().join("out");
    std::fs::create_dir_all(&outdir).unwrap();
    std::fs::write(outdir.join("album.tar"), b"last year's archive").unwrap();
    let engine = engine();
    for bad_name in [false, true] {
        let id = engine.submit(JobSpec::Pack {
            sources: vec![loc(&dir)],
            output: loc(&outdir.join("album.tar")),
            format: ArchiveFormat::Tar,
            password: None,
        });
        let q = wait_question(&engine, id);
        if bad_name {
            let _ = engine.answer(id, q, Answer::Rename { name: b"sub/dir.tar".to_vec() });
        } else {
            engine.cancel(id);
        }
        assert_ne!(wait(&engine, id), STATE_DONE);
        assert_eq!(names(&outdir), vec!["album.tar".to_string()], "bad_name={bad_name}");
        assert_eq!(std::fs::read(outdir.join("album.tar")).unwrap(), b"last year's archive");
    }
}

#[test]
fn r19_6_zip_folders_keep_their_x_bits() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("album");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/a.jpg"), b"jpeg").unwrap();
    let out = t.path().join("album.zip");
    let engine = engine();
    let id = engine.submit(JobSpec::Pack { sources: vec![loc(&dir)], output: loc(&out), format: ArchiveFormat::Zip, password: None });
    assert_eq!(wait(&engine, id), STATE_DONE);
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
    let mut dirs = 0;
    for i in 0..zip.len() {
        let f = zip.by_index(i).unwrap();
        if f.is_dir() {
            dirs += 1;
            assert_eq!(f.unix_mode().map(|m| m & 0o777), Some(0o755), "{}", f.name());
        }
    }
    assert_eq!(dirs, 2);
}

/// R19-7: a destination folder that cannot be created fails that item only;
/// the later items of the run are still sorted.
#[test]
fn r19_7_an_uncreatable_destination_folder_fails_one_item_only() {
    use fs_jobs::{RunItem, RunOp, SortConflict};
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("Download");
    let dest = t.path().join("Sorted");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    // "2024" is a FILE, so Sorted/2024/06/ can never be made.
    std::fs::write(dest.join("2024"), b"in the way").unwrap();
    std::fs::write(src.join("a.jpg"), b"a").unwrap();
    std::fs::write(src.join("b.jpg"), b"b").unwrap();
    let engine = engine();
    let items = vec![
        RunItem {
            src: loc(&src.join("a.jpg")),
            dst: loc(&dest.join("2024/06/a.jpg")),
            op: RunOp::Move,
            expected: None,
            conflict: SortConflict::RenameSuffix,
        },
        RunItem {
            src: loc(&src.join("b.jpg")),
            dst: loc(&dest.join("2025/01/b.jpg")),
            op: RunOp::Move,
            expected: None,
            conflict: SortConflict::RenameSuffix,
        },
    ];
    let id = engine.submit(JobSpec::RunPlan { items, sink: None });
    let st = wait(&engine, id);
    assert_ne!(st, STATE_FAILED, "the whole run failed instead of one item");
    assert!(src.join("a.jpg").exists(), "the failed item must stay put");
    assert!(dest.join("2025/01/b.jpg").exists(), "the later item was dropped");
    assert!(!src.join("b.jpg").exists());
    assert_eq!(engine.snapshot(id).map(|s| s.errors), Some(1));
}

/// B6 (review 10/19): one entry the destination refuses (here: a folder it
/// may not write into) is reported and the rest of the archive still arrives.
#[test]
fn b6_one_refused_entry_does_not_abort_the_extract() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("SKIPPED: root ignores the mode bits");
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let arch = t.path().join("mixed.zip");
    {
        let mut z = zip::ZipWriter::new(std::fs::File::create(&arch).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        for (name, body) in [("locked/one.txt", b"one" as &[u8]), ("open/two.txt", b"two"), ("three.txt", b"three")] {
            z.start_file(name, o).unwrap();
            z.write_all(body).unwrap();
        }
        z.finish().unwrap();
    }
    let target = t.path().join("out");
    std::fs::create_dir_all(target.join("locked")).unwrap();
    std::fs::set_permissions(target.join("locked"), std::fs::Permissions::from_mode(0o555)).unwrap();
    let engine = engine();
    let id = engine.submit(JobSpec::Extract {
        archives: vec![loc(&arch)],
        target_dir: loc(&target),
        password: None,
    });
    let st = wait(&engine, id);
    std::fs::set_permissions(target.join("locked"), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(st, STATE_DONE, "the whole extract failed: {:?}", engine.job_error(id));
    assert_eq!(std::fs::read(target.join("open/two.txt")).unwrap(), b"two");
    assert_eq!(std::fs::read(target.join("three.txt")).unwrap(), b"three");
    assert!(!target.join("locked/one.txt").exists());
    assert_eq!(engine.snapshot(id).map(|s| s.errors), Some(1));
    let w = engine.warnings(id);
    assert!(w.len() == 1 && w[0].starts_with("locked/one.txt"), "{w:?}");
}

/// R19-9: a name that is not valid UTF-8 is left out of a zip with a warning
/// instead of being stored as a lossy (possibly colliding) U+FFFD name.
#[test]
fn r19_9_non_utf8_names_are_left_out_of_a_zip_with_a_warning() {
    use std::os::unix::ffi::OsStrExt;
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("album");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(std::ffi::OsStr::from_bytes(b"bad\xff1.jpg")), b"one").unwrap();
    std::fs::write(dir.join(std::ffi::OsStr::from_bytes(b"bad\xfe1.jpg")), b"two").unwrap();
    std::fs::write(dir.join("good.jpg"), b"good").unwrap();
    for password in [None, Some("pw".to_string())] {
        let out = t.path().join(if password.is_some() { "enc.zip" } else { "plain.zip" });
        let engine = engine();
        let id = engine.submit(JobSpec::Pack {
            sources: vec![loc(&dir)],
            output: loc(&out),
            format: ArchiveFormat::Zip,
            password: password.clone(),
        });
        assert_eq!(wait(&engine, id), STATE_DONE);
        let w = engine.warnings(id);
        assert_eq!(w.len(), 2, "{w:?}");
        assert!(w.iter().all(|t| t.contains("not valid UTF-8")));
        let zip = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
        let mut names: Vec<&str> = zip.file_names().collect();
        names.sort();
        assert_eq!(names, vec!["album/", "album/good.jpg"]);
    }
}
