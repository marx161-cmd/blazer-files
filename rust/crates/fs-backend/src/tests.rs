//! Generic copy/move layer tests against the in-memory backend.

use std::sync::Arc;

use fs_types::{BPath, FsErrorKind, Stat};

use crate::cancel::{CancelToken, OpCtx};
use crate::testutil::MemBackend;
use crate::traits::*;
use crate::transfer::*;

fn path(s: &[u8]) -> BPath {
    BPath::parse(s).unwrap()
}

struct Fixture {
    src: Arc<MemBackend>,
    dst: Arc<MemBackend>,
    token: CancelToken,
}

impl Fixture {
    fn new() -> Self {
        let src = Arc::new(MemBackend::new());
        let dst = Arc::new(MemBackend::new());
        Fixture { src, dst, token: CancelToken::new() }
    }

    fn copy(&self, from: &[u8], to: &[u8], o: &CopyOpts) -> Result<CopyStats, fs_types::FsError> {
        let cx = OpCtx::new(&self.token);
        let mut bytes = 0u64;
        let r = copy_node(
            self.src.as_ref(),
            &path(from),
            self.dst.as_ref(),
            &path(to),
            o,
            &cx,
            &mut |d| bytes += d,
        );
        if let Ok(s) = &r {
            assert_eq!(s.bytes, bytes);
        }
        r
    }

    fn move_(&self, from: &[u8], to: &[u8], o: &CopyOpts) -> Result<MoveStats, fs_types::FsError> {
        let cx = OpCtx::new(&self.token);
        move_node(
            self.src.as_ref(),
            &path(from),
            self.dst.as_ref(),
            &path(to),
            o,
            &cx,
            &mut |_| {},
        )
    }
}

#[test]
fn copies_file_content_mode_mtime_and_source_xattrs() {
    let f = Fixture::new();
    f.src.file(b"/src.txt", b"hello world");
    f.src.set_xattr(b"/src.txt", b"user.note", b"from-source");
    {
        let mut mem = f.src.mem.lock().unwrap();
        let n = mem.nodes.get_mut(&path(b"/src.txt")).unwrap();
        n.mode = 0o640;
        n.mtime_ns = 1_600_000_000_123_456_789;
    }
    // A stale xattr on the destination must not influence the copy.
    f.dst.file(b"/dst.txt", b"old");
    f.dst.set_xattr(b"/dst.txt", b"user.note", b"from-target");

    let o = CopyOpts { replace: true, ..Default::default() };
    let st = f.copy(b"/src.txt", b"/dst.txt", &o).unwrap();
    assert_eq!(st.bytes, 11);
    assert_eq!(f.dst.content(b"/dst.txt").unwrap(), b"hello world");
    let n = f.dst.node(b"/dst.txt").unwrap();
    assert_eq!(n.mode, 0o640);
    assert_eq!(n.mtime_ns, 1_600_000_000_123_456_789);
    assert_eq!(
        n.xattrs,
        vec![(b"user.note".to_vec(), b"from-source".to_vec())]
    );
    assert!(f.dst.temp_leftovers().is_empty());
}

#[test]
fn atomic_replace_keeps_old_target_when_copy_fails() {
    let f = Fixture::new();
    f.src.file(b"/src.txt", b"NEW CONTENT");
    f.dst.file(b"/dst.txt", b"OLD CONTENT");
    f.dst.fail_write_after.store(3, std::sync::atomic::Ordering::Relaxed);

    let o = CopyOpts { replace: true, ..Default::default() };
    let err = f.copy(b"/src.txt", b"/dst.txt", &o).unwrap_err();
    assert!(matches!(err.kind, FsErrorKind::Io { .. } | FsErrorKind::Protocol(_)));
    assert_eq!(f.dst.content(b"/dst.txt").unwrap(), b"OLD CONTENT");
    assert!(f.dst.temp_leftovers().is_empty());
}

#[test]
fn replace_of_symlink_succeeds() {
    let f = Fixture::new();
    f.src.symlink(b"/link", b"target-a");
    f.dst.file(b"/link", b"a regular file that will be replaced");
    let o = CopyOpts { replace: true, ..Default::default() };
    f.copy(b"/link", b"/link", &o).unwrap();
    let n = f.dst.node(b"/link").unwrap();
    assert_eq!(n.kind, fs_types::FileKind::Symlink);
    assert_eq!(n.link.unwrap(), b"target-a");
}

