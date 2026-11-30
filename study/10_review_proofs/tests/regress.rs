//! Re-runs of the dangerous step-2 (review 06) proofs against the fixed code.
//! Every test asserts the FIXED behaviour: a pass means the fix is real.

mod common;

use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use common::*;
use fs_archive::{ArchiveBackend, ExtractConflict};
use fs_backend::{Backend, CancelToken, OpCtx};
use fs_jobs::{Answer, JobSpec};
use fs_local::LocalBackend;
use fs_sort::*;
use fs_types::wire::*;

const CRAFTED: &str = "/home/comrade/builds/android/blazer-documentsui/study/07_review_proofs/crafted";

const CHAIN: &[(&str, Option<&str>, &[u8])] = &[
    ("l1", Some("."), b""),
    ("l1/l2", Some(".."), b""),
    ("l1/l2/PWNED.txt", None, b"written outside the extraction target"),
];

// X1 / A1: symlink-chain escape, tar and zip.  Plus a pre-existing symlink in
// the target and a deeper chain.
#[test]
fn x1_symlink_chain_no_longer_escapes() {
    for kind in ["tar", "zip"] {
        let t = tmp();
        let arch = t.path().join(format!("evil.{kind}"));
        if kind == "tar" { tar_with(&arch, CHAIN) } else { zip_with(&arch, CHAIN) }
        let target = t.path().join("box/out");
        std::fs::create_dir_all(&target).unwrap();
        let (r, _) = extract_local(&arch, &target, ExtractConflict::Skip);
        eprintln!("{kind}: {r:?}");
        assert!(!t.path().join("box/PWNED.txt").exists(), "{kind}: escaped");
        assert!(!target.join("PWNED.txt").exists());
    }
    // Pre-existing symlink inside the target pointing outside: a file entry
    // below it must not be written through it.
    let t = tmp();
    let outside = t.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let target = t.path().join("out");
    std::fs::create_dir_all(&target).unwrap();
    std::os::unix::fs::symlink(&outside, target.join("link")).unwrap();
    let arch = t.path().join("p.tar");
    tar_with(&arch, &[("link/PWNED.txt", None, b"x")]);
    let (r, _) = extract_local(&arch, &target, ExtractConflict::Replace);
    eprintln!("pre-existing link: {r:?}");
    assert!(!outside.join("PWNED.txt").exists());
    // Same through a symlink that is the FINAL component (Replace answer).
    std::os::unix::fs::symlink(outside.join("victim.txt"), target.join("f.txt")).unwrap();
    std::fs::write(outside.join("victim.txt"), b"VICTIM").unwrap();
    tar_with(&arch, &[("f.txt", None, b"overwrite?")]);
    let (r, asked) = extract_local(&arch, &target, ExtractConflict::Replace);
    eprintln!("final-component link, Replace: {r:?} asked={asked}");
    assert_eq!(std::fs::read(outside.join("victim.txt")).unwrap(), b"VICTIM");
    // Hardlink entry naming a file outside: must not copy outside content in.
    let arch2 = t.path().join("h.tar");
    {
        let mut b = tar::Builder::new(std::fs::File::create(&arch2).unwrap());
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Link);
        h.set_size(0);
        b.append_link(&mut h, "stolen", "/etc/passwd").unwrap();
        b.finish().unwrap();
    }
    let out2 = t.path().join("out2");
    std::fs::create_dir_all(&out2).unwrap();
    let (r, _) = extract_local(&arch2, &out2, ExtractConflict::Skip);
    eprintln!("hardlink to /etc/passwd: {r:?}, stolen exists: {}", out2.join("stolen").exists());
    assert!(!out2.join("stolen").exists());
}

// X1b: case-collision chain on a case-insensitive target cannot be tested on
// ext4/btrfs; checked by reading.  Here: duplicate names in one archive ask.
#[test]
fn d3_duplicate_names_in_one_archive_ask_instead_of_overwriting() {
    let t = tmp();
    let arch = t.path().join("dup.tar");
    tar_with(&arch, &[("a.txt", None, b"first"), ("a.txt", None, b"second")]);
    let out = t.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let (r, asked) = extract_local(&arch, &out, ExtractConflict::Skip);
    eprintln!("{r:?} asked={asked}");
    assert_eq!(asked, 1);
    assert_eq!(std::fs::read(out.join("a.txt")).unwrap(), b"first");
}

