//! Review 19 local proofs (fs-archive / fs-sort / Pack-Extract-RunPlan).
//!
//! Naming: `fixed_*` asserts the fixed behaviour (pass = fix verified),
//! `bug_*` asserts the defect (pass = defect reproduced), `measure_*` prints a
//! number to read.
//!
//! Run: see ../run.sh

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use fs_archive::ExtractConflict;
use fs_backend::{Backend, CancelToken, Create, OpCtx, WriteOpts};
use fs_jobs::{Answer, JobSpec};
use fs_local::LocalBackend;
use fs_sort::*;
use fs_types::wire::*;
use fs_types::BPath;

fn names(d: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = match std::fs::read_dir(d) {
        Ok(r) => r.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect(),
        Err(_) => Vec::new(),
    };
    v.sort();
    v
}

fn list_archive(arch: &std::path::Path, dir: &str) -> Vec<String> {
    let ab = fs_archive::ArchiveBackend::new(loc(arch), Arc::new(LocalBackend::new()));
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut v = Vec::new();
    ab.list(&BPath::parse(dir.as_bytes()).unwrap(), &cx, &mut |e| {
        v.push(String::from_utf8_lossy(&e.name).into_owned());
        std::ops::ControlFlow::Continue(())
    })
    .unwrap();
    v
}

// ---------------------------------------------------------------------------
// R19-1.  A 7z entry that is skipped (conflict answered Skip, an unsafe name,
// or an entry below a symlink) is not drained.  In a SOLID 7z every file of a
// folder shares one decoder stream, so the NEXT file reads the skipped file's
// bytes.  With a CRC the job then fails; without one the wrong bytes would be
// written under the next name.
#[test]
fn bug_r19_1_7z_skip_desyncs_the_next_entry() {
    let t = tmp();
    let src = t.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.txt"), vec![b'A'; 5000]).unwrap();
    std::fs::write(src.join("b.txt"), vec![b'B'; 5000]).unwrap();
    std::fs::write(src.join("c.txt"), vec![b'C'; 5000]).unwrap();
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
    let (r, asked) = extract_local(&arch, &out, ExtractConflict::Skip);
    let b = std::fs::read(out.join("b.txt")).ok();
    eprintln!(
        "solid 7z {{a,b,c}}.txt, a.txt exists, answer Skip: result {:?}, asked {asked}, out = {:?}, b.txt = {:?}",
        r.as_ref().map(|s| (s.written, s.skipped)).map_err(|e| e.to_string()),
        names(&out),
        b.as_ref().map(|v| (v.len(), v.first().copied().map(|c| c as char)))
    );
    // A correct extractor writes b.txt = 5000 x 'B' and c.txt = 5000 x 'C'.
    let correct = r.is_ok() && b == Some(vec![b'B'; 5000]);
    assert!(!correct, "defect gone: Skip in a solid 7z keeps the stream aligned");
}

// Control: the same archive with no conflict extracts correctly, so the
// failure above is the Skip, not the archive.
#[test]
fn measure_r19_1_control_same_7z_without_conflict() {
    let t = tmp();
    let src = t.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.txt"), vec![b'A'; 5000]).unwrap();
    std::fs::write(src.join("b.txt"), vec![b'B'; 5000]).unwrap();
    let arch = t.path().join("docs.7z");
    assert!(std::process::Command::new("7z")
        .args(["a", "-ms=on", "-bd", "-bso0"])
        .arg(&arch)
        .arg(src.join("a.txt"))
        .arg(src.join("b.txt"))
        .status()
        .unwrap()
        .success());
    let out = t.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let (r, _) = extract_local(&arch, &out, ExtractConflict::Skip);
    eprintln!(
        "control: {:?}; b.txt ok = {}",
        r.as_ref().map(|s| s.written).map_err(|e| e.to_string()),
        std::fs::read(out.join("b.txt")).ok() == Some(vec![b'B'; 5000])
    );
    assert!(r.is_ok());
}

