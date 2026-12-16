//! Review 5 item 2: a crashed COPY that had already replaced its destination
//! is recognised (journalled "replaced", not "left"), and files left in the
//! trash ("left": the name was taken) are listed per run with Restore /
//! Delete and expire after 90 days.  Every test checks the files on disk.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use fs_sort::*;

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

struct Fx {
    src: PathBuf,
    dest: PathBuf,
    keep: PathBuf,
    journal: PathBuf,
    _t: tempfile::TempDir,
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

fn key(p: &Path) -> (u64, u64) {
    let m = std::fs::metadata(p).unwrap();
    (m.dev(), m.ino())
}

/// A journal of one run `run` that kept `dst`'s old file at `kept` for an
/// `op` item from `src`, with `extra` lines after the intent.
fn journal_with(f: &Fx, run: u64, op: &str, src: &Path, dst: &Path, kept: &Path, extra: &[serde_json::Value]) {
    let mut text = serde_json::json!({"Start": {"run_id": run, "rule_id": 1, "rule_name": "r",
        "dest_roots": [s(&f.dest), s(kept.parent().unwrap())], "created_dirs": []}})
    .to_string();
    text += "\n";
    text += &serde_json::json!({"Intent": {"run_id": run, "op": op, "src": s(src), "dst": s(dst),
        "replaced": true, "kept": s(kept), "kept_size": std::fs::metadata(kept).unwrap().len(), "kept_key": key(kept)}})
    .to_string();
    text += "\n";
    for l in extra {
        text += &l.to_string();
        text += "\n";
    }
    std::fs::write(&f.journal, text).unwrap();
}

fn states(j: &Path) -> Vec<String> {
    std::fs::read_to_string(j)
        .unwrap()
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter_map(|v| v.get("KeptBack").map(|k| k["state"].as_str().unwrap().to_string()))
        .collect()
}

/// The process died after a Copy + Replace published its file, before the
/// item's done line: the destination holds the copy (the source's size and
/// mtime), the old file is in the trash.  It is the REPLACED file, not one
/// "left" because its name is taken.
#[test]
fn a_crashed_copy_that_had_published_is_recognised_as_replaced() {
    let f = fx();
    let run: u64 = 1_700_000_000_000;
    let kept_dir = f.keep.join(run.to_string());
    std::fs::create_dir_all(&kept_dir).unwrap();
    let kept = kept_dir.join("p.jpg");
    std::fs::write(&kept, b"old photo").unwrap();
    let src = f.src.join("p.jpg");
    std::fs::write(&src, b"new photo, longer").unwrap();
    let dst = f.dest.join("p.jpg");
    std::fs::copy(&src, &dst).unwrap();
    let m = std::fs::metadata(&src).unwrap();
    let ft = std::fs::FileTimes::new().set_modified(m.modified().unwrap());
    std::fs::File::options().write(true).open(&dst).unwrap().set_times(ft).unwrap();
    journal_with(&f, run, "copy", &src, &dst, &kept, &[]);

    let got = recover_kept(&f.journal).unwrap();
    assert_eq!(got, Recovered::default(), "nothing to put back, nothing left");
    assert_eq!(states(&f.journal), vec![KEPT_REPLACED.to_string()]);
    assert_eq!(std::fs::read(&dst).unwrap(), b"new photo, longer");
    assert_eq!(std::fs::read(&kept).unwrap(), b"old photo", "kept as the replaced file");
    let runs = journal_runs(&f.journal).unwrap();
    assert_eq!(runs[0].kept_aside, 0);
    assert!(kept_files(&f.journal).is_empty());
    // normal expiry (30 days) applies to it
    let later = SystemTime::UNIX_EPOCH + Duration::from_millis(run) + Duration::from_secs(31 * 86400);
    expire_journal_trash(&f.journal, later, TRASH_MAX_AGE);
    assert!(!kept.exists());
}

/// A crashed copy whose done line says "copied, source kept" (the publish
/// is in the journal) is replaced too, even if the source changed since.
#[test]
fn a_journalled_publish_counts_as_replaced() {
    let f = fx();
    let run: u64 = 1_700_000_000_001;
    let kept_dir = f.keep.join(run.to_string());
    std::fs::create_dir_all(&kept_dir).unwrap();
    let kept = kept_dir.join("v.mp4");
    std::fs::write(&kept, b"old").unwrap();
    let src = f.src.join("v.mp4");
    std::fs::write(&src, b"grew after the copy").unwrap();
    let dst = f.dest.join("v.mp4");
    std::fs::write(&dst, b"the copy").unwrap();
    let done = serde_json::json!({"Done": {"run_id": run, "op": "move", "src": s(&src), "dst": s(&dst),
        "outcome": OUTCOME_COPIED_SOURCE_KEPT, "error": "copied, source not deleted: timeout"}});
    journal_with(&f, run, "move", &src, &dst, &kept, &[done]);
    recover_kept(&f.journal).unwrap();
    assert_eq!(states(&f.journal), vec![KEPT_REPLACED.to_string()]);
    assert_eq!(std::fs::read(&dst).unwrap(), b"the copy");
}

/// A file left in the trash (its name taken by something else) is listed
/// per run; Restore never replaces the taken name and offers `name (1)`;
/// "Restore as" puts it there; Delete removes it.  Both are journalled.
#[test]
fn left_files_are_listed_and_can_be_restored_or_deleted() {
    let f = fx();
    let run: u64 = 1_700_000_000_002;
    let kept_dir = f.keep.join(run.to_string());
    std::fs::create_dir_all(&kept_dir).unwrap();
    let kept = kept_dir.join("b.pdf");
    std::fs::write(&kept, b"old B").unwrap();
    let kept2 = kept_dir.join("c.pdf");
    std::fs::write(&kept2, b"old C").unwrap();
    let dst = f.dest.join("b.pdf");
    std::fs::write(&dst, b"an arrival, much longer").unwrap();
    let dst2 = f.dest.join("c.pdf");
    std::fs::write(&dst2, b"another arrival, much longer").unwrap();
    let src = f.src.join("b.pdf");
    let src2 = f.src.join("c.pdf");
    std::fs::write(&src, b"new B").unwrap();
    std::fs::write(&src2, b"new C").unwrap();
    let intent2 = serde_json::json!({"Intent": {"run_id": run, "op": "copy", "src": s(&src2), "dst": s(&dst2),
        "replaced": true, "kept": s(&kept2), "kept_size": 5, "kept_key": key(&kept2)}});
    journal_with(&f, run, "copy", &src, &dst, &kept, &[intent2]);
    assert_eq!(recover_kept(&f.journal).unwrap(), Recovered { restored: 0, left: 2 });

    let listed = kept_files(&f.journal);
    assert_eq!(listed.iter().map(|k| k.kept.clone()).collect::<Vec<_>>(), vec![s(&kept), s(&kept2)]);
    assert_eq!(listed[0].dst, s(&dst));
    assert_eq!(listed[0].why.as_deref(), Some("name taken"));
    let runs = journal_runs(&f.journal).unwrap();
    assert_eq!((runs[0].kept_aside, runs[0].kept_files.len()), (2, 2));

    // Restore: the name is taken -> offered "b (1).pdf", nothing changed
    let r = restore_kept_file(&f.journal, run, &s(&kept), None).unwrap();
    assert_eq!(r, KeptRestore::NameTaken { suggest: "b (1).pdf".into() });
    assert_eq!(std::fs::read(&dst).unwrap(), b"an arrival, much longer");
    assert!(kept.exists());
    // Restore as b (1).pdf
    let r = restore_kept_file(&f.journal, run, &s(&kept), Some("b (1).pdf")).unwrap();
    assert_eq!(r, KeptRestore::Restored(s(&f.dest.join("b (1).pdf"))));
    assert_eq!(std::fs::read(f.dest.join("b (1).pdf")).unwrap(), b"old B");
    assert!(!kept.exists());
    assert_eq!(std::fs::read(&dst).unwrap(), b"an arrival, much longer", "never replaced");
    // Delete the other
    delete_kept_file(&f.journal, run, &s(&kept2)).unwrap();
    assert!(!kept2.exists());
    assert_eq!(std::fs::read(&dst2).unwrap(), b"another arrival, much longer");

    assert!(kept_files(&f.journal).is_empty());
    let runs = journal_runs(&f.journal).unwrap();
    assert_eq!(runs[0].kept_aside, 0);
    let st = states(&f.journal);
    assert!(st.contains(&KEPT_RESTORED.to_string()) && st.contains(&KEPT_DELETED.to_string()), "{st:?}");
    // a second Delete / Restore of a file no longer listed is refused
    assert!(delete_kept_file(&f.journal, run, &s(&kept2)).is_err());
}

/// A left file is kept past the normal 30 days, and expires after 90.
#[test]
fn left_files_expire_after_ninety_days() {
    let f = fx();
    let run: u64 = 1_700_000_000_003;
    let kept_dir = f.keep.join(run.to_string());
    std::fs::create_dir_all(&kept_dir).unwrap();
    let kept = kept_dir.join("d.pdf");
    std::fs::write(&kept, b"old D").unwrap();
    let dst = f.dest.join("d.pdf");
    std::fs::write(&dst, b"taken, and longer").unwrap();
    let src = f.src.join("d.pdf");
    std::fs::write(&src, b"new D").unwrap();
    journal_with(&f, run, "copy", &src, &dst, &kept, &[]);
    recover_kept(&f.journal).unwrap();
    let at = |days: u64| SystemTime::UNIX_EPOCH + Duration::from_millis(run) + Duration::from_secs(days * 86400);
    expire_journal_trash(&f.journal, at(60), TRASH_MAX_AGE);
    assert!(kept.exists(), "kept past 30 days");
    expire_journal_trash(&f.journal, at(91), TRASH_MAX_AGE);
    assert!(!kept.exists(), "gone after 90 days");
}