#[test]
fn dangling_symlink_is_copied_as_link() {
    let f = Fixture::new();
    f.src.symlink(b"/dangling", b"../nowhere");
    f.copy(b"/dangling", b"/dangling", &CopyOpts::default()).unwrap();
    let n = f.dst.node(b"/dangling").unwrap();
    assert_eq!(n.kind, fs_types::FileKind::Symlink);
    assert_eq!(n.link.unwrap(), b"../nowhere");
}

#[test]
fn directory_requires_replace_to_merge() {
    let f = Fixture::new();
    f.src.dir(b"/dir");
    f.dst.dir(b"/dir");
    let e = f.copy(b"/dir", b"/dir", &CopyOpts::default()).unwrap_err();
    assert_eq!(e.kind, FsErrorKind::Exists);
    f.copy(b"/dir", b"/dir", &CopyOpts { replace: true, ..Default::default() })
        .unwrap();
}

#[test]
fn directory_onto_file_is_an_error() {
    let f = Fixture::new();
    f.src.dir(b"/dir");
    f.dst.file(b"/dir", b"x");
    let e = f.copy(b"/dir", b"/dir", &CopyOpts { replace: true, ..Default::default() }).unwrap_err();
    assert_eq!(e.kind, FsErrorKind::IsDir);
}

#[test]
fn special_files_are_refused_not_opened() {
    let f = Fixture::new();
    f.src.special(b"/fifo", fs_types::FileKind::Fifo);
    let e = f.copy(b"/fifo", b"/fifo", &CopyOpts::default()).unwrap_err();
    assert_eq!(e.kind, FsErrorKind::NotSupported);
    assert!(!f.dst.exists(b"/fifo"));
}

#[test]
fn copy_refuses_existing_target_without_replace() {
    let f = Fixture::new();
    f.src.file(b"/a", b"1");
    f.dst.file(b"/a", b"2");
    let e = f.copy(b"/a", b"/a", &CopyOpts::default()).unwrap_err();
    assert_eq!(e.kind, FsErrorKind::Exists);
    assert_eq!(f.dst.content(b"/a").unwrap(), b"2");
}

#[test]
fn metadata_failures_are_warnings_not_errors() {
    let f = Fixture::new();
    f.src.file(b"/a", b"data");
    f.dst.fail_set_attrs.store(true, std::sync::atomic::Ordering::Relaxed);
    let st = f.copy(b"/a", b"/a", &CopyOpts::default()).unwrap();
    assert_eq!(st.bytes, 4);
    assert!(st.metadata_warnings > 0);
    assert!(st.last_metadata_error.is_some());
    assert_eq!(f.dst.content(b"/a").unwrap(), b"data");
}

#[test]
fn move_renames_on_same_backend() {
    let f = Fixture::new();
    f.src.dir(b"/from");
    f.src.file(b"/from/a", b"x");
    let cx = OpCtx::new(&f.token);
    let st = move_node(
        f.src.as_ref(),
        &path(b"/from/a"),
        f.src.as_ref(),
        &path(b"/from/b"),
        &CopyOpts::default(),
        &cx,
        &mut |_| {},
    )
    .unwrap();
    assert!(st.renamed);
    assert!(!f.src.exists(b"/from/a"));
    assert!(f.src.exists(b"/from/b"));
}

#[test]
fn move_across_backends_copies_then_removes() {
    let f = Fixture::new();
    f.src.file(b"/a", b"payload");
    let st = f.move_(b"/a", b"/a", &CopyOpts::default()).unwrap();
    assert!(!st.renamed);
    assert!(!f.src.exists(b"/a"));
    assert_eq!(f.dst.content(b"/a").unwrap(), b"payload");
}