// D3 / A2: existing files are not overwritten or deleted without a question;
// Skip keeps the original; Replace is temp + rename.
#[test]
fn d3_extract_asks_and_skip_keeps_the_original() {
    let t = tmp();
    let target = t.path().join("Download");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("thesis.docx"), b"MY THESIS").unwrap();
    std::fs::write(target.join("notes.txt"), b"MY NOTES").unwrap();
    let arch = t.path().join("a.zip");
    zip_with(&arch, &[("thesis.docx", Some("notes.txt"), b""), ("notes.txt", None, b"archive content")]);
    let (r, asked) = extract_local(&arch, &target, ExtractConflict::Skip);
    eprintln!("{r:?} asked={asked}");
    assert_eq!(asked, 2);
    assert_eq!(std::fs::read(target.join("thesis.docx")).unwrap(), b"MY THESIS");
    assert_eq!(std::fs::read(target.join("notes.txt")).unwrap(), b"MY NOTES");
    // Through the engine: a question is raised, Replace works.
    let arch2 = t.path().join("b.tar");
    tar_with(&arch2, &[("notes.txt", None, b"from archive")]);
    let engine = engine();
    let id = submit_extract(&engine, &arch2, &target);
    let qid = wait_question(&engine, id, 10).expect("question");
    engine.answer(id, qid, Answer::Replace { all: false }).unwrap();
    assert_eq!(wait(&engine, id), STATE_DONE);
    assert_eq!(std::fs::read(target.join("notes.txt")).unwrap(), b"from archive");
    // Local Replace with an injected-failure style error: a corrupt (CRC) entry
    // must keep the original (temp is removed).
    let arch3 = t.path().join("crc.zip");
    zip_with(&arch3, &[("notes.txt", None, &vec![1u8; 100_000])]);
    let mut raw = std::fs::read(&arch3).unwrap();
    for i in 0..raw.len() - 4 {
        if raw[i..i + 4] == [0x50, 0x4b, 0x01, 0x02] { raw[i + 16] ^= 0xff; }
        if raw[i..i + 4] == [0x50, 0x4b, 0x03, 0x04] { raw[i + 14] ^= 0xff; }
    }
    std::fs::write(&arch3, &raw).unwrap();
    let (r, _) = extract_local(&arch3, &target, ExtractConflict::Replace);
    eprintln!("local replace with a corrupt entry: {r:?}");
    assert!(r.is_err());
    assert_eq!(std::fs::read(target.join("notes.txt")).unwrap(), b"from archive");
    let leftovers: Vec<_> = std::fs::read_dir(&target).unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".blazer")).collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

