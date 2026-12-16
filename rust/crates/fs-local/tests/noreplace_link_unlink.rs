//! Review 5 item 4: the link + unlink tier of the no-replace rename when the
//! LINK succeeds and the UNLINK of the old name fails.  The tier switch and
//! the after-link hook are process-global: this file is its own test binary
//! and runs its cases in ONE test.

use std::os::unix::fs::PermissionsExt;

use fs_backend::{Backend, CancelToken, OpCtx, RenameFlags};
use fs_local::local::{force_noreplace_fallback, set_after_link_hook};
use fs_local::LocalBackend;
use fs_types::{BPath, FsErrorKind};

fn bp(p: &std::path::Path) -> BPath {
    BPath::parse(p.to_str().unwrap().as_bytes()).unwrap()
}

#[test]
fn link_ok_then_unlink_fails_rolls_back_only_our_own_link() {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    if status.lines().any(|l| l.starts_with("Uid:") && l.split_whitespace().nth(2) == Some("0")) {
        return; // root ignores the read-only folder that makes unlink fail
    }
    force_noreplace_fallback(1);
    let t = tempfile::tempdir().unwrap();
    let b = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);

    // 1. Plain case: the old name's folder is read-only, so unlink fails
    //    after the link claimed the new name -> the new name goes again,
    //    the file stays under its old name, the error is the unlink's.
    let ro = t.path().join("ro");
    std::fs::create_dir(&ro).unwrap();
    let from = ro.join("kept.jpg");
    std::fs::write(&from, b"KEPT").unwrap();
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
    let to = t.path().join("photo.jpg");
    let e = b.rename(&bp(&from), &bp(&to), RenameFlags { no_replace: true }, &cx).unwrap_err();
    assert_eq!(e.kind, FsErrorKind::AccessDenied, "{e}");
    assert_eq!(std::fs::read(&from).unwrap(), b"KEPT", "the file keeps its old name");
    assert!(!to.exists(), "never left under two names");

    // 2. Race: between the link and the failed unlink somebody replaced the
    //    new name by THEIR file.  The rollback must not remove it.
    let to2 = t.path().join("photo2.jpg");
    let to2h = to2.clone();
    set_after_link_hook(Some(Box::new(move || {
        std::fs::remove_file(&to2h).unwrap();
        std::fs::write(&to2h, b"SOMEONE ELSE").unwrap();
    })));
    let e = b.rename(&bp(&from), &bp(&to2), RenameFlags { no_replace: true }, &cx).unwrap_err();
    set_after_link_hook(None);
    assert_eq!(e.kind, FsErrorKind::AccessDenied, "{e}");
    assert_eq!(std::fs::read(&to2).unwrap(), b"SOMEONE ELSE", "a foreign file is never removed");
    assert_eq!(std::fs::read(&from).unwrap(), b"KEPT");

    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
    force_noreplace_fallback(0);
}