// ---------------------------------------------------------------------------
// Commit 7638b4f (step4-ui, found by the implementer): browsing an archive: a folder that has its own directory entry
// ("photos/") AND children ("photos/a.jpg") is listed TWICE before the fix, once from the
// explicit entry and once synthesised from the child.  Most zips written by
// desktop tools carry explicit directory entries.
#[test]
fn fixed_7638b4f_archive_listing_shows_a_folder_once() {
    let t = tmp();
    let arch = t.path().join("album.zip");
    zip_with(
        &arch,
        &[("photos/", None, b""), ("photos/a.jpg", None, b"a"), ("readme.txt", None, b"r")],
    );
    let root = list_archive(&arch, "/");
    eprintln!("zip [photos/, photos/a.jpg, readme.txt]: list(/) = {root:?}");
    assert_eq!(root.iter().filter(|n| *n == "photos").count(), 1);
}

// ---------------------------------------------------------------------------
// R19-3.  Packing tar / tar.gz / tar.zst fails as soon as one relative path is
// longer than 100 bytes: `Header::set_path` on a GNU header refuses long names
// (the GNU long-name extension is only written by `Builder::append_data`).
#[test]
fn bug_r19_3_tar_pack_fails_on_a_path_over_100_bytes() {
    let t = tmp();
    let dir = t.path().join("Camera");
    let deep = dir.join("2024-07-14 Summer holiday at the lake with everyone").join("Day 3 - boat trip");
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join("IMG_20240714_153012_HDR.jpg"), b"jpeg").unwrap();
    std::fs::write(dir.join("short.jpg"), b"jpeg").unwrap();
    for fmt in [fs_archive::ArchiveFormat::Tar, fs_archive::ArchiveFormat::TarZst] {
        let out = t.path().join(format!("camera-{fmt:?}"));
        let local = LocalBackend::new();
        let token = CancelToken::new();
        let cx = OpCtx::new(&token);
        let mut w = local
            .open_write(
                &bp(&out),
                WriteOpts { create: Create::Exclusive, truncate: true, append: false, mode: None, in_place: false },
                &cx,
            )
            .unwrap();
        let mut control = || Ok(());
        let mut progress = |_d: u64| {};
        let mut pctx = fs_archive::PackCtx { control: &mut control, progress: &mut progress };
        let src: Arc<dyn Backend> = Arc::new(LocalBackend::new());
        let r = fs_archive::pack_to(&[(src, bp(&dir))], w.as_mut(), fmt, None, &cx, &mut pctx);
        let longest = "Camera/2024-07-14 Summer holiday at the lake with everyone/Day 3 - boat trip/IMG_20240714_153012_HDR.jpg";
        eprintln!("{fmt:?}: path of {} bytes -> {:?}", longest.len(), r.as_ref().map_err(|e| e.to_string()));
        assert!(r.is_err());
    }
}

// Control: zip packs the same tree fine.
#[test]
fn measure_r19_3_control_zip_packs_the_same_tree() {
    let t = tmp();
    let dir = t.path().join("Camera");
    let deep = dir.join("2024-07-14 Summer holiday at the lake with everyone").join("Day 3 - boat trip");
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join("IMG_20240714_153012_HDR.jpg"), b"jpeg").unwrap();
    let engine = engine();
    let out = t.path().join("camera.zip");
    let id = engine.submit(JobSpec::Pack {
        sources: vec![loc(&dir)],
        output: loc(&out),
        format: fs_archive::ArchiveFormat::Zip,
        password: None,
    });
    let st = wait(&engine, id);
    eprintln!("zip pack of the same tree: state {st} (DONE={STATE_DONE})");
    assert_eq!(st, STATE_DONE);
}

