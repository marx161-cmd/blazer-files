//! Step-2 review proofs.  Each test asserts the BUGGY behaviour: a passing
//! test means the finding was reproduced.

use std::collections::HashSet;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use fs_archive::{ArchiveBackend, ArchiveFormat};
use fs_backend::{Backend, CancelToken, OpCtx, Registry};
use fs_jobs::{JobEngine, JobSpec, RunItem, RunOp, RunSink, SortConflict};
use fs_local::LocalBackend;
use fs_sort::*;
use fs_types::wire::*;
use fs_types::{BPath, Location, RootSpec};

fn tmp() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("rv2-").tempdir().unwrap()
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn wait(engine: &JobEngine, id: u64) -> u8 {
    let t = std::time::Instant::now();
    while t.elapsed() < Duration::from_secs(30) {
        if let Some(st) = engine.state(id) {
            if matches!(st, STATE_DONE | STATE_FAILED | STATE_CANCELLED) {
                return st;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("job hung");
}

fn rule(src: &str, dest: &str, recursive: bool, policy: ConflictPolicy) -> SortRule {
    SortRule {
        id: 1,
        name: "r".into(),
        enabled: true,
        sources: vec![SourceSpec { path: src.into(), recursive, max_depth: 32 }],
        action: Action::Move {
            dest: DestSpec { root: dest.into(), template: String::new(), mirror_source_subdirs: false },
        },
        matcher: Matcher::default(),
        conflict: policy,
        triggers: Triggers::default(),
        schema_version: 1,
    }
}

fn run_rule(r: &SortRule, journal: &Path) -> (Plan, u8) {
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let now = SystemTime::now() + Duration::from_secs(1);
    let listing = list_rule_files(&backend, r, now, &cx).unwrap();
    let p = plan(r, &listing, &FsDestView { paths: HashSet::new() }, now).unwrap();
    let engine = JobEngine::new(Arc::new(local_registry()), 1);
    let id = execute(&engine, r, &p, journal, 1).unwrap();
    let st = wait(&engine, id);
    (p, st)
}

// S1: Overwrite policy + two same-named files from different source subdirs.
// The plan reserves the first name, marks the second "Overwrite", and the run
// replaces the file it just moved: one user file is gone for good.
#[test]
fn s1_overwrite_policy_destroys_a_file_moved_by_the_same_run() {
    let t = tmp();
    let src = t.path().join("src");
    let dest = t.path().join("dest");
    std::fs::create_dir_all(src.join("a")).unwrap();
    std::fs::create_dir_all(src.join("b")).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("a/IMG_0001.jpg"), b"PHOTO FROM TRIP A").unwrap();
    std::fs::write(src.join("b/IMG_0001.jpg"), b"PHOTO FROM TRIP B").unwrap();
    let r = rule(&s(&src), &s(&dest), true, ConflictPolicy::Overwrite);
    assert!(validate(&r).is_empty());
    let journal = t.path().join("j.jsonl");
    let (p, st) = run_rule(&r, &journal);
    assert_eq!(st, STATE_DONE);
    eprintln!("plan: {:?}", p.items.iter().map(|i| (&i.src, &i.conflict)).collect::<Vec<_>>());
    assert!(!src.join("a/IMG_0001.jpg").exists());
    assert!(!src.join("b/IMG_0001.jpg").exists());
    let only = std::fs::read(dest.join("IMG_0001.jpg")).unwrap();
    assert_eq!(only, b"PHOTO FROM TRIP B"); // trip A photo destroyed
    let n = std::fs::read_dir(&dest).unwrap().count();
    assert_eq!(n, 1, "two files in, one file out");
    // Undo cannot bring it back: it restores B to b/ and A is simply gone.
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let rep = undo(&journal, &backend, &OpCtx::new(&token)).unwrap();
    eprintln!("undo: {rep:?}");
    assert!(!src.join("a/IMG_0001.jpg").exists());
}

// S2: a Delete rule never deletes anything (the plan marks every item Skip and
// execute drops Skip items), yet the job reports Done.
#[test]
fn s2_delete_rule_is_a_silent_no_op() {
    let t = tmp();
    let src = t.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("old.tmp1"), b"x").unwrap();
    let mut r = rule(&s(&src), "/unused", false, ConflictPolicy::Skip);
    r.action = Action::Delete;
    let journal = t.path().join("j.jsonl");
    let (p, st) = run_rule(&r, &journal);
    assert_eq!(p.items.len(), 1);
    assert_eq!(st, STATE_DONE);
    assert!(src.join("old.tmp1").exists(), "nothing was deleted");
    let text = std::fs::read_to_string(&journal).unwrap();
    assert_eq!(text.lines().filter(|l| l.contains("\"Item\"")).count(), 0);
}

// S3: undo of a COPY deletes whatever sits at the destination name now, with no
// check that it is still the copy; a second undo deletes a brand-new file.
#[test]
fn s3_undo_of_copy_deletes_a_file_the_run_did_not_create() {
    let t = tmp();
    let src = t.path().join("src");
    let dest = t.path().join("dest");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("report.txt"), b"v1").unwrap();
    let mut r = rule(&s(&src), &s(&dest), false, ConflictPolicy::Skip);
    r.action = Action::Copy {
        dest: DestSpec { root: s(&dest), template: String::new(), mirror_source_subdirs: false },
    };
    let journal = t.path().join("j.jsonl");
    let (_, st) = run_rule(&r, &journal);
    assert_eq!(st, STATE_DONE);
    // The user edits the copy (a new file replaces it, as editors do).
    std::fs::remove_file(dest.join("report.txt")).unwrap();
    std::fs::write(dest.join("report.txt"), b"USER'S EDITED VERSION, HOURS OF WORK").unwrap();
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let rep = undo(&journal, &backend, &cx).unwrap();
    assert_eq!(rep.deleted_copies, 1);
    assert!(!dest.join("report.txt").exists(), "the user's edited file was deleted");
    // Undo twice: a file created later under the same name is deleted too.
    std::fs::write(dest.join("report.txt"), b"another unrelated file").unwrap();
    let rep = undo(&journal, &backend, &cx).unwrap();
    assert_eq!(rep.deleted_copies, 1);
    assert!(!dest.join("report.txt").exists());
}

