//! NEW findings of review 07.  Every test asserts the BUGGY behaviour: a pass
//! means the defect was reproduced.

mod common;

use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use common::*;
use fs_archive::ExtractConflict;
use fs_backend::{Backend, CancelToken, Create, OpCtx, WriteOpts};
use fs_jobs::Answer;
use fs_local::LocalBackend;
use fs_sort::*;
use fs_types::wire::*;

// N1 (SkipIfIdentical): a destination file that is NOT identical makes the
// engine pick "IMG (1).jpg" at run time, but the journal intent keeps the
// planned name "IMG.jpg".  Undo then moves the USER'S PRE-EXISTING file into the
// source folder and leaves the sorted file where it is.
#[test]
fn n1_undo_moves_the_wrong_file_after_a_runtime_rename_skip_if_identical() {
    let t = tmp();
    let src = t.path().join("Download");
    let dest = t.path().join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("IMG.jpg"), b"NEW photo from Download").unwrap();
    std::fs::write(dest.join("IMG.jpg"), b"user's OLD photo, already in Pictures").unwrap();
    let journal = t.path().join("journal.jsonl");
    let r = move_rule(1, &s(&src), &s(&dest), false, ConflictPolicy::SkipIfIdentical);
    let engine = engine();
    // The production view (DiskDestView, used by watch_rule) sees the file.
    let (p, st) = run_rule_with(&engine, &r, &DiskDestView, &journal, 7);
    assert_eq!(st, STATE_DONE);
    eprintln!("plan dst: {:?}", p.items.iter().map(|i| &i.dst).collect::<Vec<_>>());
    let names: Vec<_> = std::fs::read_dir(&dest).unwrap().map(|e| e.unwrap().file_name()).collect();
    eprintln!("after run, Pictures = {names:?}");
    eprintln!("journal:\n{}", std::fs::read_to_string(&journal).unwrap());

    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let rep = undo(&journal, &backend, &OpCtx::new(&token), 7).unwrap();
    eprintln!("undo report: {rep:?}");
    let back = std::fs::read(src.join("IMG.jpg")).unwrap();
    eprintln!("Download/IMG.jpg after undo = {:?}", String::from_utf8_lossy(&back));
    assert_eq!(back, b"user's OLD photo, already in Pictures", "undo moved the wrong file");
    assert!(!dest.join("IMG.jpg").exists());
    assert_eq!(std::fs::read(dest.join("IMG (1).jpg")).unwrap(), b"NEW photo from Download");
}

// N1b: same root cause with RenameSuffix and a destination file that appears
// between plan and execute (or any stale DestView).
#[test]
fn n1b_undo_moves_the_wrong_file_rename_suffix_stale_view() {
    let t = tmp();
    let src = t.path().join("Download");
    let dest = t.path().join("Docs");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("report.pdf"), b"sorted report").unwrap();
    std::fs::write(dest.join("report.pdf"), b"OTHER report the user keeps here").unwrap();
    let journal = t.path().join("journal.jsonl");
    let r = move_rule(1, &s(&src), &s(&dest), false, ConflictPolicy::RenameSuffix);
    let engine = engine();
    let (_p, st) = run_rule_with(&engine, &r, &empty_view(), &journal, 9);
    assert_eq!(st, STATE_DONE);
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let rep = undo(&journal, &backend, &OpCtx::new(&token), 9).unwrap();
    eprintln!("undo report: {rep:?}");
    assert_eq!(std::fs::read(src.join("report.pdf")).unwrap(), b"OTHER report the user keeps here");
}