// ---------------------------------------------------------------------------
// R19-4.  Pack publishes `.blazer-pack-*` with a NOREPLACE rename and asks on
// a conflict.  Every early return in that question loop (cancel while the
// question is open, an invalid typed name, a stat error, a rename error other
// than Exists) returns with `?` and leaves the finished temp archive behind as
// a hidden file next to the user's archive.
#[test]
fn bug_r19_4_pack_cancel_at_the_exists_question_leaves_the_temp_archive() {
    let t = tmp();
    let dir = t.path().join("album");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("big.bin"), vec![7u8; 3_000_000]).unwrap();
    let outdir = t.path().join("out");
    std::fs::create_dir_all(&outdir).unwrap();
    std::fs::write(outdir.join("album.tar"), b"last year's archive").unwrap();
    let engine = engine();
    let mut results = Vec::new();
    for (label, act) in [("cancel", 0), ("rename-to-bad-name", 1)] {
        let id = engine.submit(JobSpec::Pack {
            sources: vec![loc(&dir)],
            output: loc(&outdir.join("album.tar")),
            format: fs_archive::ArchiveFormat::Tar,
            password: None,
        });
        let q = wait_question(&engine, id, 30).expect("exists question");
        if act == 0 {
            engine.cancel(id);
        } else {
            let _ = engine.answer(id, q, Answer::Rename { name: b"sub/dir.tar".to_vec() });
        }
        let st = wait(&engine, id);
        let left = names(&outdir);
        eprintln!("{label}: state {st}; out/ = {left:?}");
        results.push(left);
    }
    assert!(results.iter().any(|l| l.iter().any(|n| n.starts_with(".blazer-pack-"))));
}

// ---------------------------------------------------------------------------
// M2 rest (review 10): a file that grows while being packed is now reported.
#[test]
fn fixed_m2_growing_file_is_reported_by_pack_to_report() {
    let t = tmp();
    let dir = t.path().join("album");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a_recording.m4a"), vec![b'A'; 10_000]).unwrap();
    let rb = Arc::new(Remoteish::new());
    rb.faults.lock().unwrap().stat_size_minus.insert(b"a_recording.m4a".to_vec(), 1000);
    let src: Arc<dyn Backend> = rb;
    let out = t.path().join("album.tar");
    let local = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut w = local
        .open_write(&bp(&out), WriteOpts { create: Create::Exclusive, truncate: true, append: false, mode: None, in_place: false }, &cx)
        .unwrap();
    let mut control = || Ok(());
    let mut progress = |_d: u64| {};
    let mut pctx = fs_archive::PackCtx { control: &mut control, progress: &mut progress };
    let mut report = fs_archive::PackReport::default();
    let r = fs_archive::pack_to_report(&[(src, bp(&dir))], w.as_mut(), fs_archive::ArchiveFormat::Tar, None, &cx, &mut pctx, &mut report);
    eprintln!("pack_to_report -> {r:?}; warnings {:?}", report.warnings);
    assert!(r.is_ok() && !report.warnings.is_empty());
}