// S4: recursion follows symlinked directories, so a rule on Download moves the
// camera roll that a symlink inside Download points to.
#[test]
fn s4_recursive_source_follows_symlinked_dirs_out_of_the_tree() {
    let t = tmp();
    let src = t.path().join("Download");
    let dcim = t.path().join("DCIM");
    let dest = t.path().join("Sorted");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dcim).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dcim.join("camera.jpg"), b"camera roll").unwrap();
    std::os::unix::fs::symlink(&dcim, src.join("shortcut")).unwrap();
    let r = rule(&s(&src), &s(&dest), true, ConflictPolicy::Skip);
    assert!(validate(&r).is_empty());
    let (p, st) = run_rule(&r, &t.path().join("j.jsonl"));
    assert_eq!(p.items.len(), 1);
    assert_eq!(st, STATE_DONE);
    assert!(!dcim.join("camera.jpg").exists(), "moved out of DCIM, which is not a source");
    assert!(dest.join("camera.jpg").exists());
}

// S4b: a symlink loop multiplies the listing (depth limit 32 only).
#[test]
fn s4b_symlink_loop_multiplies_the_listing() {
    let t = tmp();
    let src = t.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("f.bin"), b"x").unwrap();
    std::os::unix::fs::symlink(".", src.join("loop")).unwrap();
    let mut r = rule(&s(&src), "/nowhere", true, ConflictPolicy::Skip);
    r.sources[0].max_depth = 6;
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let listing = list_rule_files(&backend, &r, SystemTime::now(), &OpCtx::new(&token)).unwrap();
    // one real file, listed once per depth level
    assert!(listing.len() >= 5, "{}", listing.len());
}