// N2: SkipIfIdentical never skips a real duplicate on local storage: the check
// requires the destination's (dev, ino) to equal the source's, i.e. the SAME
// inode.  A byte-identical copy with the same size and mtime gets "(1)".
#[test]
fn n2_skip_if_identical_duplicates_an_identical_file() {
    let t = tmp();
    let src = t.path().join("Download");
    let dest = t.path().join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    let when = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for d in [&src, &dest] {
        std::fs::write(d.join("IMG.jpg"), b"identical bytes").unwrap();
        set_mtime(&d.join("IMG.jpg"), when);
    }
    let journal = t.path().join("journal.jsonl");
    let r = move_rule(1, &s(&src), &s(&dest), false, ConflictPolicy::SkipIfIdentical);
    let engine = engine();
    let (_p, st) = run_rule_with(&engine, &r, &DiskDestView, &journal, 1);
    assert_eq!(st, STATE_DONE);
    let mut names: Vec<_> = std::fs::read_dir(&dest).unwrap().map(|e| e.unwrap().file_name()).collect();
    names.sort();
    eprintln!("Pictures after a SkipIfIdentical run: {names:?}");
    assert!(dest.join("IMG (1).jpg").exists(), "identical file was duplicated, not skipped");
    assert!(!src.join("IMG.jpg").exists());
}

// N3: two runs that share one journal (manual run + sort-on-arrival of the same
// rule) write their lines with many small unbuffered write() calls each, so
// lines interleave; undo silently skips unparsable lines.
#[test]
fn n3_concurrent_runs_corrupt_a_shared_journal() {
    let t = tmp();
    let journal = t.path().join("journal.jsonl");
    let engine = fs_jobs::JobEngine::new(Arc::new(local_registry()), 2);
    let mut rules = Vec::new();
    for k in 0..2u64 {
        let src = t.path().join(format!("src{k}"));
        let dest = t.path().join(format!("dest{k}"));
        std::fs::create_dir_all(&src).unwrap();
        for i in 0..400 {
            std::fs::write(src.join(format!("file_with_a_longish_name_{k}_{i:04}.txt")), b"x").unwrap();
        }
        rules.push(move_rule(k + 1, &s(&src), &s(&dest), false, ConflictPolicy::Skip));
    }
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let now = SystemTime::now() + Duration::from_secs(1);
    let plans: Vec<_> = rules
        .iter()
        .map(|r| plan(r, &list_rule_files(&backend, r, now, &cx).unwrap(), &empty_view(), now).unwrap())
        .collect();
    let ids: Vec<_> = rules
        .iter()
        .zip(&plans)
        .enumerate()
        .map(|(k, (r, p))| execute(&engine, r, p, &journal, 100 + k as u64).unwrap())
        .collect();
    for id in &ids {
        assert_eq!(wait(&engine, *id), STATE_DONE);
    }
    let text = std::fs::read_to_string(&journal).unwrap();
    let total = text.lines().count();
    let bad = text
        .lines()
        .filter(|l| serde_json::from_str::<serde_json::Value>(l).is_err())
        .count();
    eprintln!("journal lines {total}, unparsable {bad}");
    let rep = undo(&journal, &backend, &cx, 100).unwrap();
    eprintln!("undo of run 100 (400 moved files): {rep:?}");
    assert!(bad > 0, "no interleaving observed this time");
}