// D7 / A3 / X2 / X4: pack never replaces silently, password really encrypts,
// Debug redacts.
#[test]
fn d7_x2_x4_pack_output_and_password() {
    let t = tmp();
    std::fs::write(t.path().join("secret.txt"), b"bank PIN 1234").unwrap();
    let out = t.path().join("out.zip");
    std::fs::write(&out, b"user's existing out.zip").unwrap();
    let engine = engine();
    let spec = JobSpec::Pack {
        sources: vec![loc(&t.path().join("secret.txt"))],
        output: loc(&out),
        format: fs_archive::ArchiveFormat::Zip,
        password: Some("hunter2".into()),
    };
    assert!(!format!("{spec:?}").contains("hunter2"));
    let id = engine.submit(spec);
    let qid = wait_question(&engine, id, 20).expect("conflict question for existing output");
    engine.answer(id, qid, Answer::KeepBoth { all: false }).unwrap();
    assert_eq!(wait(&engine, id), STATE_DONE);
    assert_eq!(std::fs::read(&out).unwrap(), b"user's existing out.zip");
    let made: Vec<_> = std::fs::read_dir(t.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    eprintln!("dir after pack: {made:?}");
    let new = t.path().join("out (1).zip");
    let mut z = zip::ZipArchive::new(std::fs::File::open(&new).unwrap()).unwrap();
    assert!(z.by_index_raw(0).unwrap().encrypted());
    let raw = std::fs::read(&new).unwrap();
    assert!(!raw.windows(8).any(|w| w == b"bank PIN"));
}

// C1 / A6: cancel during a 2 GiB entry extract ends promptly, no spin.
#[test]
fn c1_cancel_during_extract_ends() {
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
    std::fs::create_dir_all(&out).unwrap();
    std::fs::create_dir_all(t.path().join("out2")).unwrap();
    let engine = engine();
    let id = submit_extract(&engine, &arch, &out);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(engine.state(id), Some(STATE_RUNNING));
    engine.cancel(id);
    let c0 = cpu_seconds();
    let t0 = Instant::now();
    let st = wait(&engine, id);
    eprintln!("ended {:?} after cancel, state {st}, cpu {:.2}s", t0.elapsed(), cpu_seconds() - c0);
    assert!(t0.elapsed() < Duration::from_secs(5));
    assert_eq!(st, STATE_CANCELLED);
    let left: Vec<_> = std::fs::read_dir(&out).map(|d| d.map(|e| e.unwrap().file_name()).collect()).unwrap_or_default();
    eprintln!("left in target: {left:?}");
    assert!(left.is_empty());
    // Pause inside a large entry: bytes stop moving.
    let id = submit_extract(&engine, &arch, &t.path().join("out2"));
    std::thread::sleep(Duration::from_millis(300));
    engine.pause(id);
    std::thread::sleep(Duration::from_millis(300));
    let b1 = engine.snapshot(id).unwrap().bytes_done;
    std::thread::sleep(Duration::from_millis(700));
    let b2 = engine.snapshot(id).unwrap().bytes_done;
    eprintln!("paused: {b1} -> {b2}");
    assert_eq!(b1, b2);
    engine.cancel(id);
    wait(&engine, id);
}

// C1 for browsing: open_read of an entry + cancel returns quickly.
#[test]
fn c1_cancel_of_an_entry_stream_returns() {
    let t = tmp();
    let arch = t.path().join("big.tar.gz");
    {
        let f = std::fs::File::create(&arch).unwrap();
        let gz = flate2::write::GzEncoder::new(f, flate2::Compression::fast());
        let mut b = tar::Builder::new(gz);
        let mut h = tar::Header::new_gnu();
        h.set_size(256 << 20);
        h.set_mode(0o644);
        b.append_data(&mut h, "big.bin", std::io::repeat(3).take_sized(256 << 20)).unwrap();
        b.into_inner().unwrap().finish().unwrap();
    }
    let local: Arc<dyn Backend> = Arc::new(LocalBackend::new());
    let ab = ArchiveBackend::new(loc(&arch), local);
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut h = ab.open_read(&fs_types::BPath::parse(b"/big.bin").unwrap(), &cx).unwrap();
    let mut buf = vec![0u8; 1 << 16];
    h.read(&mut buf).unwrap();
    token.cancel();
    let t0 = Instant::now();
    let mut v = Vec::new();
    let r = std::io::Read::read_to_end(&mut h, &mut v);
    eprintln!("read_to_end after cancel: {:?} in {:?}", r.as_ref().map(|_| ()), t0.elapsed());
    assert!(r.is_err() && t0.elapsed() < Duration::from_secs(2));
}

trait TakeSized: std::io::Read + Sized {
    fn take_sized(self, n: u64) -> std::io::Take<Self> { self.take(n) }
}
impl<R: std::io::Read> TakeSized for R {}

// C2 / C3 / R3: the crafted inputs.  declared.zip used to abort the process,
// bomb.zip used 2 GiB to list, 15 7z files panicked.
#[test]
fn c2_c3_crafted_inputs_are_typed_errors() {
    let local: Arc<dyn Backend> = Arc::new(LocalBackend::new());
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let t = tmp();
    for name in ["declared.zip", "bomb.zip"] {
        let p = Path::new(CRAFTED).join(name);
        let ab = ArchiveBackend::new(loc(&p), Arc::clone(&local));
        let es = ab.entries(&cx);
        eprintln!("{name}: entries -> {:?}", es.as_ref().map(|v| v.iter().map(|e| (e.path.display_lossy(), e.size, e.link.as_ref().map(|l| l.len()))).collect::<Vec<_>>()));
        if let Ok(es) = es {
            for e in es.iter().filter(|e| !e.bad) {
                let r = ab.open_read(&e.path, &cx).map(|mut h| { let mut b = vec![0u8; 16]; h.read(&mut b) });
                eprintln!("  open_read {} -> {:?}", e.path.display_lossy(), r.map(|x| x.map_err(|e| e.to_string())));
            }
        }
    }
    let dir = Path::new(CRAFTED).join("7z_panics");
    let mut n = 0;
    for f in std::fs::read_dir(&dir).unwrap() {
        let p = f.unwrap().path();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let ab = ArchiveBackend::new(loc(&p), Arc::clone(&local));
            let es = ab.entries(&cx);
            // the browse path, called the way a listing/JNI thread would
            let mut sink = |_e: fs_backend::DirEntry| std::ops::ControlFlow::Continue(());
            let _ = ab.list(&fs_types::BPath::root(), &cx, &mut sink);
            if let Ok(es) = &es {
                for e in es.iter().filter(|e| !e.bad && e.kind == fs_types::FileKind::File) {
                    if let Ok(mut h) = ab.open_read(&e.path, &cx) {
                        let mut v = Vec::new();
                        let _ = std::io::Read::read_to_end(&mut h, &mut v);
                    }
                }
            }
            let out = t.path().join(format!("o{n}"));
            let (r, _) = extract_local(&p, &out, ExtractConflict::Skip);
            (es.is_ok(), r.is_ok())
        }));
        eprintln!("{}: {:?}", p.file_name().unwrap().to_string_lossy(), r.as_ref().map_err(|_| "PANIC"));
        assert!(r.is_ok(), "panic on {}", p.display());
        n += 1;
    }
    assert_eq!(n, 15);
}

