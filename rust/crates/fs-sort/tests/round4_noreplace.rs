//! Review 5 item 4: fs-sort's put-back of a kept-aside file uses fs-local's
//! no-replace rename (one implementation).  On the link + unlink tier, an
//! unlink that fails after a successful link must never remove a file that
//! took the name in between: the rollback checks (dev, ino).  The tier switch
//! and the hook are process-global: this file is its own test binary.

use std::os::unix::fs::{MetadataExt, PermissionsExt};

use fs_local::local::{force_noreplace_fallback, set_after_link_hook};
use fs_sort::{recover_kept, JournalLine, RunHeader};

#[test]
fn put_back_rollback_never_removes_a_foreign_file() {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    if status.lines().any(|l| l.starts_with("Uid:") && l.split_whitespace().nth(2) == Some("0")) {
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let kept_dir = t.path().join("trash").join("7");
    std::fs::create_dir_all(&kept_dir).unwrap();
    let kept = kept_dir.join("photo.jpg");
    std::fs::write(&kept, b"OLD PHOTO").unwrap();
    let m = std::fs::metadata(&kept).unwrap();
    let dst = t.path().join("photo.jpg");
    let src = t.path().join("in").join("photo.jpg");
    let journal = t.path().join("journal.jsonl");
    let lines = [
        JournalLine::Start(RunHeader {
            run_id: 7,
            rule_id: 1,
            rule_name: "r".into(),
            dest_roots: vec![t.path().to_string_lossy().into_owned()],
            created_dirs: vec![],
        }),
        JournalLine::Intent {
            run_id: 7,
            op: "copy".into(),
            src: src.to_string_lossy().into_owned(),
            dst: Some(dst.to_string_lossy().into_owned()),
            replaced: true,
            kept: Some(kept.to_string_lossy().into_owned()),
            kept_size: Some(m.len()),
            kept_key: Some((m.dev(), m.ino())),
        },
    ];
    let text: String = lines.iter().map(|l| serde_json::to_string(l).unwrap() + "\n").collect();
    std::fs::write(&journal, text).unwrap();

    // The kept file's folder is read-only: link works, the unlink fails.
    std::fs::set_permissions(&kept_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    force_noreplace_fallback(1);
    let dst_h = dst.clone();
    set_after_link_hook(Some(Box::new(move || {
        // A camera / download takes the name between link and unlink.
        std::fs::remove_file(&dst_h).unwrap();
        std::fs::write(&dst_h, b"NEW ARRIVAL").unwrap();
    })));
    let r = recover_kept(&journal).unwrap();
    set_after_link_hook(None);
    force_noreplace_fallback(0);
    std::fs::set_permissions(&kept_dir, std::fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(r.left, 1, "{r:?}");
    assert_eq!(std::fs::read(&dst).unwrap(), b"NEW ARRIVAL", "the arrival is never removed");
    assert_eq!(std::fs::read(&kept).unwrap(), b"OLD PHOTO", "the kept file stays in the trash");
}