// N4: tar pack writes the header size from stat() and then copies the file to
// EOF.  A file that grows (or shrinks) between the two corrupts every later
// entry; pack still reports success.  The wrapper backend simulates "grew by
// 1000 bytes after stat" deterministically.
#[test]
fn n4_tar_pack_of_a_changing_file_silently_corrupts_the_archive() {
    let t = tmp();
    let dir = t.path().join("album");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a_recording.m4a"), vec![b'A'; 10_000]).unwrap();
    std::fs::write(dir.join("b_photo.jpg"), vec![b'B'; 3000]).unwrap();
    std::fs::write(dir.join("c_notes.txt"), b"notes").unwrap();
    let rb = Arc::new(Remoteish::new());
    rb.faults.lock().unwrap().stat_size_minus.insert(b"a_recording.m4a".to_vec(), 1000);
    let src: Arc<dyn Backend> = rb;
    let out = t.path().join("album.tar");
    let local = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut w = local
        .open_write(&bp(&out), WriteOpts { create: Create::Exclusive, truncate: true, append: false, mode: None }, &cx)
        .unwrap();
    let mut control = || Ok(());
    let mut progress = |_d: u64| {};
    let mut pctx = fs_archive::PackCtx { control: &mut control, progress: &mut progress };
    let r = fs_archive::pack_to(&[(src, bp(&dir))], w.as_mut(), fs_archive::ArchiveFormat::Tar, None, &cx, &mut pctx);
    w.finish().unwrap();
    eprintln!("pack_to result: {r:?}");
    assert!(r.is_ok(), "pack reported success");
    let mut a = tar::Archive::new(std::fs::File::open(&out).unwrap());
    let mut seen = Vec::new();
    let mut err = None;
    match a.entries() {
        Ok(es) => {
            for e in es {
                match e {
                    Ok(e) => seen.push(String::from_utf8_lossy(&e.path_bytes()).into_owned()),
                    Err(x) => {
                        err = Some(x.to_string());
                        break;
                    }
                }
            }
        }
        Err(x) => err = Some(x.to_string()),
    }
    eprintln!("entries readable from the packed tar: {seen:?}, error: {err:?}");
    assert!(!seen.iter().any(|n| n.ends_with("c_notes.txt")) || err.is_some());
}

// N5: a multi-member .gz (bgzip, pigz -i, `cat a.gz b.gz`) is extracted as its
// first member only; the job succeeds and the rest of the data is silently
// missing.  flate2::read::GzDecoder stops after one member.
#[test]
fn n5_multi_member_gz_extracts_only_the_first_member() {
    let t = tmp();
    let gz = t.path().join("log.txt.gz");
    let mut bytes = Vec::new();
    for part in [&b"first member\n"[..], &b"second member\n"[..]] {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(part).unwrap();
        bytes.extend(e.finish().unwrap());
    }
    std::fs::write(&gz, &bytes).unwrap();
    let out = t.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let (r, _) = extract_local(&gz, &out, ExtractConflict::Skip);
    eprintln!("extract: {r:?}");
    let got = std::fs::read(out.join("log.txt")).unwrap();
    eprintln!("extracted {:?}", String::from_utf8_lossy(&got));
    assert!(r.is_ok());
    assert_eq!(got, b"first member\n", "second member silently dropped");
}

// N7: safe_link_target() is lexical per link.  Two archive symlinks chain:
// "sub/b -> .." (judged one level down: fine) and "a -> sub/b/.." (judged as
// staying inside: fine).  Resolved, "a" points at the extraction target's
// PARENT.  Nothing in this extraction writes through it (symlinks come last and
// components are O_NOFOLLOW), but the user now has an escaping link inside the
// extracted folder.
#[test]
fn n7_two_archive_symlinks_chain_to_outside_the_target() {
    let t = tmp();
    let arch = t.path().join("chain.tar");
    tar_with(&arch, &[("sub/", None, b""), ("sub/b", Some(".."), b""), ("a", Some("sub/b/.."), b"")]);
    let target = t.path().join("box").join("out");
    std::fs::create_dir_all(&target).unwrap();
    let (r, _) = extract_local(&arch, &target, ExtractConflict::Skip);
    eprintln!("extract: {r:?}");
    let real = std::fs::canonicalize(target.join("a")).unwrap();
    eprintln!("out/a resolves to {}", real.display());
    assert_eq!(real, std::fs::canonicalize(t.path().join("box")).unwrap());
}

// N8a: remote extraction never creates parent directories; a zip without
// explicit directory entries (very common) fails on SMB/SFTP.
#[test]
fn n8a_remote_extract_of_a_nested_file_without_dir_entries_fails() {
    let t = tmp();
    let arch = t.path().join("nested.zip");
    zip_with(&arch, &[("photos/2024/a.jpg", None, b"jpeg")]);
    let out = t.path().join("share");
    std::fs::create_dir_all(&out).unwrap();
    let remote = Remoteish::new();
    let (r, _) = extract_with(&arch, &remote, &out, ExtractConflict::Skip);
    eprintln!("remote extract: {r:?}");
    assert!(r.is_err());
    let (r2, _) = extract_local(&arch, &out, ExtractConflict::Skip);
    eprintln!("local extract of the same archive: {r2:?}");
    assert!(r2.is_ok());
}

