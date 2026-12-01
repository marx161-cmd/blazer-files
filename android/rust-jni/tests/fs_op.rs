//! Host tests for `blazer_fs_op` (task 3c): the one-shot filesystem operations
//! the provider's `createDocument`/`deleteDocument`/`renameDocument`/
//! `moveDocument` need — mkdir, exclusive create, single-node remove and a
//! rename inside one backend.
//!
//! Same style as `tests/doc.rs`: the exported C ABI is called directly, so the
//! whole bridge is exercised without a JVM.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use blazer_fs_core::abi::*;
use blazer_fs_core::ctx::{encode_local_location, Ctx};
use fs_types::FsErrorKind;

// ---------------------------------------------------------------------------
// Helpers

fn test_root(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/testdata")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn path_bytes(p: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    p.as_os_str().as_bytes().to_vec()
}

fn local(p: &Path) -> Vec<u8> {
    encode_local_location(&path_bytes(p))
}

/// Tag 2: the same path, served by `blazer-rootd` as uid 0.
fn root(p: &Path) -> Vec<u8> {
    let mut out = vec![2u8];
    out.extend_from_slice(&path_bytes(p));
    out
}

/// Tag 3: a network place (`spec_len u16` + spec + path), decoded without
/// connecting to anything.
fn net(spec: &str, path: &[u8]) -> Vec<u8> {
    let mut out = vec![3u8];
    out.extend_from_slice(&(spec.len() as u16).to_le_bytes());
    out.extend_from_slice(spec.as_bytes());
    out.extend_from_slice(path);
    out
}

fn error_text() -> String {
    let len = blazer_last_error_text_len();
    let mut buf = vec![0u8; len];
    let n = blazer_last_error(buf.as_mut_ptr(), buf.len());
    buf.truncate(n);
    String::from_utf8_lossy(&buf).into_owned()
}

fn op(ctx: *mut Ctx, kind: i32, loc: &[u8], other: Option<&[u8]>, mode: i32) -> i32 {
    let (ptr, len) = match other {
        Some(o) => (o.as_ptr(), o.len()),
        None => (std::ptr::null(), 0),
    };
    blazer_fs_op(ctx, kind, loc.as_ptr(), loc.len(), ptr, len, mode)
}

fn negative(code: FsErrorKind) -> i32 {
    -code.code()
}

/// True when the last error is the **transport's** own failure rather than a
/// typed refusal from this layer: `io` (a connection error, ECONNREFUSED
/// included), `timeout` or `disconnected`.  The text starts with the class name
/// (`FsErrorKind::name()` + ": "), so no particular errno is pinned — only the
/// class a failed connect must land in.
fn is_transport_failure(text: &str) -> bool {
    let text = text.to_lowercase();
    text.starts_with("io:") || text.starts_with("timeout:") || text.starts_with("disconnected:")
}

/// Register an SFTP place the way the provider does, so a location for it can
/// resolve credentials and actually reach its transport.  Without this the
/// registry refuses the location itself ("no network place is configured"),
/// which would make a "reaches the transport" test green for the wrong reason.
fn register_sftp(ctx: *mut Ctx, id: u32, spec: &str) {
    // `credentials()` requires an identity path even for `none` auth (an SMB
    // place ignores it); the file is only read at the key step, after the
    // connect, so /dev/null is enough for a test that never gets that far.
    let identity = b"/dev/null";
    let rc = blazer_net_place_set(
        ctx,
        id,
        spec.as_ptr(),
        spec.len(),
        identity.as_ptr(),
        identity.len(),
        std::ptr::null(),
        0,
        std::ptr::null(),
        0,
    );
    assert_eq!(rc, 0, "registering {spec} failed: {}", error_text());
}

fn ctx_with_rootd() -> *mut Ctx {
    std::env::set_var("BLAZER_ROOTD_NO_SU", "1");
    let ctx = blazer_ctx_new(1);
    assert!(!ctx.is_null());
    let daemon = path_bytes(Path::new(env!("CARGO_BIN_EXE_blazer-rootd")));
    assert_eq!(blazer_set_rootd_path(ctx, daemon.as_ptr(), daemon.len()), 0);
    ctx
}

// ---------------------------------------------------------------------------
// create file