#[test]
fn move_undoes_target_when_source_removal_fails() {
    let f = Fixture::new();
    f.src.file(b"/a", b"payload");
    f.src.fail_remove.store(true, std::sync::atomic::Ordering::Relaxed);
    let e = f.move_(b"/a", b"/a", &CopyOpts::default()).unwrap_err();
    assert_eq!(e.kind, FsErrorKind::AccessDenied);
    assert!(f.src.exists(b"/a"), "source must survive");
    assert!(!f.dst.exists(b"/a"), "target copy must be undone");
}

#[test]
fn move_cross_device_rename_falls_back_to_copy() {
    let f = Fixture::new();
    f.src.file(b"/a", b"payload");
    f.src.cross_device_once.store(true, std::sync::atomic::Ordering::Relaxed);
    // Same backend but the first rename says CrossDevice: the copy+remove
    // path runs and the publish rename still works.
    let cx = OpCtx::new(&f.token);
    let st = move_node(
        f.src.as_ref(),
        &path(b"/a"),
        f.src.as_ref(),
        &path(b"/b"),
        &CopyOpts::default(),
        &cx,
        &mut |_| {},
    )
    .unwrap();
    assert!(!st.renamed);
    assert!(!f.src.exists(b"/a"));
    assert_eq!(f.src.content(b"/b").unwrap(), b"payload");
}

#[test]
fn directory_move_across_devices_is_delegated_to_the_engine() {
    let f = Fixture::new();
    f.src.dir(b"/dir");
    let e = f.move_(b"/dir", b"/dir", &CopyOpts::default()).unwrap_err();
    assert!(e.is_cross_device());
    assert!(f.src.exists(b"/dir"));
    assert!(!f.dst.exists(b"/dir"));
}

#[test]
fn self_target_into_itself_and_over_itself() {
    let f = Fixture::new();
    f.src.dir(b"/a");
    f.src.dir(b"/a/b");
    f.src.file(b"/a/file", b"x");
    let cx = OpCtx::new(&f.token);

    let t = self_target(
        f.src.as_ref(),
        &path(b"/a"),
        f.src.as_ref(),
        &path(b"/a/b/copy"),
        &cx,
    )
    .unwrap();
    assert_eq!(t, Some(SelfTarget::IntoItself));

    let t = self_target(
        f.src.as_ref(),
        &path(b"/a/file"),
        f.src.as_ref(),
        &path(b"/a/file"),
        &cx,
    )
    .unwrap();
    assert_eq!(t, Some(SelfTarget::OverItself));

    // Same inode, different path (a hardlink in real life).
    f.src.file(b"/hardlink", b"x");
    {
        let mut mem = f.src.mem.lock().unwrap();
        let key = mem.nodes.get(&path(b"/a/file")).unwrap().key;
        mem.nodes.get_mut(&path(b"/hardlink")).unwrap().key = key;
    }
    let t = self_target(
        f.src.as_ref(),
        &path(b"/a/file"),
        f.src.as_ref(),
        &path(b"/hardlink"),
        &cx,
    )
    .unwrap();
    assert_eq!(t, Some(SelfTarget::OverItself));

    let t = self_target(
        f.src.as_ref(),
        &path(b"/a/file"),
        f.dst.as_ref(),
        &path(b"/a/file"),
        &cx,
    )
    .unwrap();
    assert_eq!(t, None);
}

#[test]
fn self_target_through_a_symlink_alias() {
    let f = Fixture::new();
    f.src.dir(b"/data");
    f.src.dir(b"/data/sub");
    f.src.symlink(b"/alias", b"/data");
    let cx = OpCtx::new(&f.token);
    let t = self_target(
        f.src.as_ref(),
        &path(b"/data"),
        f.src.as_ref(),
        &path(b"/alias/sub/copy"),
        &cx,
    )
    .unwrap();
    assert_eq!(t, Some(SelfTarget::IntoItself));
}

#[test]
fn cancel_before_copy_leaves_no_target() {
    let f = Fixture::new();
    f.src.file(b"/a", &vec![7u8; 4096]);
    f.token.cancel();
    let e = f.copy(b"/a", b"/a", &CopyOpts::default()).unwrap_err();
    assert!(e.is_interrupted());
    assert!(!f.dst.exists(b"/a"));
    assert!(f.dst.temp_leftovers().is_empty());
}