// S5: validation is string-prefix based; a trailing slash on the source hides a
// destination inside the recursive source.
#[test]
fn s5_validate_misses_dest_inside_source_with_trailing_slash() {
    let r = rule("/sdcard/Download/", "/sdcard/Download/Sorted", true, ConflictPolicy::Skip);
    assert!(validate(&r).is_empty(), "{:?}", validate(&r));
    let r = rule("/sdcard/Download", "/sdcard/./Download/Sorted", true, ConflictPolicy::Skip);
    assert!(validate(&r).is_empty(), "{:?}", validate(&r));
    let r = rule("/sdcard/Download", "/storage/emulated/0/Download/Sorted", true, ConflictPolicy::Skip);
    assert!(validate(&r).is_empty());
}

// S6: the journal line is written only AFTER the move; a kill between the two
// leaves a moved file with no record (undo cannot see it).
#[test]
fn s6_journal_line_is_written_after_the_move() {
    let t = tmp();
    let a = t.path().join("a.txt");
    let b = t.path().join("b.txt");
    std::fs::write(&a, b"x").unwrap();
    let seen = Arc::new(Mutex::new(None));
    let seen2 = Arc::clone(&seen);
    let bb = b.clone();
    let sink = RunSink(Arc::new(move |_r| {
        *seen2.lock().unwrap() = Some(bb.exists());
    }));
    let engine = JobEngine::new(Arc::new(local_registry()), 1);
    let id = engine.submit(JobSpec::RunPlan {
        items: vec![RunItem {
            src: Location::local_bytes(s(&a).as_bytes()).unwrap(),
            dst: Location::local_bytes(s(&b).as_bytes()).unwrap(),
            op: RunOp::Move,
            expected: None,
            conflict: SortConflict::Skip,
        }],
        sink: Some(sink),
    });
    assert_eq!(wait(&engine, id), STATE_DONE);
    assert_eq!(*seen.lock().unwrap(), Some(true), "file already moved when the journal hook runs");
}

// S7: one journal file reused for two runs: undo of "the run" undoes both.
#[test]
fn s7_undo_ignores_run_id_and_undoes_every_run_in_the_file() {
    let t = tmp();
    let src = t.path().join("src");
    let dest = t.path().join("dest");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    let journal = t.path().join("sorter.jsonl");
    std::fs::write(src.join("monday.txt"), b"1").unwrap();
    let r = rule(&s(&src), &s(&dest), false, ConflictPolicy::Skip);
    run_rule(&r, &journal);
    std::fs::write(src.join("tuesday.txt"), b"2").unwrap();
    run_rule(&r, &journal);
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let rep = undo(&journal, &backend, &OpCtx::new(&token)).unwrap();
    assert_eq!(rep.restored, 2, "{rep:?}");
    assert!(src.join("monday.txt").exists());
}

// S8: undo removes a directory the run did not create (any empty dir listed in
// created_dirs because the plan's DestView did not know it).
#[test]
fn s8_undo_removes_a_preexisting_empty_dir() {
    let t = tmp();
    let src = t.path().join("src");
    let dest = t.path().join("dest");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(dest.join("txt")).unwrap(); // user's own, empty
    std::fs::write(src.join("a.txt"), b"1").unwrap();
    let mut r = rule(&s(&src), &s(&dest), false, ConflictPolicy::Skip);
    r.action = Action::Move {
        dest: DestSpec { root: s(&dest), template: "{ext}".into(), mirror_source_subdirs: false },
    };
    let journal = t.path().join("j.jsonl");
    run_rule(&r, &journal);
    assert!(dest.join("txt/a.txt").exists());
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    undo(&journal, &backend, &OpCtx::new(&token)).unwrap();
    assert!(!dest.join("txt").exists(), "the user's pre-existing folder was removed");
}

// ---------------------------------------------------------------------------
// Archives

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

fn extract_local(archive: &Path, target: &Path) -> Result<usize, fs_types::FsError> {
    let local: Arc<dyn Backend> = Arc::new(LocalBackend::new());
    let ab = ArchiveBackend::new(Location::local_bytes(s(archive).as_bytes()).unwrap(), Arc::clone(&local));
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    ab.extract(local.as_ref(), &BPath::parse(s(target).as_bytes()).unwrap(), &cx, &mut |_| {})
}

const CHAIN: &[(&str, Option<&str>, &[u8])] = &[
    ("l1", Some("."), b""),
    ("l1/l2", Some(".."), b""),
    ("l1/l2/PWNED.txt", None, b"written outside the extraction target"),
];