#[test]
fn creating_a_file_is_exclusive_and_leaves_it_empty() {
    let dir = test_root("fsop_create");
    let ctx = blazer_ctx_new(1);
    let target = dir.join("new.txt");
    let loc = local(&target);

    assert_eq!(op(ctx, FS_OP_CREATE_FILE, &loc, None, 0), 0, "{}", error_text());
    assert!(target.exists(), "the create must produce the document");
    assert_eq!(fs::metadata(&target).unwrap().len(), 0, "a new document starts empty");
    assert!(fs::metadata(&target).unwrap().is_file());

    // Exclusive: a second create of the same name is refused and the existing
    // bytes are untouched (a plain create would truncate or replace them).
    fs::write(&target, b"keep me").unwrap();
    assert_eq!(op(ctx, FS_OP_CREATE_FILE, &loc, None, 0), negative(FsErrorKind::Exists));
    assert_eq!(fs::read(&target).unwrap(), b"keep me");

    // A missing parent is the backend's NotFound, never a silent success.
    let missing = local(&dir.join("no-such-dir").join("x.txt"));
    assert_eq!(op(ctx, FS_OP_CREATE_FILE, &missing, None, 0), negative(FsErrorKind::NotFound));

    blazer_ctx_free(ctx);
}

#[test]
fn creating_a_file_takes_the_requested_mode_bits() {
    let dir = test_root("fsop_create_mode");
    let ctx = blazer_ctx_new(1);
    let target = dir.join("mode.txt");
    let loc = local(&target);

    // 0600 before the umask; the umask can only clear bits, so the group and
    // other bits must be 0 whatever it is.
    assert_eq!(op(ctx, FS_OP_CREATE_FILE, &loc, None, 0o600), 0, "{}", error_text());
    let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode & 0o077, 0, "0600 must not leave group/other bits: {mode:o}");

    blazer_ctx_free(ctx);
}

// ---------------------------------------------------------------------------
// mkdir

#[test]
fn mkdir_creates_one_directory_and_refuses_an_existing_name() {
    let dir = test_root("fsop_mkdir");
    let ctx = blazer_ctx_new(1);
    let target = dir.join("folder");
    let loc = local(&target);

    assert_eq!(op(ctx, FS_OP_MKDIR, &loc, None, 0), 0, "{}", error_text());
    assert!(target.is_dir());

    assert_eq!(op(ctx, FS_OP_MKDIR, &loc, None, 0), negative(FsErrorKind::Exists));
    assert!(target.is_dir());

    // A file in the way is `Exists` too, and the file survives.
    let file = dir.join("plain.txt");
    fs::write(&file, b"x").unwrap();
    assert_eq!(op(ctx, FS_OP_MKDIR, &local(&file), None, 0), negative(FsErrorKind::Exists));
    assert_eq!(fs::read(&file).unwrap(), b"x");

    blazer_ctx_free(ctx);
}

// ---------------------------------------------------------------------------
// remove

#[test]
fn remove_deletes_a_file_and_an_empty_directory() {
    let dir = test_root("fsop_remove");
    let ctx = blazer_ctx_new(1);

    let file = dir.join("gone.txt");
    fs::write(&file, b"x").unwrap();
    assert_eq!(op(ctx, FS_OP_REMOVE, &local(&file), None, 0), 0, "{}", error_text());
    assert!(!file.exists());

    let empty = dir.join("empty");
    fs::create_dir(&empty).unwrap();
    assert_eq!(op(ctx, FS_OP_REMOVE, &local(&empty), None, 0), 0, "{}", error_text());
    assert!(!empty.exists());

    // Removing something that is not there is the typed NotFound, not success.
    assert_eq!(op(ctx, FS_OP_REMOVE, &local(&file), None, 0), negative(FsErrorKind::NotFound));

    blazer_ctx_free(ctx);
}

#[test]
fn remove_refuses_a_non_empty_directory_and_changes_nothing() {
    let dir = test_root("fsop_remove_nonempty");
    let ctx = blazer_ctx_new(1);

    let folder = dir.join("full");
    fs::create_dir(&folder).unwrap();
    let child = folder.join("child.txt");
    fs::write(&child, b"data").unwrap();

    let code = op(ctx, FS_OP_REMOVE, &local(&folder), None, 0);
    assert_eq!(code, negative(FsErrorKind::NotEmpty), "{}", error_text());
    assert!(folder.is_dir(), "a refused delete must leave the directory");
    assert_eq!(fs::read(&child).unwrap(), b"data", "and its content");

    blazer_ctx_free(ctx);
}