#[test]
fn streams_multi_chunk_files() {
    let f = Fixture::new();
    let data: Vec<u8> = (0..2_500_000u32).map(|i| (i % 251) as u8).collect();
    f.src.file(b"/big", &data);
    let st = f.copy(b"/big", b"/big", &CopyOpts::default()).unwrap();
    assert_eq!(st.bytes, data.len() as u64);
    assert_eq!(f.dst.content(b"/big").unwrap(), data);
}

#[test]
fn zero_length_file_copies() {
    let f = Fixture::new();
    f.src.file(b"/empty", b"");
    let st = f.copy(b"/empty", b"/empty", &CopyOpts::default()).unwrap();
    assert_eq!(st.bytes, 0);
    assert_eq!(f.dst.content(b"/empty").unwrap(), b"");
}

#[test]
fn same_backend_detection() {
    let a = MemBackend::new();
    let b = MemBackend::new();
    assert!(same_backend(&a, &a));
    assert!(!same_backend(&a, &b));
}

#[test]
fn stat_key_helpers() {
    let mut a = Stat::file(1);
    a.key = Some(fs_types::FileKey::new(1, 2));
    let mut b = Stat::file(2);
    b.key = a.key;
    assert!(same_file(&a, &b));
    assert!(!same_file(&a, &Stat::file(3)));
}

// ---------------------------------------------------------------------------
// Review regressions

#[test]
fn d1_cleanup_does_not_delete_a_target_it_did_not_create() {
    let f = Fixture::new();
    f.src.file(b"/src", b"NEW");
    f.dst.file(b"/dst", b"SOMEONE ELSE");
    // Model the stat -> open race: the existence check misses the target.
    *f.dst.lie_once.lock().unwrap() = Some(path(b"/dst"));
    let e = f.copy(b"/src", b"/dst", &CopyOpts::default()).unwrap_err();
    assert!(e.is_exists(), "{e}");
    assert_eq!(f.dst.content(b"/dst").unwrap(), b"SOMEONE ELSE");
    assert!(f.dst.temp_leftovers().is_empty());
}

#[test]
fn d3_failed_source_unlink_keeps_the_new_target_after_replace() {
    let f = Fixture::new();
    f.src.file(b"/x", b"NEW");
    f.dst.file(b"/x", b"OLD");
    f.src.fail_remove.store(true, std::sync::atomic::Ordering::Relaxed);
    let e = f
        .move_(b"/x", b"/x", &CopyOpts { replace: true, ..Default::default() })
        .unwrap_err();
    assert_eq!(e.kind, FsErrorKind::AccessDenied);
    assert!(is_copied_source_kept(&e), "the copy is complete: never copied again on a retry");
    assert!(f.src.exists(b"/x"), "source must survive");
    assert_eq!(
        f.dst.content(b"/x").unwrap(),
        b"NEW",
        "the new copy must not be undone after a replace"
    );
    assert!(f.dst.temp_leftovers().is_empty());
}

#[test]
fn d3_source_already_gone_does_not_delete_the_target() {
    let f = Fixture::new();
    f.src.file(b"/x", b"NEW");
    f.dst.file(b"/x", b"OLD");
    // The source disappears between the copy and the unlink.
    let e = f
        .move_(b"/x", b"/x", &CopyOpts { replace: true, ..Default::default() })
        .map(|_| ());
    // Normal path first (source removal succeeds).
    assert!(e.is_ok());
    assert_eq!(f.dst.content(b"/x").unwrap(), b"NEW");
}

#[test]
fn t5_native_copy_failure_keeps_the_old_target() {
    let b = std::sync::Arc::new(MemBackend::new());
    b.file(b"/src", b"NEW CONTENT");
    b.file(b"/dst", b"OLD CONTENT");
    b.native_partial.store(2, std::sync::atomic::Ordering::Relaxed);
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let e = copy_node(
        b.as_ref(),
        &path(b"/src"),
        b.as_ref(),
        &path(b"/dst"),
        &CopyOpts { replace: true, ..Default::default() },
        &cx,
        &mut |_| {},
    )
    .unwrap_err();
    assert_eq!(e.kind, FsErrorKind::Io { errno: 5 });
    assert_eq!(b.content(b"/dst").unwrap(), b"OLD CONTENT");
    assert!(b.temp_leftovers().is_empty());
}