// ---------------------------------------------------------------------------
// R19-5.  Sort-on-arrival run ids are `now_ms` at watcher start, +1 per run.
// Two rules writing one journal and started together hand out the SAME run id
// for different runs; undo of one run then also undoes the other rule's files.
#[test]
fn bug_r19_5_two_arrival_rules_share_run_ids_and_undo_crosses_rules() {
    let t = tmp();
    let journal = t.path().join("journal.jsonl");
    let mk = |n: &str| {
        let s = t.path().join(format!("{n}-in"));
        let d = t.path().join(format!("{n}-out"));
        std::fs::create_dir_all(&s).unwrap();
        (s, d)
    };
    let (sa, da) = mk("A");
    let (sb, db) = mk("B");
    let mut ra = move_rule(1, &s(&sa), &s(&da), false, ConflictPolicy::RenameSuffix);
    ra.triggers.on_arrival = Some(ArrivalCfg { quiet_ms: 150, settle_checks: 2 });
    let mut rb = move_rule(2, &s(&sb), &s(&db), false, ConflictPolicy::RenameSuffix);
    rb.triggers.on_arrival = Some(ArrivalCfg { quiet_ms: 150, settle_checks: 2 });
    let ga = watch_rule(engine(), ra, journal.clone()).unwrap();
    let gb = watch_rule(engine(), rb, journal.clone()).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    // Rule A: 30 files (30 runs).  Rule B: one file.
    for i in 0..30 {
        std::fs::write(sa.join(format!("a{i:02}.pdf")), b"rule A file").unwrap();
    }
    std::fs::write(sb.join("b.pdf"), b"rule B file").unwrap();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(30) {
        if names(&da).len() == 30 && names(&db).len() == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(500));
    drop(ga);
    drop(gb);
    // Run ids per rule from the Start lines.
    let text = std::fs::read_to_string(&journal).unwrap();
    let mut ids: std::collections::HashMap<u64, Vec<u64>> = Default::default();
    for l in text.lines() {
        let v: serde_json::Value = serde_json::from_str(l).unwrap();
        if let Some(st) = v.get("Start") {
            ids.entry(st["run_id"].as_u64().unwrap()).or_default().push(st["rule_id"].as_u64().unwrap());
        }
    }
    let b_run = ids.iter().find(|(_, r)| r.contains(&2)).map(|(k, _)| *k).unwrap();
    let shared: Vec<(&u64, &Vec<u64>)> = ids.iter().filter(|(_, r)| r.len() > 1).collect();
    eprintln!("runs: {}, run ids used by more than one run: {shared:?}; rule B's run id {b_run} is used by rules {:?}", ids.len(), ids[&b_run]);
    // Undo rule B's run.
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let rep = undo(&journal, &backend, &OpCtx::new(&token), b_run).unwrap();
    eprintln!("undo(rule B's run {b_run}) -> {rep:?}; A-in now {:?}", names(&sa));
    assert!(!shared.is_empty(), "no shared run id this time (timing); re-run");
    assert!(ids[&b_run].len() > 1 && !names(&sa).is_empty(), "undo of rule B moved rule A's file back");
}

// ---------------------------------------------------------------------------
// R19-6 (Low).  Zip pack stores directories with mode 0644 (the file mode is
// applied to `add_directory`, which only ORs S_IFDIR).  Info-ZIP `unzip` then
// creates folders nobody can enter.
#[test]
fn bug_r19_6_zip_pack_stores_directories_as_0644() {
    let t = tmp();
    let dir = t.path().join("album");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/a.jpg"), b"jpeg").unwrap();
    let engine = engine();
    let out = t.path().join("album.zip");
    let id = engine.submit(JobSpec::Pack {
        sources: vec![loc(&dir)],
        output: loc(&out),
        format: fs_archive::ArchiveFormat::Zip,
        password: None,
    });
    assert_eq!(wait(&engine, id), STATE_DONE);
    let mut z = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
    let mut modes = Vec::new();
    for i in 0..z.len() {
        let f = z.by_index_raw(i).unwrap();
        modes.push((f.name().to_string(), f.unix_mode().map(|m| format!("{m:o}"))));
    }
    eprintln!("zip entries and unix modes: {modes:?}");
    let x = t.path().join("unzipped");
    let st = std::process::Command::new("unzip").arg("-q").arg(&out).arg("-d").arg(&x).status();
    let entered = std::fs::read_dir(x.join("album/sub")).is_ok();
    eprintln!("Info-ZIP unzip: {st:?}; can list album/sub afterwards: {entered}");
    // restore so the tempdir can be removed
    let _ = std::process::Command::new("chmod").arg("-R").arg("u+rwx").arg(&x).status();
    assert!(modes.iter().any(|(n, m)| n.ends_with('/') && m.as_deref() == Some("40644")));
}