#[test]
fn remove_unlinks_a_symlink_and_never_its_target() {
    use std::os::unix::fs::symlink;
    let dir = test_root("fsop_remove_link");
    let ctx = blazer_ctx_new(1);

    let target = dir.join("target.txt");
    fs::write(&target, b"data").unwrap();
    let link = dir.join("link.txt");
    symlink(&target, &link).unwrap();

    assert_eq!(op(ctx, FS_OP_REMOVE, &local(&link), None, 0), 0, "{}", error_text());
    assert!(!link.exists());
    assert_eq!(fs::read(&target).unwrap(), b"data", "the target is untouched");

    blazer_ctx_free(ctx);
}

// ---------------------------------------------------------------------------
// rename

#[test]
fn rename_moves_a_file_inside_one_backend() {
    let dir = test_root("fsop_rename");
    let ctx = blazer_ctx_new(1);

    let from = dir.join("from.txt");
    let to = dir.join("to.txt");
    fs::write(&from, b"content").unwrap();

    assert_eq!(
        op(ctx, FS_OP_RENAME, &local(&from), Some(&local(&to)), 0),
        0,
        "{}",
        error_text()
    );
    assert!(!from.exists());
    assert_eq!(fs::read(&to).unwrap(), b"content");

    // Into another directory, still the same backend.
    let sub = dir.join("sub");
    fs::create_dir(&sub).unwrap();
    let moved = sub.join("to.txt");
    assert_eq!(
        op(ctx, FS_OP_RENAME, &local(&to), Some(&local(&moved)), 0),
        0,
        "{}",
        error_text()
    );
    assert_eq!(fs::read(&moved).unwrap(), b"content");

    blazer_ctx_free(ctx);
}

#[test]
fn rename_onto_an_existing_name_is_refused_and_replaces_nothing() {
    let dir = test_root("fsop_rename_exists");
    let ctx = blazer_ctx_new(1);

    let from = dir.join("from.txt");
    let to = dir.join("to.txt");
    fs::write(&from, b"source").unwrap();
    fs::write(&to, b"destination").unwrap();

    assert_eq!(
        op(ctx, FS_OP_RENAME, &local(&from), Some(&local(&to)), 0),
        negative(FsErrorKind::Exists)
    );
    assert_eq!(fs::read(&from).unwrap(), b"source", "the source was not lost");
    assert_eq!(fs::read(&to).unwrap(), b"destination", "the target was not replaced");

    blazer_ctx_free(ctx);
}

#[test]
fn rename_without_a_destination_is_refused() {
    let dir = test_root("fsop_rename_nodest");
    let ctx = blazer_ctx_new(1);
    let from = dir.join("from.txt");
    fs::write(&from, b"x").unwrap();

    assert_eq!(
        op(ctx, FS_OP_RENAME, &local(&from), None, 0),
        negative(FsErrorKind::InvalidName)
    );
    assert!(from.exists());
    blazer_ctx_free(ctx);
}

#[test]
fn rename_across_two_backends_is_cross_device_not_a_silent_copy() {
    let dir = test_root("fsop_rename_cross");
    let ctx = ctx_with_rootd();

    let from = dir.join("from.txt");
    fs::write(&from, b"content").unwrap();

    // The same path bytes, two backends: the local route and the daemon.  A
    // rename cannot be served by either alone, so it must be CrossDevice (the
    // caller falls back to copy+delete *itself*, later — never here).
    assert_eq!(
        op(ctx, FS_OP_RENAME, &local(&from), Some(&root(&from)), 0),
        negative(FsErrorKind::CrossDevice)
    );
    assert_eq!(fs::read(&from).unwrap(), b"content");
    blazer_ctx_free(ctx);
}

// ---------------------------------------------------------------------------
// The daemon (the provider's main path for root kinds)