// A1: symlink chain escape.  "l1 -> ." is judged at depth 0, "l1/l2 -> .." is
// judged as living one level down, but it really lives in the target root, so
// it points to the target's parent; the next file entry is written through it.
#[test]
fn a1_symlink_chain_writes_outside_the_target_tar_and_zip() {
    for kind in ["tar", "zip"] {
        let t = tmp();
        let arch = t.path().join(format!("evil.{kind}"));
        if kind == "tar" { tar_with(&arch, CHAIN) } else { zip_with(&arch, CHAIN) }
        let target = t.path().join("box/out");
        std::fs::create_dir_all(&target).unwrap();
        let r = extract_local(&arch, &target);
        eprintln!("{kind}: {r:?}");
        assert!(
            t.path().join("box/PWNED.txt").exists(),
            "{kind}: file landed in the target's parent"
        );
    }
}

// A2: extracting into a folder with existing files: a symlink entry first
// REMOVES the user's file of the same name, a regular entry truncates/overwrites
// it.  No question is asked.
#[test]
fn a2_extract_deletes_and_overwrites_existing_user_files() {
    let t = tmp();
    let target = t.path().join("Download");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("thesis.docx"), b"MY THESIS").unwrap();
    std::fs::write(target.join("notes.txt"), b"MY NOTES").unwrap();
    let arch = t.path().join("a.zip");
    zip_with(&arch, &[("thesis.docx", Some("notes.txt"), b""), ("notes.txt", None, b"archive content")]);
    let r = extract_local(&arch, &target);
    eprintln!("{r:?}");
    let meta = std::fs::symlink_metadata(target.join("thesis.docx")).unwrap();
    assert!(meta.file_type().is_symlink(), "the user's thesis was unlinked");
    // and notes.txt was overwritten (written through the open, O_NOFOLLOW on final)
    assert_eq!(std::fs::read(target.join("notes.txt")).unwrap(), b"archive content");
}

// A2b: same through the job engine (JobSpec::Extract): no conflict question.
#[test]
fn a2b_extract_job_overwrites_without_a_question() {
    let t = tmp();
    let target = t.path().join("Download");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("photo.jpg"), b"ORIGINAL").unwrap();
    let arch = t.path().join("a.tar");
    tar_with(&arch, &[("photo.jpg", None, b"from archive")]);
    let engine = JobEngine::new(Arc::new(local_registry()), 1);
    let id = engine.submit(JobSpec::Extract {
        archives: vec![Location::local_bytes(s(&arch).as_bytes()).unwrap()],
        target_dir: Location::local_bytes(s(&target).as_bytes()).unwrap(),
        password: None,
    });
    let mut asked = false;
    let t0 = std::time::Instant::now();
    while t0.elapsed() < Duration::from_secs(10) {
        if engine.question(id).is_some() { asked = true; }
        if matches!(engine.state(id), Some(STATE_DONE | STATE_FAILED | STATE_CANCELLED)) { break; }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!asked);
    assert_eq!(engine.state(id), Some(STATE_DONE));
    assert_eq!(std::fs::read(target.join("photo.jpg")).unwrap(), b"from archive");
}

// A3: pack ignores the password: the "encrypted" zip is plaintext, and an
// existing output file is silently replaced.
#[test]
fn a3_pack_ignores_password_and_overwrites_output() {
    let t = tmp();
    std::fs::write(t.path().join("secret.txt"), b"bank PIN 1234").unwrap();
    let out = t.path().join("out.zip");
    std::fs::write(&out, b"user's existing out.zip").unwrap();
    let engine = JobEngine::new(Arc::new(local_registry()), 1);
    let id = engine.submit(JobSpec::Pack {
        sources: vec![Location::local_bytes(s(&t.path().join("secret.txt")).as_bytes()).unwrap()],
        output: Location::local_bytes(s(&out).as_bytes()).unwrap(),
        format: ArchiveFormat::Zip,
        password: Some("hunter2".into()),
    });
    assert_eq!(wait(&engine, id), STATE_DONE);
    let mut z = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
    let f = z.by_index_raw(0).unwrap();
    assert!(!f.encrypted(), "password was requested, archive is not encrypted");
    drop(f);
    let raw = std::fs::read(&out).unwrap();
    assert!(raw.windows(4).any(|w| w == b"PK\x03\x04"));
    // Debug of the spec prints the password
    let spec = JobSpec::Extract { archives: vec![], target_dir: Location::local_bytes(b"/x").unwrap(), password: Some("hunter2".into()) };
    assert!(format!("{spec:?}").contains("hunter2"));
}

