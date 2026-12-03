//! Review 10 proofs (third review, after the second fix round).
//!
//! Each test says in its name whether it asserts FIXED behaviour (`fixed_*`:
//! pass = fix verified) or BUGGY behaviour (`bug_*`: pass = defect reproduced),
//! or only MEASURES something (`measure_*`: pass = the reported number was
//! obtained; read the printed output).
//!
//! Run: CARGO_TARGET_DIR=$PWD/target nice -n 15 cargo test --release --test new10 -- --test-threads=1 --nocapture

mod common;

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use common::*;
use fs_archive::ExtractConflict;
use fs_backend::{Backend, CancelToken, Create, OpCtx, WriteOpts};
use fs_jobs::{Answer, JobEngine};
use fs_local::LocalBackend;
use fs_sort::*;
use fs_types::wire::*;

fn names(d: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(d)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

// M1 re-proof.  Review 07's n8b keyed the fault on the FINAL name; the fixed
// code writes a `.blazer-tmp-*` sibling, so that fault never fired and n8b
// "passed" vacuously.  Here the fault hits the temp file itself.
#[test]
fn fixed_m1_remote_replace_keeps_the_original_when_the_temp_write_fails() {
    let t = tmp();
    let arch = t.path().join("a.zip");
    zip_with(&arch, &[("thesis.docx", None, &vec![b'N'; 200_000])]);
    let out = t.path().join("share");
    std::fs::create_dir_all(&out).unwrap();
    let original = b"THE ONLY COPY OF MY THESIS".repeat(100);
    std::fs::write(out.join("thesis.docx"), &original).unwrap();
    let remote = Remoteish::new();
    remote.faults.lock().unwrap().fail_write_prefix = Some((b".blazer-tmp-".to_vec(), 65536));
    let (r, asked) = extract_with(&arch, &remote, &out, ExtractConflict::Replace);
    let now = std::fs::read(out.join("thesis.docx")).unwrap();
    eprintln!(
        "remote Replace, temp write fails at 64 KiB: result {r:?}, asked {asked}, dir = {:?}, original intact = {}",
        names(&out),
        now == original
    );
    assert!(r.is_err(), "the injected fault must fire");
    assert_eq!(now, original);
    assert_eq!(names(&out), vec!["thesis.docx".to_string()], "no temp left behind");
}

// NEW-1.  The N10 fix carries the typed Rename name in a THREAD-LOCAL that the
// next KeepBoth on the same thread consumes.  A symlink-entry conflict asks the
// same question but never consumes it, so the name stays armed on the pooled
// worker thread and is applied to an unrelated file in the NEXT job.
#[test]
fn bug_new1_rename_override_leaks_into_the_next_job() {
    let t = tmp();
    // one worker thread, so both jobs run on the same thread (as they will on
    // any engine whenever a worker is reused)
    let engine = JobEngine::new(Arc::new(local_registry()), 1);

    // Job 1: a symlink entry collides with an existing file; answer Rename.
    let t1 = t.path().join("one");
    std::fs::create_dir_all(&t1).unwrap();
    std::fs::write(t1.join("shortcut"), b"user file").unwrap();
    let a1 = t.path().join("links.tar");
    tar_with(&a1, &[("shortcut", Some("target.txt"), b"")]);
    let id1 = submit_extract(&engine, &a1, &t1);
    let q1 = wait_question(&engine, id1, 10).expect("symlink conflict question");
    engine.answer(id1, q1, Answer::Rename { name: b"my-renamed-link".to_vec() }).unwrap();
    let st1 = wait(&engine, id1);
    eprintln!("job 1 (symlink conflict, answered Rename{{my-renamed-link}}): state {st1}, dir = {:?}", names(&t1));

    // Job 2, later, unrelated: a photo collides; the user answers KeepBoth.
    let t2 = t.path().join("two");
    std::fs::create_dir_all(&t2).unwrap();
    std::fs::write(t2.join("photo.jpg"), b"existing photo").unwrap();
    let a2 = t.path().join("photos.tar");
    tar_with(&a2, &[("photo.jpg", None, b"photo from the archive")]);
    let id2 = submit_extract(&engine, &a2, &t2);
    let q2 = wait_question(&engine, id2, 10).expect("file conflict question");
    engine.answer(id2, q2, Answer::KeepBoth { all: false }).unwrap();
    let st2 = wait(&engine, id2);
    eprintln!("job 2 (photo conflict, answered KeepBoth): state {st2}, dir = {:?}", names(&t2));
    assert!(
        t2.join("my-renamed-link").exists() && !t2.join("photo (1).jpg").exists(),
        "job 2 used job 1's typed name"
    );
}

// NEW-2.  Undo now refuses the WHOLE journal when any line except the last is
// unparsable.  A line torn by a short write (disk full; here RLIMIT_FSIZE gives
// a real short write through the production write_line) becomes a middle line
// as soon as the next run appends, and from then on no run in that journal can
// be undone, including runs written before the tear.
#[test]
fn bug_new2_one_torn_journal_line_blocks_undo_of_every_run() {
    let t = tmp();
    let journal = t.path().join("journal.jsonl");
    let engine = engine();
    let mk = |k: u32| {
        let src = t.path().join(format!("Download{k}"));
        let dest = t.path().join(format!("Sorted{k}"));
        std::fs::create_dir_all(&src).unwrap();
        for i in 0..3 {
            std::fs::write(src.join(format!("doc{k}_{i}.pdf")), b"pdf").unwrap();
        }
        (src, dest)
    };
    // Run 1: normal.
    let (s1, d1) = mk(1);
    let r1 = move_rule(1, &s(&s1), &s(&d1), false, ConflictPolicy::RenameSuffix);
    let (_p, st) = run_rule_with(&engine, &r1, &empty_view(), &journal, 1);
    assert_eq!(st, STATE_DONE);

    // Run 2: the disk "fills" 40 bytes into its first line.
    let (s2, d2) = mk(2);
    let r2 = move_rule(2, &s(&s2), &s(&d2), false, ConflictPolicy::RenameSuffix);
    let len = std::fs::metadata(&journal).unwrap().len();
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let now = SystemTime::now() + Duration::from_secs(1);
    let listing = list_rule_files(&backend, &r2, now, &cx).unwrap();
    let p2 = plan(&r2, &listing, &empty_view(), now).unwrap();
    let mut old: libc::rlimit = unsafe { std::mem::zeroed() };
    unsafe {
        libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
        libc::getrlimit(libc::RLIMIT_FSIZE, &mut old);
        let lim = libc::rlimit { rlim_cur: len + 40, rlim_max: old.rlim_max };
        libc::setrlimit(libc::RLIMIT_FSIZE, &lim);
    }
    let e2 = execute(&engine, &r2, &p2, &journal, 2);
    unsafe {
        libc::setrlimit(libc::RLIMIT_FSIZE, &old);
    }
    eprintln!("run 2 with a full disk: {:?}", e2.as_ref().map(|_| ()).map_err(|e| e.to_string()));
    assert!(e2.is_err());

    // Run 3: space is back; a normal run appends after the torn line.
    let (s3, d3) = mk(3);
    let r3 = move_rule(3, &s(&s3), &s(&d3), false, ConflictPolicy::RenameSuffix);
    let (_p, st) = run_rule_with(&engine, &r3, &empty_view(), &journal, 3);
    assert_eq!(st, STATE_DONE);

    let text = std::fs::read_to_string(&journal).unwrap();
    let bad: Vec<usize> = text
        .lines()
        .enumerate()
        .filter(|(_, l)| serde_json::from_str::<serde_json::Value>(l).is_err())
        .map(|(i, _)| i + 1)
        .collect();
    eprintln!("journal: {} lines, unparsable line numbers {bad:?}", text.lines().count());
    let u1 = undo(&journal, &backend, &cx, 1);
    let u3 = undo(&journal, &backend, &cx, 3);
    eprintln!("undo run 1 -> {:?}", u1.as_ref().map(|r| r.restored).map_err(|e| e.to_string()));
    eprintln!("undo run 3 -> {:?}", u3.as_ref().map(|r| r.restored).map_err(|e| e.to_string()));
    eprintln!("Sorted1 still = {:?}, Download1 = {:?}", names(&d1), names(&s1));
    assert!(u1.is_err() && u3.is_err(), "no run can be undone any more");
}

// NEW-3.  SkipIfIdentical compares content with `same_content(..)?`: an error
// reading the existing destination (EACCES here) fails the WHOLE run instead of
// that one item, so later items are never processed.
#[test]
fn bug_new3_skip_if_identical_read_error_aborts_the_whole_run() {
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("SKIPPED: root ignores the mode bits");
        return;
    }
    let t = tmp();
    let src = t.path().join("Download");
    let dest = t.path().join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("a.jpg"), b"same size AAAA").unwrap();
    std::fs::write(dest.join("a.jpg"), b"same size BBBB").unwrap();
    std::fs::set_permissions(dest.join("a.jpg"), std::fs::Permissions::from_mode(0o000)).unwrap();
    for n in ["b.jpg", "c.jpg"] {
        std::fs::write(src.join(n), b"no conflict").unwrap();
    }
    let journal = t.path().join("j.jsonl");
    let r = move_rule(1, &s(&src), &s(&dest), false, ConflictPolicy::SkipIfIdentical);
    let engine = engine();
    let (_p, st) = run_rule_with(&engine, &r, &DiskDestView, &journal, 1);
    std::fs::set_permissions(dest.join("a.jpg"), std::fs::Permissions::from_mode(0o644)).unwrap();
    eprintln!(
        "run state {st} (DONE={STATE_DONE}, FAILED={STATE_FAILED}); Download = {:?}; Pictures = {:?}",
        names(&src),
        names(&dest)
    );
    assert_eq!(st, STATE_FAILED);
    assert!(src.join("b.jpg").exists() && src.join("c.jpg").exists(), "b and c never sorted");
}