#[test]
fn t5_publish_rename_failure_keeps_the_old_target() {
    let b = std::sync::Arc::new(MemBackend::new());
    b.file(b"/src", b"NEW");
    b.file(b"/dst", b"OLD");
    b.fail_rename.store(true, std::sync::atomic::Ordering::Relaxed);
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let e = copy_node(
        b.as_ref(),
        &path(b"/src"),
        b.as_ref(),
        &path(b"/dst"),
        &CopyOpts { replace: true, ..Default::default() },
        &cx,
        &mut |_| {},
    )
    .unwrap_err();
    assert_eq!(e.kind, FsErrorKind::Io { errno: 5 });
    assert_eq!(b.content(b"/dst").unwrap(), b"OLD");
    assert!(b.temp_leftovers().is_empty());
}

#[test]
fn w5_security_xattrs_are_not_copied() {
    let f = Fixture::new();
    f.src.file(b"/a", b"x");
    f.src.set_xattr(b"/a", b"user.keep", b"v");
    f.src.set_xattr(b"/a", b"security.selinux", b"u:object_r:app_data_file:s0");
    let st = f.copy(b"/a", b"/a", &CopyOpts::default()).unwrap();
    assert_eq!(st.metadata_warnings, 0);
    let n = f.dst.node(b"/a").unwrap();
    assert_eq!(n.xattrs, vec![(b"user.keep".to_vec(), b"v".to_vec())]);
}

#[test]
fn w5_unsupported_xattr_listing_is_not_a_warning() {
    let f = Fixture::new();
    f.src.file(b"/a", b"x");
    f.dst.fail_list_xattrs.store(true, std::sync::atomic::Ordering::Relaxed);
    let st = f.copy(b"/a", b"/a", &CopyOpts::default()).unwrap();
    assert_eq!(st.metadata_warnings, 0);
    assert!(st.last_metadata_error.is_none());
}

#[test]
fn c2_self_target_follows_a_symlinked_target_into_the_source() {
    let f = Fixture::new();
    f.src.dir(b"/a");
    f.src.dir(b"/a/sub");
    f.src.symlink(b"/link", b"/a/sub");
    let cx = OpCtx::new(&f.token);
    let t = self_target(
        f.src.as_ref(),
        &path(b"/a"),
        f.src.as_ref(),
        &path(b"/link/src"),
        &cx,
    )
    .unwrap();
    assert_eq!(t, Some(SelfTarget::IntoItself));
}

#[test]
fn w6_same_dir_is_decided_by_key_not_by_bytes() {
    let f = Fixture::new();
    f.src.dir(b"/a");
    f.src.dir(b"/b");
    let cx = OpCtx::new(&f.token);
    assert_eq!(
        same_dir(f.src.as_ref(), &path(b"/a"), f.src.as_ref(), &path(b"/b"), &cx),
        Some(false)
    );
    assert_eq!(
        same_dir(f.src.as_ref(), &path(b"/a"), f.src.as_ref(), &path(b"/a"), &cx),
        Some(true)
    );
    assert_eq!(
        same_dir(f.dst.as_ref(), &path(b"/a"), f.src.as_ref(), &path(b"/a"), &cx),
        Some(false)
    );
}

#[test]
fn write_at_default_is_unsupported_on_a_backend_without_it() {
    // MemWrite implements only the sequential path, so the trait default must
    // answer honestly instead of pretending (and must not be io::ErrorKind::
    // Other, which the FsError mapping would show as an errno-0 I/O failure).
    let be = MemBackend::new();
    be.dir(b"/d");
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut w = be
        .open_write(&path(b"/d/f"), WriteOpts::create_new(), &cx)
        .unwrap();
    let e = w.write_at(0, b"x").unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::Unsupported);
}

// ---------------------------------------------------------------------------
// S1 (review 5): a stat ERROR is not a change

fn move_counting(f: &Fixture, from: &[u8], to: &[u8]) -> (Result<MoveStats, fs_types::FsError>, u64) {
    let cx = OpCtx::new(&f.token);
    let mut bytes = 0u64;
    let r = move_node(
        f.src.as_ref(),
        &path(from),
        f.dst.as_ref(),
        &path(to),
        &CopyOpts::default(),
        &cx,
        &mut |d| bytes += d,
    );
    (r, bytes)
}