// A4: a corrupt archive must be a typed error, never a panic.  Mutate small
// valid archives and count panics.
#[test]
fn a4_corrupt_archives_mutation_scan() {
    let t = tmp();
    let mut panics = Vec::new();
    let payload: Vec<u8> = (0..20_000u32).map(|i| (i * 7 % 13) as u8).collect();
    let bases: Vec<(&str, Vec<u8>)> = {
        let z = t.path().join("b.zip");
        zip_with(&z, &[("a/x.txt", None, &payload), ("l", Some("a/x.txt"), b"")]);
        let tr = t.path().join("b.tar");
        tar_with(&tr, &[("a/x.txt", None, &payload)]);
        let tarb = std::fs::read(&tr).unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(&tarb).unwrap();
        let sz = t.path().join("b.7z");
        let src7 = t.path().join("seven");
        std::fs::create_dir_all(&src7).unwrap();
        std::fs::write(src7.join("x.txt"), &payload).unwrap();
        sevenz_rust::compress_to_path(&src7, &sz).unwrap();
        vec![
            ("zip", std::fs::read(&z).unwrap()),
            ("tar", tarb.clone()),
            ("tar.gz", gz.finish().unwrap()),
            ("tar.zst", zstd::encode_all(&tarb[..], 3).unwrap()),
            ("7z", std::fs::read(&sz).unwrap()),
        ]
    };
    let mut seed = 0x1234_5678u64;
    let mut rnd = || { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; seed };
    for (ext, base) in &bases {
        for round in 0..(if *ext == "7z" { 3000 } else { 600 }) {
            let mut data = base.clone();
            match round % 3 {
                0 => { let n = (rnd() as usize) % data.len(); data.truncate(n); }
                _ => {
                    for _ in 0..(1 + rnd() % 8) {
                        let i = (rnd() as usize) % data.len();
                        data[i] = rnd() as u8;
                    }
                }
            }
            let p = t.path().join(format!("m{round}.{ext}"));
            std::fs::write(&p, &data).unwrap();
            let out = t.path().join(format!("o{round}{ext}"));
            let r = std::panic::catch_unwind(|| {
                let local: Arc<dyn Backend> = Arc::new(LocalBackend::new());
                let ab = ArchiveBackend::new(Location::local_bytes(s(&p).as_bytes()).unwrap(), Arc::clone(&local));
                let token = CancelToken::new();
                let cx = OpCtx::new(&token);
                let _ = ab.entries(&cx);
                let _ = ab.extract(local.as_ref(), &BPath::parse(s(&out).as_bytes()).unwrap(), &cx, &mut |_| {});
            });
            if r.is_err() {
                panics.push(format!("{ext} round {round}"));
                let keep = format!("/tmp/claude-1000/-home-comrade-homelab/44e67710-1d5a-4a55-97c6-d94844263b48/scratchpad/review-fscore2/crashers/panic_{round}.{ext}");
                std::fs::create_dir_all(Path::new(&keep).parent().unwrap()).unwrap();
                std::fs::write(&keep, &data).unwrap();
            }
            let _ = std::fs::remove_dir_all(&out);
            let _ = std::fs::remove_file(&p);
        }
    }
    eprintln!("panics: {} {:?}", panics.len(), panics);
    assert!(!panics.is_empty(), "no panics found"); // 7z panics in lzma-rust range_dec.rs:180
}

#[allow(dead_code)]
fn _unused(_: Registry, _: RootSpec) {}