// N8b: remote Replace truncates the existing file IN PLACE (Create::IfMissing +
// truncate, no temp).  A connection drop during the write leaves a partial file
// where the user's file was; the old content is gone.  The local path keeps the
// original (temp + rename).
#[test]
fn n8b_remote_replace_destroys_the_old_file_when_the_write_fails() {
    let t = tmp();
    let arch = t.path().join("a.zip");
    zip_with(&arch, &[("thesis.docx", None, &vec![b'N'; 200_000])]);
    let out = t.path().join("share");
    std::fs::create_dir_all(&out).unwrap();
    let original = b"THE ONLY COPY OF MY THESIS".repeat(100);
    std::fs::write(out.join("thesis.docx"), &original).unwrap();

    let remote = Remoteish::new();
    remote.faults.lock().unwrap().fail_write_after.insert(b"thesis.docx".to_vec(), 65536);
    let (r, asked) = extract_with(&arch, &remote, &out, ExtractConflict::Replace);
    let now = std::fs::read(out.join("thesis.docx")).ok();
    eprintln!(
        "remote: result {r:?}, asked {asked}, thesis.docx now {:?} bytes, original intact: {}",
        now.as_ref().map(|v| v.len()),
        now.as_deref() == Some(&original[..])
    );
    assert!(r.is_err());
    assert_ne!(now.as_deref(), Some(&original[..]), "remote replace destroyed the original");
}

// N8c: the remote path checks ancestors for symlinks only before FILE writes.
// Directory entries go through plain mkdir, which follows a pre-existing
// symlink on the server.
#[test]
fn n8c_remote_extract_mkdir_follows_a_preexisting_symlink() {
    let t = tmp();
    let outside = t.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let out = t.path().join("share");
    std::fs::create_dir_all(&out).unwrap();
    std::os::unix::fs::symlink(&outside, out.join("x")).unwrap();
    let arch = t.path().join("d.zip");
    zip_with(&arch, &[("x/evil/", None, b""), ("x/evil/deeper/", None, b"")]);
    let remote = Remoteish::new();
    let (r, _) = extract_with(&arch, &remote, &out, ExtractConflict::Skip);
    eprintln!("remote extract: {r:?}; outside/evil exists: {}", outside.join("evil").exists());
    assert!(outside.join("evil/deeper").is_dir(), "directories created through the symlink");
}

// N8d: remote extraction leaves a partial file behind when the archive read
// fails mid-entry (corrupt data / cancel): no cleanup on that path.
#[test]
fn n8d_remote_extract_leaves_a_partial_file_on_a_read_error() {
    let t = tmp();
    let arch = t.path().join("bad.zip");
    zip_with(&arch, &[("big.bin", None, &vec![0x5Au8; 300_000])]);
    // Corrupt the CRC in the central directory and the local header: the data
    // streams fully, then the CRC check fails at EOF.
    let mut raw = std::fs::read(&arch).unwrap();
    for i in 0..raw.len() - 4 {
        if raw[i..i + 4] == [0x50, 0x4b, 0x01, 0x02] {
            raw[i + 16] ^= 0xff;
        }
        if raw[i..i + 4] == [0x50, 0x4b, 0x03, 0x04] {
            raw[i + 14] ^= 0xff;
        }
    }
    std::fs::write(&arch, &raw).unwrap();
    let out = t.path().join("share");
    std::fs::create_dir_all(&out).unwrap();
    let remote = Remoteish::new();
    let (r, _) = extract_with(&arch, &remote, &out, ExtractConflict::Skip);
    let left = std::fs::metadata(out.join("big.bin")).map(|m| m.len()).ok();
    eprintln!("remote: {r:?}, leftover big.bin = {left:?}");
    let out2 = t.path().join("local");
    std::fs::create_dir_all(&out2).unwrap();
    let (r2, _) = extract_local(&arch, &out2, ExtractConflict::Skip);
    eprintln!("local: {r2:?}, leftover = {:?}", std::fs::metadata(out2.join("big.bin")).map(|m| m.len()).ok());
    assert!(r.is_err());
    assert!(left.is_some(), "partial file left on the remote path");
}