#[test]
fn create_rename_and_remove_work_through_the_daemon() {
    let dir = test_root("fsop_root");
    let ctx = ctx_with_rootd();

    // mkdir as uid 0 (the test process here; the daemon's uid in production).
    let folder = dir.join("made-by-daemon");
    assert_eq!(op(ctx, FS_OP_MKDIR, &root(&folder), None, 0), 0, "{}", error_text());
    assert!(folder.is_dir());

    // create: empty, exclusive, and durable (finish ran).
    let file = folder.join("file.txt");
    assert_eq!(op(ctx, FS_OP_CREATE_FILE, &root(&file), None, 0), 0, "{}", error_text());
    assert_eq!(fs::metadata(&file).unwrap().len(), 0);
    assert_eq!(
        op(ctx, FS_OP_CREATE_FILE, &root(&file), None, 0),
        negative(FsErrorKind::Exists),
        "a second create is refused"
    );

    // rename through the daemon.
    let renamed = folder.join("renamed.txt");
    assert_eq!(
        op(ctx, FS_OP_RENAME, &root(&file), Some(&root(&renamed)), 0),
        0,
        "{}",
        error_text()
    );
    assert!(renamed.exists() && !file.exists());

    // remove a file, then the (now empty) directory.
    assert_eq!(op(ctx, FS_OP_REMOVE, &root(&renamed), None, 0), 0, "{}", error_text());
    assert!(!renamed.exists());
    assert_eq!(op(ctx, FS_OP_REMOVE, &root(&folder), None, 0), 0, "{}", error_text());
    assert!(!folder.exists());

    // A non-empty directory is still `NotEmpty` through the daemon.
    let full = dir.join("full");
    fs::create_dir(&full).unwrap();
    fs::write(full.join("child"), b"x").unwrap();
    assert_eq!(
        op(ctx, FS_OP_REMOVE, &root(&full), None, 0),
        negative(FsErrorKind::NotEmpty)
    );

    // Review 3c T1: a rename onto an existing name is refused **through the
    // daemon** too — the provider's main write path — and neither file is
    // touched.  This is where a silent replace would be data loss, so the
    // daemon's `RENAME_NOREPLACE` needs its own pin.
    let source = dir.join("source.txt");
    let existing = dir.join("existing.txt");
    fs::write(&source, b"source").unwrap();
    fs::write(&existing, b"destination").unwrap();
    assert_eq!(
        op(ctx, FS_OP_RENAME, &root(&source), Some(&root(&existing)), 0),
        negative(FsErrorKind::Exists),
        "{}",
        error_text()
    );
    assert_eq!(fs::read(&source).unwrap(), b"source", "the source was not lost");
    assert_eq!(
        fs::read(&existing).unwrap(),
        b"destination",
        "the destination was not replaced"
    );

    blazer_ctx_free(ctx);
}

// ---------------------------------------------------------------------------
// Refusals

#[test]
fn every_op_reaches_a_network_place_now() {
    // Task 6: create, delete and rename on a place are served by this core; the
    // per-transport gate lives in the app (`NetworkWrites`) and the provider
    // asks it before every change.  Loopback port 1 refuses at once, so each op
    // comes back as a **connection-class** failure instead of the typed
    // pre-connect `NotSupported`.  The class is asserted (not just "not
    // NotSupported") so an unrelated typed error cannot keep this green.
    let ctx = blazer_ctx_new(1);
    let spec = "sftp://comrade@127.0.0.1:1";
    register_sftp(ctx, 710, spec);
    let loc = net(spec, b"/home/comrade/x.txt");
    let other = net(spec, b"/home/comrade/y.txt");
    for kind in [FS_OP_MKDIR, FS_OP_CREATE_FILE, FS_OP_REMOVE] {
        let rc = op(ctx, kind, &loc, None, 0);
        assert!(rc < 0, "op {kind} must fail on a refused connection");
        let text = error_text().to_lowercase();
        assert!(is_transport_failure(&text), "op {kind}: expected a transport failure, got: {text}");
        assert!(
            text.contains("refused") || text.contains("connect"),
            "op {kind}: the message should name the connect failure: {text}"
        );
    }
    let rc = op(ctx, FS_OP_RENAME, &loc, Some(&other), 0);
    assert!(rc < 0);
    let text = error_text().to_lowercase();
    assert!(is_transport_failure(&text), "rename: expected a transport failure, got: {text}");
    assert!(
        !text.contains("never run against a server"),
        "the old refusal must be gone: {text}"
    );
    blazer_ctx_free(ctx);
}

#[test]
fn an_unknown_op_is_refused_and_does_nothing() {
    let dir = test_root("fsop_unknown");
    let ctx = blazer_ctx_new(1);
    let file = dir.join("keep.txt");
    fs::write(&file, b"data").unwrap();
    let loc = local(&file);

    assert_eq!(op(ctx, 0, &loc, None, 0), negative(FsErrorKind::NotSupported));
    assert_eq!(op(ctx, 9, &loc, None, 0), negative(FsErrorKind::NotSupported));
    assert_eq!(fs::read(&file).unwrap(), b"data");

    // A closed context and a bad location tag are typed, never a panic.
    blazer_ctx_free(ctx);
    assert!(op(ctx, FS_OP_REMOVE, &loc, None, 0) < 0);

    let ctx = blazer_ctx_new(1);
    let bad = [9u8, b'/'];
    assert_eq!(op(ctx, FS_OP_MKDIR, &bad, None, 0), negative(FsErrorKind::NotSupported));
    blazer_ctx_free(ctx);
}