// M2 follow-up.  The tar header now bounds the data (archive stays valid), but a
// file that GREW after its stat is silently cut to the stat size and pack
// reports plain success: no warning, no error.  The wrapper reports the size
// 1000 bytes short, exactly like a file still being written.
#[test]
fn bug_m2_growing_file_is_silently_truncated_in_the_tar() {
    let t = tmp();
    let dir = t.path().join("album");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a_recording.m4a"), vec![b'A'; 10_000]).unwrap();
    std::fs::write(dir.join("c_notes.txt"), b"notes").unwrap();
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
    let r = fs_archive::pack_to(&[(src, bp(&dir))], w.as_mut(), fs_archive::ArchiveFormat::Tar, None, &cx, &mut pctx);
    w.finish().unwrap();
    let mut a = tar::Archive::new(std::fs::File::open(&out).unwrap());
    let mut sizes = Vec::new();
    for e in a.entries().unwrap() {
        let e = e.unwrap();
        sizes.push((String::from_utf8_lossy(&e.path_bytes()).into_owned(), e.size()));
    }
    eprintln!("pack_to -> {r:?}; archive entries {sizes:?}; file on disk is 10000 bytes");
    assert!(r.is_ok());
    assert!(sizes.iter().any(|(n, sz)| n.ends_with("a_recording.m4a") && *sz == 9000));
}

