//! Host tests for `counts.rs`: folder row counts without a listing, with a
//! cap, a cancel token, and never through the root daemon's factory.

use std::fs;
use std::path::PathBuf;

use blazer_fs_core::abi::{blazer_ctx_free, blazer_ctx_new, blazer_last_error_code};
use blazer_fs_core::counts::{self, count_call};
use blazer_fs_core::ctx::encode_local_location;
use fs_types::FsErrorKind;

fn test_root(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/testdata").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn loc(p: &std::path::Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    encode_local_location(p.as_os_str().as_bytes())
}

#[test]
fn counts_names_hidden_filter_and_cap() {
    let root = test_root("counts_basic");
    for i in 0..25 {
        fs::write(root.join(format!("f{i}")), b"x").unwrap();
    }
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join(".hidden"), b"").unwrap();
    fs::create_dir(root.join(".dir")).unwrap();
    let ctx = blazer_ctx_new(1);
    let t = counts::token();
    assert_eq!(count_call(ctx as i64, t, &loc(&root), false, 10_000), 26);
    assert_eq!(count_call(ctx as i64, t, &loc(&root), true, 10_000), 28);
    // Past the cap the count stops at cap + 1 ("10,000+" in the app).
    assert_eq!(count_call(ctx as i64, t, &loc(&root), true, 10), 11);
    assert_eq!(count_call(ctx as i64, t, &loc(&root), true, 28), 28);
    // An empty folder.
    assert_eq!(count_call(ctx as i64, t, &loc(&root.join("sub")), true, 10), 0);
    assert!(counts::free(t));
    blazer_ctx_free(ctx);
}

#[test]
fn cancel_free_and_errors() {
    let root = test_root("counts_cancel");
    fs::write(root.join("a"), b"").unwrap();
    let ctx = blazer_ctx_new(1);
    let before = counts::live_tokens();
    let t = counts::token();
    assert_eq!(counts::live_tokens(), before + 1);
    assert!(counts::cancel(t));
    let r = count_call(ctx as i64, t, &loc(&root), true, 100);
    assert_eq!(r, -(FsErrorKind::Interrupted.code() as i64));
    assert!(counts::free(t));
    assert!(!counts::free(t), "a second free is a no-op");
    assert!(!counts::cancel(t));
    assert_eq!(counts::live_tokens(), before);
    // A freed token is an error, never a count.
    assert!(count_call(ctx as i64, t, &loc(&root), true, 100) < 0);
    let t = counts::token();
    // Missing folder, a file, a closed context.
    assert_eq!(count_call(ctx as i64, t, &loc(&root.join("nope")), true, 100), -(FsErrorKind::NotFound.code() as i64));
    assert!(count_call(ctx as i64, t, &loc(&root.join("a")), true, 100) < 0);
    assert!(count_call(0, t, &loc(&root), true, 100) < 0);
    counts::free(t);
    blazer_ctx_free(ctx);
}

#[test]
fn only_phone_storage_and_a_running_root_daemon_are_counted() {
    let root = test_root("counts_kinds");
    let ctx = blazer_ctx_new(1);
    let t = counts::token();
    // Root (tag 2) with no daemon instance: refused, the factory never runs.
    let mut root_loc = vec![2u8];
    {
        use std::os::unix::ffi::OsStrExt;
        root_loc.extend_from_slice(root.as_os_str().as_bytes());
    }
    let r = count_call(ctx as i64, t, &root_loc, true, 100);
    assert_eq!(r, -(FsErrorKind::NotSupported.code() as i64));
    assert_eq!(blazer_last_error_code(), FsErrorKind::NotSupported.code());
    // A SAF tree (tag 1): not counted.
    let mut host = vec![1u8];
    host.extend_from_slice(&7u32.to_le_bytes());
    host.extend_from_slice(b"/x");
    assert_eq!(count_call(ctx as i64, t, &host, true, 100), -(FsErrorKind::NotSupported.code() as i64));
    counts::free(t);
    blazer_ctx_free(ctx);
}