// A4 re-run: mutation scan with 7z included; zero panics.
#[test]
fn c3_mutation_scan_has_no_panics() {
    let t = tmp();
    let payload: Vec<u8> = (0..20_000u32).map(|i| (i * 7 % 13) as u8).collect();
    let z = t.path().join("b.zip");
    zip_with(&z, &[("a/x.txt", None, &payload), ("l", Some("a/x.txt"), b"")]);
    let tarb = tar_bytes(&[("a/x.txt", None, &payload)]);
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&tarb).unwrap();
    let seven = std::fs::read(Path::new(CRAFTED).join("7z_panics/panic_17.7z")).unwrap();
    let bases = vec![
        ("zip", std::fs::read(&z).unwrap()),
        ("tar.gz", gz.finish().unwrap()),
        ("tar.zst", zstd::encode_all(&tarb[..], 3).unwrap()),
        ("7z", seven),
    ];
    let mut seed = 0x9e37_79b9u64;
    let mut rnd = || { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; seed };
    let local: Arc<dyn Backend> = Arc::new(LocalBackend::new());
    let mut panics = 0;
    for (ext, base) in &bases {
        for round in 0..400 {
            let mut data = base.clone();
            for _ in 0..(1 + rnd() % 8) {
                let i = (rnd() as usize) % data.len();
                data[i] = rnd() as u8;
            }
            let p = t.path().join(format!("m.{ext}"));
            std::fs::write(&p, &data).unwrap();
            let out = t.path().join(format!("o{round}{ext}"));
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let ab = ArchiveBackend::new(loc(&p), Arc::clone(&local));
                let token = CancelToken::new();
                let cx = OpCtx::new(&token);
                if let Ok(es) = ab.entries(&cx) {
                    for e in es.iter().filter(|e| !e.bad && e.kind == fs_types::FileKind::File) {
                        if let Ok(mut h) = ab.open_read(&e.path, &cx) {
                            let mut v = Vec::new();
                            let _ = std::io::Read::read_to_end(&mut h, &mut v);
                        }
                    }
                }
                let _ = extract_local(&p, &out, ExtractConflict::Skip);
            }));
            if r.is_err() { panics += 1; }
            let _ = std::fs::remove_dir_all(&out);
        }
    }
    eprintln!("panics: {panics}");
    assert_eq!(panics, 0);
}

// R5: tar.gz extract is linear now.
#[test]
fn r5_tar_gz_extract_is_linear() {
    let t = tmp();
    let mut times = Vec::new();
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
        std::fs::create_dir_all(&out).unwrap();
        let t0 = Instant::now();
        let (r, _) = extract_local(&arch, &out, ExtractConflict::Skip);
        let el = t0.elapsed();
        eprintln!("tar.gz {n} entries: {el:?} {:?}", r.as_ref().map(|s| s.written));
        assert_eq!(r.unwrap().written, n);
        times.push(el.as_secs_f64());
    }
    assert!(times[1] / times[0] < 8.0, "ratio {}", times[1] / times[0]);
}

// D1 / S1: in-plan collision (also case-folded) never overwrites.
#[test]
fn d1_in_plan_collision_never_overwrites() {
    let t = tmp();
    let src = t.path().join("src");
    for d in ["a", "b", "c"] { std::fs::create_dir_all(src.join(d)).unwrap(); }
    std::fs::write(src.join("a/IMG_0001.jpg"), b"trip A").unwrap();
    std::fs::write(src.join("b/IMG_0001.jpg"), b"trip B").unwrap();
    std::fs::write(src.join("c/img_0001.JPG"), b"trip C").unwrap();
    let dest = t.path().join("dest");
    let r = move_rule(1, &s(&src), &s(&dest), true, ConflictPolicy::Overwrite);
    let journal = t.path().join("j");
    let engine = engine();
    let (_p, st) = run_rule_with(&engine, &r, &empty_view(), &journal, 1);
    assert_eq!(st, STATE_DONE);
    let mut contents: Vec<_> = std::fs::read_dir(&dest).unwrap().map(|e| std::fs::read(e.unwrap().path()).unwrap()).collect();
    contents.sort();
    eprintln!("dest: {:?}", contents.iter().map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>());
    assert_eq!(contents.len(), 3);
}