// M3 / two PROCESSES.  The new lock is process-wide only.  Two processes each
// append a 300-file run to the same journal at the same time.  On Linux each
// line is one O_APPEND write(), which the kernel does not interleave, so this
// is expected to stay clean; it measures that rather than assuming it.
#[test]
fn measure_m3_two_processes_share_one_journal() {
    if std::env::var("RV19_CHILD").is_ok() {
        return;
    }
    let t = tmp();
    let journal = t.path().join("journal.jsonl");
    let exe = std::env::current_exe().unwrap();
    let mut kids = Vec::new();
    for k in 0..2u32 {
        let src = t.path().join(format!("src{k}"));
        std::fs::create_dir_all(&src).unwrap();
        for i in 0..300 {
            std::fs::write(src.join(format!("file_with_a_longish_name_{k}_{i:04}.txt")), b"x").unwrap();
        }
        kids.push(
            std::process::Command::new(&exe)
                .args(["child_run_for_m3", "--exact", "--ignored", "--nocapture", "--test-threads=1"])
                .env("RV19_CHILD", "1")
                .env("RV19_SRC", &src)
                .env("RV19_DEST", t.path().join(format!("dest{k}")))
                .env("RV19_JOURNAL", &journal)
                .env("RV19_RUN", format!("{}", 500 + k))
                .spawn()
                .unwrap(),
        );
    }
    for mut c in kids {
        assert!(c.wait().unwrap().success());
    }
    let text = std::fs::read_to_string(&journal).unwrap();
    let bad = text.lines().filter(|l| serde_json::from_str::<serde_json::Value>(l).is_err()).count();
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let u0 = undo(&journal, &backend, &cx, 500).map(|r| r.restored);
    let u1 = undo(&journal, &backend, &cx, 501).map(|r| r.restored);
    eprintln!("two processes: {} lines, unparsable {bad}; undo 500 -> {u0:?}, undo 501 -> {u1:?}", text.lines().count());
}