// N9: watch_rule suppresses every path it has sorted, forever.  A second file
// with the same name (the same download again, "report.pdf") is never sorted.
#[test]
fn n9_watch_rule_never_sorts_the_same_name_twice() {
    let t = tmp();
    let src = t.path().join("Download");
    let dest = t.path().join("Sorted");
    std::fs::create_dir_all(&src).unwrap();
    let mut r = move_rule(1, &s(&src), &s(&dest), false, ConflictPolicy::RenameSuffix);
    r.triggers.on_arrival = Some(ArrivalCfg { quiet_ms: 200, settle_checks: 2 });
    let engine = engine();
    let journal = t.path().join("j.jsonl");
    let guard = watch_rule(engine, r, journal).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    std::fs::write(src.join("report.pdf"), b"first").unwrap();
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
    assert!(wait_for(&dest.join("report.pdf"), 10), "first arrival sorted");
    std::thread::sleep(Duration::from_millis(300));
    std::fs::write(src.join("report.pdf"), b"second").unwrap();
    let second = wait_for(&dest.join("report(1).pdf"), 5) || wait_for(&dest.join("report (1).pdf"), 1);
    eprintln!("second arrival sorted: {second}; still in Download: {}", src.join("report.pdf").exists());
    drop(guard);
    assert!(!second && src.join("report.pdf").exists());
}

// N10: extraction conflict question: "Rename" is accepted but the typed name is
// ignored (auto " (1)" suffix instead), and the question carries no stat of the
// existing file (dst = None), so the UI cannot show "existing: 3 MB, 2024-05-01".
#[test]
fn n10_extract_rename_answer_ignores_the_typed_name() {
    let t = tmp();
    let target = t.path().join("Download");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("photo.jpg"), b"ORIGINAL").unwrap();
    let arch = t.path().join("a.tar");
    tar_with(&arch, &[("photo.jpg", None, b"from archive")]);
    let engine = engine();
    let id = submit_extract(&engine, &arch, &target);
    let qid = wait_question(&engine, id, 10).expect("a conflict question");
    engine.answer(id, qid, Answer::Rename { name: b"mine.jpg".to_vec() }).unwrap();
    assert_eq!(wait(&engine, id), STATE_DONE);
    let mut names: Vec<_> = std::fs::read_dir(&target).unwrap().map(|e| e.unwrap().file_name()).collect();
    names.sort();
    eprintln!("after Rename{{mine.jpg}}: {names:?}");
    assert!(!target.join("mine.jpg").exists());
}

// N11: "Skip all" on an unsafe-name question does not stop the next unsafe
// entry from asking again (skip_all_errors is set but never consulted there).
#[test]
fn n11_skip_all_for_unsafe_names_keeps_asking() {
    let t = tmp();
    let arch = t.path().join("bad.zip");
    zip_with(&arch, &[("../x1", None, b"1"), ("../x2", None, b"2"), ("../x3", None, b"3"), ("ok.txt", None, b"ok")]);
    let target = t.path().join("out");
    std::fs::create_dir_all(&target).unwrap();
    let engine = engine();
    let id = submit_extract(&engine, &arch, &target);
    let mut questions = 0;
    while let Some(qid) = wait_question(&engine, id, 5) {
        questions += 1;
        engine.answer(id, qid, Answer::Skip { all: true }).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        if questions > 10 {
            break;
        }
    }
    assert_eq!(wait(&engine, id), STATE_DONE);
    eprintln!("questions asked after answering Skip-all: {questions}");
    assert!(questions >= 3);
}