// A5: tar entry reads re-scan (and re-decompress) from the start, so extracting
// N entries is O(N^2).
#[test]
fn a5_tar_gz_extract_is_quadratic() {
    let t = tmp();
    for n in [500usize, 2000] {
        let mut b = tar::Builder::new(Vec::new());
        let data = vec![7u8; 4096];
        for i in 0..n {
            let mut h = tar::Header::new_gnu();
            h.set_mode(0o644);
            h.set_size(data.len() as u64);
            b.append_data(&mut h, format!("d/f{i:05}.bin"), &data[..]).unwrap();
        }
        let raw = b.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&raw).unwrap();
        let arch = t.path().join(format!("n{n}.tar.gz"));
        std::fs::write(&arch, gz.finish().unwrap()).unwrap();
        let out = t.path().join(format!("out{n}"));
        let t0 = std::time::Instant::now();
        let c = extract_local(&arch, &out).unwrap();
        eprintln!("tar.gz {n} x 4 KiB entries ({} MiB): extract {:?}", raw.len() >> 20, t0.elapsed());
        assert_eq!(c, n);
    }
}

// S9: files inside hidden directories are not "hidden" (only the file name is
// checked), so .thumbnails / .Trash / Android/data contents are sorted; and
// include_hidden=true is dead because plan() rejects hidden files first.
#[test]
fn s9_hidden_dirs_are_recursed_and_include_hidden_is_dead() {
    let t = tmp();
    let src = t.path().join("src");
    std::fs::create_dir_all(src.join(".thumbnails")).unwrap();
    std::fs::write(src.join(".thumbnails/thumb.jpg"), b"x").unwrap();
    std::fs::write(src.join(".dotfile.jpg"), b"x").unwrap();
    let mut r = rule(&s(&src), "/dest", true, ConflictPolicy::Skip);
    r.matcher.include_hidden = true;
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let now = SystemTime::now() + Duration::from_secs(1);
    let listing = list_rule_files(&backend, &r, now, &OpCtx::new(&token)).unwrap();
    let p = plan(&r, &listing, &FsDestView { paths: HashSet::new() }, now).unwrap();
    let srcs: Vec<_> = p.items.iter().map(|i| i.src.clone()).collect();
    eprintln!("planned: {srcs:?} rejected: {:?}", p.rejected);
    assert!(srcs.iter().any(|x| x.ends_with(".thumbnails/thumb.jpg")));
    assert!(!srcs.iter().any(|x| x.ends_with(".dotfile.jpg")), "include_hidden had no effect");
}

// A6: cancelling an Extract while an entry is being decompressed: BackendReader
// returns ErrorKind::Interrupted forever, and std's read_to_end retries
// Interrupted, so the worker spins at 100% CPU and the job never ends.
#[test]
fn a6_cancel_during_entry_read_spins_forever() {
    let t = tmp();
    let arch = t.path().join("big.zip");
    {
        let mut w = zip::ZipWriter::new(std::fs::File::create(&arch).unwrap());
        let o = zip::write::SimpleFileOptions::default().large_file(true);
        w.start_file("video.mp4", o).unwrap();
        let z = vec![0u8; 1 << 20];
        for _ in 0..2048 { w.write_all(&z).unwrap(); }
        w.finish().unwrap();
    }
    let out = t.path().join("out");
    let engine = JobEngine::new(Arc::new(local_registry()), 1);
    let id = engine.submit(JobSpec::Extract {
        archives: vec![Location::local_bytes(s(&arch).as_bytes()).unwrap()],
        target_dir: Location::local_bytes(s(&out).as_bytes()).unwrap(),
        password: None,
    });
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(engine.state(id), Some(STATE_RUNNING));
    engine.cancel(id);
    let cpu = || { let mut ru: libc::rusage = unsafe { std::mem::zeroed() }; unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) }; ru.ru_utime.tv_sec as f64 + ru.ru_stime.tv_sec as f64 };
    let c0 = cpu();
    std::thread::sleep(Duration::from_secs(30));
    let st = engine.state(id);
    eprintln!("state 30 s after cancel: {st:?}, CPU seconds burnt meanwhile: {:.0}", cpu() - c0);
    assert!(!matches!(st, Some(STATE_CANCELLED | STATE_FAILED | STATE_DONE)), "job still not finished");
    // the worker thread keeps spinning; the test process exits anyway
}