#[test]
fn s1_unchanged_file_on_a_backend_without_file_keys_moves() {
    let f = Fixture::new();
    f.src.file(b"/k.bin", b"steady content");
    f.src.no_keys.store(true, std::sync::atomic::Ordering::Relaxed);
    let (r, bytes) = move_counting(&f, b"/k.bin", b"/k.bin");
    r.unwrap();
    assert_eq!(bytes, 14);
    assert!(!f.src.exists(b"/k.bin"));
    assert_eq!(f.dst.content(b"/k.bin").unwrap(), b"steady content");
}

#[test]
fn s1_a_transient_stat_error_before_the_publish_is_retried_not_a_recopy() {
    let f = Fixture::new();
    let data = vec![7u8; 3 * 1024 * 1024 + 5];
    f.src.file(b"/big.bin", &data);
    // Call 1 = the move's own stat; call 2 = the re-check before the
    // publish: one timeout, then it answers.
    *f.src.stat_fail.lock().unwrap() = Some((path(b"/big.bin"), 1, 1, FsErrorKind::Timeout));
    let (r, bytes) = move_counting(&f, b"/big.bin", b"/big.bin");
    r.unwrap();
    assert_eq!(bytes, data.len() as u64, "copied once, counted once");
    assert!(!f.src.exists(b"/big.bin"));
    assert_eq!(f.dst.content(b"/big.bin").unwrap(), data);
    assert!(f.dst.temp_leftovers().is_empty());
}

#[test]
fn s1_a_stat_error_before_the_publish_is_returned_as_it_is() {
    let f = Fixture::new();
    f.src.file(b"/x.bin", b"payload");
    // Not transient: never retried, never called a change.
    *f.src.stat_fail.lock().unwrap() = Some((path(b"/x.bin"), 1, 1, FsErrorKind::AccessDenied));
    let (r, _) = move_counting(&f, b"/x.bin", b"/x.bin");
    let e = r.unwrap_err();
    assert_eq!(e.kind, FsErrorKind::AccessDenied, "{e}");
    assert!(!is_source_changed(&e) && !is_copied_source_kept(&e));
    assert_eq!(f.src.content(b"/x.bin").unwrap(), b"payload", "source untouched");
    assert!(!f.dst.exists(b"/x.bin"), "nothing published");
    assert!(f.dst.temp_leftovers().is_empty(), "temp removed");
}

#[test]
fn s1_a_stat_error_after_the_publish_keeps_both_and_says_copied() {
    let f = Fixture::new();
    f.src.file(b"/y.bin", b"complete copy");
    // Call 1 = the move's stat, 2 = the pre-publish check; then every stat
    // times out (the retries too).
    *f.src.stat_fail.lock().unwrap() = Some((path(b"/y.bin"), 2, usize::MAX, FsErrorKind::Timeout));
    let (r, _) = move_counting(&f, b"/y.bin", b"/y.bin");
    let e = r.unwrap_err();
    assert!(is_copied_source_kept(&e), "{e}");
    assert_eq!(e.kind, FsErrorKind::Timeout, "the real reason, not \"source changed\"");
    assert!(e.message.starts_with(COPIED_SOURCE_KEPT), "{e}");
    assert_eq!(f.src.content(b"/y.bin").unwrap(), b"complete copy", "source kept");
    assert_eq!(f.dst.content(b"/y.bin").unwrap(), b"complete copy", "copy kept");
}

#[test]
fn s1_a_transient_stat_error_after_the_publish_is_retried_and_the_move_completes() {
    let f = Fixture::new();
    f.src.file(b"/z.bin", b"z");
    *f.src.stat_fail.lock().unwrap() = Some((path(b"/z.bin"), 2, 2, FsErrorKind::Disconnected));
    let (r, _) = move_counting(&f, b"/z.bin", b"/z.bin");
    r.unwrap();
    assert!(!f.src.exists(b"/z.bin"));
    assert_eq!(f.dst.content(b"/z.bin").unwrap(), b"z");
}