#[test]
#[ignore]
fn child_run_for_m3() {
    let Ok(src) = std::env::var("RV19_SRC") else { return };
    let dest = std::env::var("RV19_DEST").unwrap();
    let journal = std::path::PathBuf::from(std::env::var("RV19_JOURNAL").unwrap());
    let run: u64 = std::env::var("RV19_RUN").unwrap().parse().unwrap();
    let r = move_rule(run, &src, &dest, false, ConflictPolicy::Skip);
    let engine = engine();
    let (_p, st) = run_rule_with(&engine, &r, &empty_view(), &journal, run);
    assert_eq!(st, STATE_DONE);
}

// H2 follow-up: the intent is now written once, after the runtime rename, so
// the crash branch (intent without done) restores the right file.  Simulated by
// dropping the Done line of a finished run.
#[test]
fn fixed_h2_crash_branch_uses_the_resolved_target() {
    let t = tmp();
    let src = t.path().join("Download");
    let dest = t.path().join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("IMG.jpg"), b"NEW photo").unwrap();
    std::fs::write(dest.join("IMG.jpg"), b"user's OLD photo").unwrap();
    let journal = t.path().join("j.jsonl");
    let r = move_rule(1, &s(&src), &s(&dest), false, ConflictPolicy::RenameSuffix);
    let engine = engine();
    let (_p, st) = run_rule_with(&engine, &r, &empty_view(), &journal, 4);
    assert_eq!(st, STATE_DONE);
    let text = std::fs::read_to_string(&journal).unwrap();
    let kept: String = text.lines().filter(|l| !l.starts_with("{\"Done\"")).map(|l| format!("{l}\n")).collect();
    std::fs::write(&journal, kept).unwrap();
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let rep = undo(&journal, &backend, &OpCtx::new(&token), 4).unwrap();
    eprintln!("intent-only undo: {rep:?}; Download = {:?}; Pictures = {:?}", names(&src), names(&dest));
    assert_eq!(std::fs::read(src.join("IMG.jpg")).unwrap(), b"NEW photo");
    assert_eq!(std::fs::read(dest.join("IMG.jpg")).unwrap(), b"user's OLD photo");
}

// N9 follow-up.  The fix removed suppression entirely.  With a COPY rule the
// source stays, and the watcher reports any mode/mtime change as "changed", so
// a chmod (no content change) makes sort-on-arrival copy the file again.
#[test]
fn bug_watch_copy_rule_copies_again_after_a_chmod() {
    let t = tmp();
    let src = t.path().join("Download");
    let dest = t.path().join("Backup");
    std::fs::create_dir_all(&src).unwrap();
    let mut r = move_rule(1, &s(&src), &s(&dest), false, ConflictPolicy::RenameSuffix);
    r.action = Action::Copy { dest: DestSpec { root: s(&dest), template: String::new(), mirror_source_subdirs: false } };
    r.triggers.on_arrival = Some(ArrivalCfg { quiet_ms: 200, settle_checks: 2 });
    let guard = watch_rule(engine(), r, t.path().join("j.jsonl")).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    std::fs::write(src.join("report.pdf"), b"report").unwrap();
    let wait_for = |p: &std::path::Path, secs: u64| {
        let t0 = std::time::Instant::now();
        while t0.elapsed() < Duration::from_secs(secs) {
            if p.exists() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    };
    assert!(wait_for(&dest.join("report.pdf"), 10));
    std::thread::sleep(Duration::from_millis(500));
    std::fs::set_permissions(src.join("report.pdf"), std::fs::Permissions::from_mode(0o600)).unwrap();
    let again = wait_for(&dest.join("report (1).pdf"), 5);
    drop(guard);
    eprintln!("after chmod 600 of the source (content unchanged): Backup = {:?}", names(&dest));
    assert!(again);
}