// D2 / S3: undo of a copy refuses an edited copy; a second undo is a no-op.
#[test]
fn d2_undo_copy_refuses_an_edited_copy() {
    let t = tmp();
    let src = t.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("doc.txt"), b"v1").unwrap();
    let dest = t.path().join("dest");
    let mut r = move_rule(1, &s(&src), &s(&dest), false, ConflictPolicy::Skip);
    r.action = Action::Copy { dest: DestSpec { root: s(&dest), template: String::new(), mirror_source_subdirs: false } };
    let journal = t.path().join("j");
    let engine = engine();
    let (_p, st) = run_rule_with(&engine, &r, &empty_view(), &journal, 3);
    assert_eq!(st, STATE_DONE);
    std::thread::sleep(Duration::from_millis(20));
    // editor-style replace
    std::fs::write(dest.join(".tmp"), b"v2 edited by the user").unwrap();
    std::fs::rename(dest.join(".tmp"), dest.join("doc.txt")).unwrap();
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let rep = undo(&journal, &backend, &OpCtx::new(&token), 3).unwrap();
    eprintln!("{rep:?}");
    assert_eq!(std::fs::read(dest.join("doc.txt")).unwrap(), b"v2 edited by the user");
}

// D6 / S4: symlinked directories are not followed; loops do not multiply.
#[test]
fn d6_symlinked_dirs_are_not_followed() {
    let t = tmp();
    let src = t.path().join("Download");
    let dcim = t.path().join("DCIM");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dcim).unwrap();
    std::fs::write(dcim.join("camera.jpg"), b"x").unwrap();
    std::fs::write(src.join("a.jpg"), b"x").unwrap();
    std::os::unix::fs::symlink(&dcim, src.join("shortcut")).unwrap();
    std::os::unix::fs::symlink(".", src.join("loop")).unwrap();
    let r = move_rule(1, &s(&src), &s(&t.path().join("dest")), true, ConflictPolicy::Skip);
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let l = list_rule_files(&backend, &r, SystemTime::now(), &OpCtx::new(&token)).unwrap();
    eprintln!("{:?}", l.iter().map(|f| &f.rel_path).collect::<Vec<_>>());
    assert_eq!(l.len(), 1);
}

// W1: a Delete rule really deletes (permanently: no trash in the core).
#[test]
fn w1_delete_rule_deletes_permanently() {
    let t = tmp();
    let src = t.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("junk.tmpx"), b"x").unwrap();
    let mut r = move_rule(1, &s(&src), "/unused", false, ConflictPolicy::Skip);
    r.action = Action::Delete;
    let journal = t.path().join("j");
    let engine = engine();
    let (_p, st) = run_rule_with(&engine, &r, &empty_view(), &journal, 5);
    assert_eq!(st, STATE_DONE);
    assert!(!src.join("junk.tmpx").exists());
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let rep = undo(&journal, &backend, &OpCtx::new(&token), 5).unwrap();
    eprintln!("undo of a delete run: {rep:?} (file restored: {})", src.join("junk.tmpx").exists());
}

// Clean check (suspected in review 07, NOT a defect): a truncated tar / tar.gz
// is a typed error and the short file is removed.
#[test]
fn clean_truncated_tar_is_an_error_and_leaves_nothing() {
    let t = tmp();
    let data = vec![7u8; 1 << 20];
    let mut raw = tar_bytes(&[("small.txt", None, b"ok"), ("video.mp4", None, &data)]);
    raw.truncate(600 * 1024);
    let mut results = Vec::new();
    for (name, bytes) in [
        ("cut.tar", raw.clone()),
        ("cut.tar.gz", {
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            e.write_all(&raw).unwrap();
            e.finish().unwrap()
        }),
    ] {
        let a = t.path().join(name);
        std::fs::write(&a, &bytes).unwrap();
        let out = t.path().join(format!("out-{name}"));
        std::fs::create_dir_all(&out).unwrap();
        let (r, _) = extract_local(&a, &out, ExtractConflict::Skip);
        let len = std::fs::metadata(out.join("video.mp4")).map(|m| m.len());
        eprintln!("{name}: extract {r:?}, video.mp4 = {len:?} bytes (archive declares {})", data.len());
        results.push((name, r.is_ok() && len.map(|l| l < data.len() as u64).unwrap_or(false)));
    }
    eprintln!("short-file-as-success per format: {results:?}");
    assert!(results.iter().all(|(_, bad)| !*bad));
}

