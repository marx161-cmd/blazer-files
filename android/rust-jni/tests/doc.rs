//! Host tests for the document-handle API (phases 2a read-only, 3b writable).
//!
//! These call the exported C ABI exactly as the JNI layer calls it, so the whole
//! bridge is exercised without a JVM (same style as `tests/host_fixtures.rs`).
//!
//! The root-daemon case costs nothing extra: `cargo test` already builds
//! `blazer-rootd` (`CARGO_BIN_EXE_blazer-rootd`, as `fs-root/tests` does) and the
//! registry factory already honours `BLAZER_ROOTD_NO_SU=1`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use blazer_fs_core::abi::*;
use blazer_fs_core::ctx::{encode_local_location, Ctx};
use fs_types::{FsErrorKind, RootSpec};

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

fn open(ctx: *mut Ctx, loc: &[u8], mode: i32) -> i64 {
    blazer_doc_open(ctx, loc.as_ptr(), loc.len(), mode)
}

/// One positional read into a fresh buffer; returns (result, bytes read).
fn read_at(handle: i64, offset: i64, cap: usize) -> (i32, Vec<u8>) {
    let mut buf = vec![0u8; cap];
    let n = blazer_doc_read(handle, offset, buf.as_mut_ptr(), buf.len());
    if n > 0 {
        buf.truncate(n as usize);
    } else {
        buf.clear();
    }
    (n, buf)
}

fn write_at(handle: i64, offset: i64, data: &[u8]) -> i32 {
    blazer_doc_write(handle, offset, data.as_ptr(), data.len())
}

/// The separate truncation step (fix round: truncation must be the last thing
/// before an fd is handed out, never part of the open).
fn truncate(handle: i64) -> i32 {
    blazer_doc_truncate(handle)
}

fn negative(code: FsErrorKind) -> i64 {
    -(code.code() as i64)
}

/// True when the last error is the **transport's** own failure rather than a
/// typed refusal from this layer: `io` (a connection error, ECONNREFUSED
/// included), `timeout` or `disconnected`.  The error text starts with the
/// class name (`FsErrorKind::name()` + ": "), so this does not have to pin a
/// particular errno — only the class a failed connect must land in.
fn is_transport_failure(text: &str) -> bool {
    let text = text.to_lowercase();
    text.starts_with("io:") || text.starts_with("timeout:") || text.starts_with("disconnected:")
}

// ---------------------------------------------------------------------------
// Local backend

#[test]
fn reads_at_offsets_and_reports_size() {
    let dir = test_root("doc_read");
    let file = dir.join("payload.bin");
    let content: Vec<u8> = (0..100u8).collect();
    fs::write(&file, &content).unwrap();

    let ctx = blazer_ctx_new(1);
    assert!(!ctx.is_null());
    let loc = local(&file);
    let handle = open(ctx, &loc, DOC_MODE_READ);
    assert!(handle > 0, "open failed: {}", error_text());

    assert_eq!(blazer_doc_size(handle), 100);

    let (n, first) = read_at(handle, 0, 16);
    assert_eq!(n, 16);
    assert_eq!(first, content[0..16].to_vec());

    // Positional: the same offset twice returns the same bytes (no shared
    // cursor is advanced).
    let (_, again) = read_at(handle, 0, 16);
    assert_eq!(again, first);

    let (n, mid) = read_at(handle, 50, 16);
    assert_eq!(n, 16);
    assert_eq!(mid, content[50..66].to_vec());

    // A read that would cross EOF is short, not an error.
    let (n, tail) = read_at(handle, 95, 16);
    assert_eq!(n, 5);
    assert_eq!(tail, content[95..100].to_vec());

    // At and past EOF: 0 bytes, no error set.
    assert_eq!(read_at(handle, 100, 16).0, 0);
    assert_eq!(read_at(handle, 1000, 16).0, 0);
    assert_eq!(blazer_last_error_code(), 0, "EOF must not set an error");

    // A zero-length read is 0, not an error.
    assert_eq!(read_at(handle, 0, 0).0, 0);
    assert_eq!(blazer_last_error_code(), 0);

    // A read-only handle refuses the write paths with a typed error instead of
    // pretending: nothing was opened for writing.
    assert_eq!(write_at(handle, 0, b"x"), -FsErrorKind::NotSupported.code());
    assert_eq!(blazer_doc_fsync(handle), -FsErrorKind::NotSupported.code());
    assert_eq!(fs::read(&file).unwrap(), content, "a refused write changed nothing");

    // Close once; a second close and every later call are typed errors.
    assert_eq!(blazer_doc_close(handle), 0);
    assert_ne!(blazer_doc_close(handle), 0);
    assert_eq!(blazer_last_error_code(), FsErrorKind::NotFound.code());
    assert_eq!(read_at(handle, 0, 8).0, -FsErrorKind::NotFound.code());
    assert_eq!(write_at(handle, 0, b"x"), -FsErrorKind::NotFound.code());
    assert_eq!(blazer_doc_fsync(handle), -FsErrorKind::NotFound.code());
    // -1 is both "unknown" and "-NotFound": the error code disambiguates.
    assert_eq!(blazer_doc_size(handle), -1);
    assert_eq!(blazer_last_error_code(), FsErrorKind::NotFound.code());

    blazer_ctx_free(ctx);
}

#[test]
fn open_errors_are_typed_and_never_panic() {
    let dir = test_root("doc_open_errors");
    let ctx = blazer_ctx_new(1);
    assert!(!ctx.is_null());

    // A missing file.
    let missing = local(&dir.join("nope.txt"));
    let handle = open(ctx, &missing, DOC_MODE_READ);
    assert_eq!(handle, negative(FsErrorKind::NotFound), "{}", error_text());
    assert!(!error_text().is_empty());

    // A directory is not a document.
    let dir_loc = local(&dir);
    let handle = open(ctx, &dir_loc, DOC_MODE_READ);
    assert_eq!(handle, negative(FsErrorKind::IsDir), "{}", error_text());

    // A write open of something that does not exist is NotFound and creates
    // nothing: creating a document is not part of this phase.
    let absent = dir.join("absent-write.txt");
    let loc = local(&absent);
    let handle = open(ctx, &loc, DOC_MODE_WRITE);
    assert_eq!(handle, negative(FsErrorKind::NotFound), "{}", error_text());
    assert!(!absent.exists(), "a failed write open must not create a file");

    // An unknown mode code is refused, never guessed.
    let file = dir.join("w.txt");
    fs::write(&file, b"x").unwrap();
    let loc = local(&file);
    let handle = open(ctx, &loc, 9);
    assert_eq!(handle, negative(FsErrorKind::InvalidName), "{}", error_text());
    assert!(
        error_text().contains('9'),
        "the message should name the mode: {}",
        error_text()
    );

    // An unknown location tag is refused, never guessed.
    let bad = [9u8, b'/'];
    let handle = blazer_doc_open(ctx, bad.as_ptr(), bad.len(), DOC_MODE_READ);
    assert_eq!(handle, negative(FsErrorKind::NotSupported));

    // An empty location.
    let handle = blazer_doc_open(ctx, std::ptr::null(), 0, DOC_MODE_READ);
    assert_eq!(handle, negative(FsErrorKind::InvalidName));

    // Ids that were never handed out.
    assert_eq!(read_at(4_000_000, 0, 8).0, -FsErrorKind::NotFound.code());
    assert_eq!(write_at(4_000_000, 0, b"x"), -FsErrorKind::NotFound.code());
    assert_eq!(blazer_doc_fsync(4_000_000), -FsErrorKind::NotFound.code());
    assert_eq!(blazer_doc_size(4_000_000), -1);
    assert_eq!(blazer_last_error_code(), FsErrorKind::NotFound.code());
    assert_ne!(blazer_doc_close(4_000_000), 0);

    // A negative offset is a caller bug: a typed error, not a huge read.
    let handle = open(ctx, &loc, DOC_MODE_READ);
    assert!(handle > 0, "{}", error_text());
    assert!(read_at(handle, -1, 8).0 < 0);
    assert_eq!(blazer_last_error_code(), FsErrorKind::InvalidName.code());
    assert_eq!(blazer_doc_close(handle), 0);

    // A negative write offset is refused the same way.
    let handle = open(ctx, &loc, DOC_MODE_READ_WRITE);
    assert!(handle > 0, "{}", error_text());
    assert_eq!(write_at(handle, -1, b"x"), -FsErrorKind::InvalidName.code());
    assert_eq!(blazer_doc_close(handle), 0);

    // A closed context is a typed error on the open.
    blazer_ctx_free(ctx);
    let handle = open(ctx, &loc, DOC_MODE_READ);
    assert!(handle < 0);
    assert_eq!(blazer_last_error_code(), FsErrorKind::NotFound.code());

    // A stale context on read never dereferences anything.
    assert_eq!(read_at(1, 0, 1).0, -FsErrorKind::NotFound.code());
}

// ---------------------------------------------------------------------------
// Local backend, writable

/// Fix round 1 of 3c: the open must never truncate.
///
/// This is the provider's sequence with the handoff abandoned: open `w` (the core
/// does **not** truncate), then close the handle the way `ProviderIo`'s `finally`
/// closes it when the proxy fd cannot be created.  The bytes must still be there —
/// that is the whole point of splitting truncation off the open (F1's last
/// window).  Roots get their own case below, because that is where the proxy fd
/// is.
#[test]
fn a_write_open_and_close_without_truncating_leaves_the_content() {
    let dir = test_root("doc_open_no_truncate");
    let local_file = dir.join("local.bin");
    fs::write(&local_file, b"0123456789").unwrap();

    let ctx = blazer_ctx_new(1);
    assert!(!ctx.is_null());
    let loc = local(&local_file);
    let handle = open(ctx, &loc, DOC_MODE_WRITE);
    assert!(handle > 0, "write open failed: {}", error_text());
    // The size is the size at open: the fd has not been truncated.
    assert_eq!(blazer_doc_size(handle), 10, "the open did not truncate");
    assert_eq!(fs::read(&local_file).unwrap(), b"0123456789", "an open must not truncate");
    assert_eq!(blazer_doc_close(handle), 0, "{}", error_text());
    assert_eq!(
        fs::read(&local_file).unwrap(),
        b"0123456789",
        "an abandoned handoff must leave the file intact"
    );
    blazer_ctx_free(ctx);

    // The same through the daemon.
    std::env::set_var("BLAZER_ROOTD_NO_SU", "1");
    let root_file = dir.join("root.bin");
    fs::write(&root_file, b"0123456789").unwrap();
    let ctx = blazer_ctx_new(1);
    let daemon = path_bytes(Path::new(env!("CARGO_BIN_EXE_blazer-rootd")));
    assert_eq!(blazer_set_rootd_path(ctx, daemon.as_ptr(), daemon.len()), 0);
    let loc = root(&root_file);
    for mode in [DOC_MODE_WRITE, DOC_MODE_READ_WRITE_TRUNCATE] {
        let handle = open(ctx, &loc, mode);
        assert!(handle > 0, "mode {mode}: {}", error_text());
        assert_eq!(blazer_doc_size(handle), 10, "mode {mode}: the open did not truncate");
        assert_eq!(
            fs::read(&root_file).unwrap(),
            b"0123456789",
            "mode {mode}: an open must not truncate"
        );
        assert_eq!(blazer_doc_close(handle), 0, "mode {mode}: {}", error_text());
        assert_eq!(
            fs::read(&root_file).unwrap(),
            b"0123456789",
            "mode {mode}: an abandoned handoff must leave the file intact"
        );
    }
    blazer_ctx_free(ctx);
}

/// The truncating step itself, then the writes a `w` caller makes after it.
#[test]
fn truncating_a_write_handle_empties_it_and_then_writes_land() {
    let dir = test_root("doc_write");
    let file = dir.join("payload.bin");
    fs::write(&file, b"0123456789").unwrap();

    let ctx = blazer_ctx_new(1);
    assert!(!ctx.is_null());
    let loc = local(&file);
    let handle = open(ctx, &loc, DOC_MODE_WRITE);
    assert!(handle > 0, "write open failed: {}", error_text());

    assert_eq!(truncate(handle), 0, "{}", error_text());
    assert_eq!(blazer_last_error_code(), 0);
    // The fd reports the new size from here on.
    assert_eq!(blazer_doc_size(handle), 0);
    assert_eq!(fs::read(&file).unwrap(), b"", "the truncation emptied the file");

    assert_eq!(write_at(handle, 0, b"hello"), 5, "{}", error_text());
    // Past EOF: the gap reads as zeros.
    assert_eq!(write_at(handle, 10, b"XY"), 2, "{}", error_text());
    // A zero-length write is 0, not an error, and does not extend the file.
    assert_eq!(write_at(handle, 100, b""), 0);
    assert_eq!(blazer_last_error_code(), 0);

    assert_eq!(blazer_doc_fsync(handle), 0, "{}", error_text());
    // Sync flushes without closing: the handle still accepts writes.
    assert_eq!(write_at(handle, 5, b"!"), 1, "{}", error_text());
    // The size stays the size at open/truncate; growth is the proxy fd's
    // high-water mark (ProviderIo), never a refreshed stat on a handed-out fd.
    assert_eq!(blazer_doc_size(handle), 0);

    assert_eq!(blazer_doc_close(handle), 0, "close after writes: {}", error_text());
    assert_eq!(blazer_last_error_code(), 0);

    let got = fs::read(&file).unwrap();
    assert_eq!(got.len(), 12);
    assert_eq!(&got[..5], b"hello");
    assert_eq!(&got[5..6], b"!");
    assert_eq!(&got[6..10], &[0u8; 4], "the gap reads as zeros");
    assert_eq!(&got[10..], b"XY");

    // Read the result back through a read handle.
    let read = open(ctx, &loc, DOC_MODE_READ);
    assert!(read > 0, "{}", error_text());
    let (n, bytes) = read_at(read, 0, 64);
    assert_eq!(n, 12);
    assert_eq!(bytes, got);
    assert_eq!(blazer_doc_close(read), 0);

    blazer_ctx_free(ctx);
}

/// A truncation that cannot happen is a typed error and destroys nothing.
#[test]
fn a_failed_truncation_is_typed_and_empties_nothing() {
    let dir = test_root("doc_trunc_missing");
    let file = dir.join("gone.bin");
    fs::write(&file, b"0123456789").unwrap();

    let ctx = blazer_ctx_new(1);
    let loc = local(&file);
    let handle = open(ctx, &loc, DOC_MODE_WRITE);
    assert!(handle > 0, "{}", error_text());

    // The document disappears between the open and the truncation step.
    fs::remove_file(&file).unwrap();
    assert_eq!(truncate(handle), -FsErrorKind::NotFound.code(), "{}", error_text());
    assert!(!file.exists(), "a failed truncation must not create anything");
    // The handle still closes cleanly afterwards: the failure is the
    // truncation's, not the handle's.
    assert_eq!(blazer_doc_close(handle), 0, "{}", error_text());

    blazer_ctx_free(ctx);
}

/// A read-only handle has no truncation: the provider only calls this for a
/// mode it opened for writing.
#[test]
fn a_read_only_handle_refuses_truncate() {
    let dir = test_root("doc_trunc_readonly");
    let file = dir.join("ro.bin");
    fs::write(&file, b"0123456789").unwrap();

    let ctx = blazer_ctx_new(1);
    let loc = local(&file);
    let handle = open(ctx, &loc, DOC_MODE_READ);
    assert!(handle > 0, "{}", error_text());
    assert_eq!(truncate(handle), -FsErrorKind::NotSupported.code(), "{}", error_text());
    assert_eq!(fs::read(&file).unwrap(), b"0123456789");
    assert_eq!(blazer_doc_close(handle), 0);

    // Ids that were never handed out, and a second truncation after close.
    assert_eq!(truncate(9_000_000), -FsErrorKind::NotFound.code());

    blazer_ctx_free(ctx);
}

#[test]
fn read_write_mode_overwrites_inside_the_file_without_truncating() {
    let dir = test_root("doc_rw");
    let file = dir.join("interior.bin");
    fs::write(&file, b"0123456789").unwrap();

    let ctx = blazer_ctx_new(1);
    let loc = local(&file);
    let handle = open(ctx, &loc, DOC_MODE_READ_WRITE);
    assert!(handle > 0, "read+write open failed: {}", error_text());
    assert_eq!(blazer_doc_size(handle), 10, "read+write keeps the content");

    let (n, mid) = read_at(handle, 2, 4);
    assert_eq!(n, 4, "{}", error_text());
    assert_eq!(mid, b"2345".to_vec());

    // Review 3a F2: an overwrite *inside* longer content changes exactly that
    // range.  A "write then truncate at the end of the write" implementation
    // would pass every other test and fail here.
    assert_eq!(write_at(handle, 2, b"LL"), 2, "{}", error_text());
    // The same handle still reads (both directions are open).
    assert_eq!(read_at(handle, 0, 10).1, b"01LL456789".to_vec());
    assert_eq!(blazer_doc_close(handle), 0, "{}", error_text());

    let got = fs::read(&file).unwrap();
    assert_eq!(got, b"01LL456789", "size and tail are unchanged");
    assert_eq!(got.len(), 10);

    blazer_ctx_free(ctx);
}

#[test]
fn a_read_write_open_of_a_missing_document_creates_nothing() {
    let dir = test_root("doc_rw_missing");
    let ctx = blazer_ctx_new(1);
    let absent = dir.join("absent.bin");
    let loc = local(&absent);
    let handle = open(ctx, &loc, DOC_MODE_READ_WRITE_TRUNCATE);
    assert_eq!(handle, negative(FsErrorKind::NotFound), "{}", error_text());
    assert!(!absent.exists());
    blazer_ctx_free(ctx);
}

#[test]
fn append_mode_writes_at_the_end_whatever_the_offset_is() {
    let dir = test_root("doc_append");
    let file = dir.join("append.txt");
    fs::write(&file, b"hello").unwrap();

    let ctx = blazer_ctx_new(1);
    let loc = local(&file);
    let handle = open(ctx, &loc, DOC_MODE_APPEND);
    assert!(handle > 0, "append open failed: {}", error_text());
    assert_eq!(blazer_doc_size(handle), 5, "append keeps the content");

    // O_APPEND semantics: the fd's offset does not place the bytes.
    assert_eq!(write_at(handle, 0, b"!"), 1, "{}", error_text());
    assert_eq!(write_at(handle, 0, b"AB"), 2, "{}", error_text());
    assert_eq!(blazer_doc_close(handle), 0, "{}", error_text());
    assert_eq!(fs::read(&file).unwrap(), b"hello!AB");

    // A plain ("w") open of a *read+write* truncating mode is not append: once
    // the truncation step runs, the content is gone.  Pinned here so the two
    // never get swapped.
    let handle = open(ctx, &loc, DOC_MODE_READ_WRITE_TRUNCATE);
    assert!(handle > 0, "{}", error_text());
    assert_eq!(blazer_doc_size(handle), 8, "rwt does not truncate at open");
    assert_eq!(fs::read(&file).unwrap(), b"hello!AB", "an open alone changed nothing");
    assert_eq!(truncate(handle), 0, "{}", error_text());
    assert_eq!(blazer_doc_size(handle), 0, "the truncation emptied it");
    assert_eq!(blazer_doc_close(handle), 0);
    assert_eq!(fs::read(&file).unwrap(), b"");

    blazer_ctx_free(ctx);
}

#[test]
fn closing_a_write_handle_twice_is_a_typed_error() {
    let dir = test_root("doc_close_twice");
    let file = dir.join("once.txt");
    fs::write(&file, b"x").unwrap();
    let ctx = blazer_ctx_new(1);
    let loc = local(&file);
    let handle = open(ctx, &loc, DOC_MODE_WRITE);
    assert!(handle > 0, "{}", error_text());
    assert_eq!(blazer_doc_close(handle), 0);
    assert_ne!(blazer_doc_close(handle), 0);
    assert_eq!(blazer_last_error_code(), FsErrorKind::NotFound.code());
    assert_eq!(blazer_doc_fsync(handle), -FsErrorKind::NotFound.code());
    blazer_ctx_free(ctx);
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

#[test]
fn a_write_open_on_a_network_place_reaches_the_transport_now() {
    // Task 6: the per-transport write gate lives in the app (`NetworkGate`),
    // not here, so this layer must *try* the place.  The loopback port 1 refuses
    // at once, so the outcome is a **connection failure** — which is the proof
    // the old blanket `NotSupported` is gone.  Asserting the error *class* (not
    // just "not the old code") means a later unrelated typed error cannot keep
    // this test green: only `io` / `timeout` / `disconnected` report a failed
    // transport, and the message must name the connect failure.
    let ctx = blazer_ctx_new(1);
    let spec = "sftp://comrade@127.0.0.1:1";
    register_sftp(ctx, 700, spec);
    let loc = net(spec, b"/home/comrade/x.txt");
    let handle = open(ctx, &loc, DOC_MODE_WRITE);
    assert!(handle < 0, "a refused connection is an error");
    let text = error_text().to_lowercase();
    assert!(
        is_transport_failure(&text),
        "expected a connection-class failure, got: {text}"
    );
    assert!(
        text.contains("refused") || text.contains("connect"),
        "the message should name the connect failure: {text}"
    );
    assert!(
        !text.contains("never run against a server"),
        "the old pre-connect refusal must be gone: {text}"
    );
    blazer_ctx_free(ctx);
}

#[test]
fn an_append_open_on_an_smb_place_is_refused_before_connecting() {
    // Task 6 fix round 1, narrowed in round 3 (item 7): SMB append has no
    // offline proof yet, so a `wa` handle on an SMB place stays a typed
    // `NotSupported`, raised before the registry resolves the place — the
    // `.invalid` address proves no connection was attempted (it would be a
    // timeout, not this message).
    let ctx = blazer_ctx_new(1);
    let spec = "smb://u@example.invalid:445";
    register_sftp(ctx, 701, spec);
    let loc = net(spec, b"/share/x.txt");
    let handle = open(ctx, &loc, DOC_MODE_APPEND);
    assert_eq!(handle, negative(FsErrorKind::NotSupported), "{}", error_text());
    let text = error_text().to_lowercase();
    assert!(text.contains("append"), "the message should name append: {text}");
    assert!(text.contains("smb"), "the message should say where append is missing: {text}");
    blazer_ctx_free(ctx);
}

#[test]
fn an_sftp_append_open_reaches_the_transport() {
    // Round 3 item 7: fs-net's SFTP `open_write` honours append now, so the
    // core no longer refuses it; the open goes to the transport (here a
    // refused port, so a transport failure, not `NotSupported`).
    let ctx = blazer_ctx_new(1);
    let refused = "sftp://comrade@127.0.0.1:1";
    register_sftp(ctx, 702, refused);
    let loc = net(refused, b"/home/comrade/x.txt");
    let handle = open(ctx, &loc, DOC_MODE_APPEND);
    assert!(handle < 0);
    assert_ne!(handle, negative(FsErrorKind::NotSupported), "{}", error_text());
    assert!(
        is_transport_failure(&error_text().to_lowercase()),
        "an SFTP append must try the transport: {}",
        error_text()
    );
    // The other write modes reach it as before.
    let handle = open(ctx, &loc, DOC_MODE_READ_WRITE);
    assert!(handle < 0);
    assert!(is_transport_failure(&error_text().to_lowercase()), "{}", error_text());
    blazer_ctx_free(ctx);
}

// ---------------------------------------------------------------------------
// Review 3b F2: the close/finish contract's missing cases

/// A close without a single write must keep both the bytes and the file.
///
/// `finish` is the "content is complete" contract, and for the provider's
/// in-place handles it must never be the thing that truncates or removes the
/// user's document.  Covered for local `rw` and for the daemon's `rw`/`wa`,
/// which take different paths (`LocalWrite` vs `RootWrite`).
#[test]
fn a_close_without_writes_neither_truncates_nor_removes() {
    let dir = test_root("doc_close_nowrite");
    let local_file = dir.join("local.txt");
    fs::write(&local_file, b"0123456789").unwrap();

    let ctx = blazer_ctx_new(1);
    assert!(!ctx.is_null());
    let loc = local(&local_file);
    let handle = open(ctx, &loc, DOC_MODE_READ_WRITE);
    assert!(handle > 0, "{}", error_text());
    assert_eq!(blazer_doc_size(handle), 10);
    assert_eq!(blazer_doc_close(handle), 0, "{}", error_text());
    assert!(local_file.exists(), "a close without writes must not remove the file");
    assert_eq!(fs::read(&local_file).unwrap(), b"0123456789");
    blazer_ctx_free(ctx);

    std::env::set_var("BLAZER_ROOTD_NO_SU", "1");
    let root_file = dir.join("root.bin");
    fs::write(&root_file, b"0123456789").unwrap();
    let ctx = blazer_ctx_new(1);
    let daemon = path_bytes(Path::new(env!("CARGO_BIN_EXE_blazer-rootd")));
    assert_eq!(blazer_set_rootd_path(ctx, daemon.as_ptr(), daemon.len()), 0);
    let loc = root(&root_file);
    for mode in [DOC_MODE_READ_WRITE, DOC_MODE_APPEND] {
        let handle = open(ctx, &loc, mode);
        assert!(handle > 0, "mode {mode}: {}", error_text());
        assert_eq!(blazer_doc_size(handle), 10, "mode {mode}");
        assert_eq!(blazer_doc_close(handle), 0, "mode {mode}: {}", error_text());
        assert!(root_file.exists(), "mode {mode}: a close without writes removed the file");
        assert_eq!(fs::read(&root_file).unwrap(), b"0123456789", "mode {mode}: truncated");
    }
    blazer_ctx_free(ctx);
}

/// Read-after-write on one `rw` handle, through the daemon: the read half must
/// see what the write half just wrote (two handles over one session).
#[test]
fn a_root_read_write_handle_reads_its_own_write() {
    std::env::set_var("BLAZER_ROOTD_NO_SU", "1");
    let dir = test_root("doc_root_rw_readback");
    let file = dir.join("rw.bin");
    fs::write(&file, b"0123456789").unwrap();

    let ctx = blazer_ctx_new(1);
    let daemon = path_bytes(Path::new(env!("CARGO_BIN_EXE_blazer-rootd")));
    assert_eq!(blazer_set_rootd_path(ctx, daemon.as_ptr(), daemon.len()), 0);
    let loc = root(&file);
    let handle = open(ctx, &loc, DOC_MODE_READ_WRITE);
    assert!(handle > 0, "{}", error_text());
    assert_eq!(write_at(handle, 2, b"LL"), 2, "{}", error_text());
    assert_eq!(read_at(handle, 0, 10).1, b"01LL456789".to_vec());
    assert_eq!(blazer_doc_close(handle), 0, "{}", error_text());
    assert_eq!(fs::read(&file).unwrap(), b"01LL456789");
    blazer_ctx_free(ctx);
}

/// `wa` through the daemon appends wherever the caller points, like
/// `O_APPEND`: the offset is not a place.
#[test]
fn root_append_mode_writes_at_the_end() {
    std::env::set_var("BLAZER_ROOTD_NO_SU", "1");
    let dir = test_root("doc_root_append");
    let file = dir.join("app.bin");
    fs::write(&file, b"hello").unwrap();

    let ctx = blazer_ctx_new(1);
    let daemon = path_bytes(Path::new(env!("CARGO_BIN_EXE_blazer-rootd")));
    assert_eq!(blazer_set_rootd_path(ctx, daemon.as_ptr(), daemon.len()), 0);
    let loc = root(&file);
    let handle = open(ctx, &loc, DOC_MODE_APPEND);
    assert!(handle > 0, "{}", error_text());
    assert_eq!(write_at(handle, 0, b"!"), 1, "{}", error_text());
    assert_eq!(write_at(handle, 0, b"AB"), 2, "{}", error_text());
    assert_eq!(blazer_doc_close(handle), 0, "{}", error_text());
    assert_eq!(fs::read(&file).unwrap(), b"hello!AB");
    blazer_ctx_free(ctx);
}

/// The truncating step on an `rwt` handle: reports 0 bytes from then on, reads
/// nothing, and leaves an empty file that a close does not remove.  Local and
/// root (the root half is where the provider runs this after the proxy fd).
#[test]
fn truncating_an_existing_file_yields_zero_bytes() {
    let dir = test_root("doc_rwt_existing");
    let file = dir.join("t.bin");
    fs::write(&file, b"0123456789").unwrap();
    let ctx = blazer_ctx_new(1);
    let loc = local(&file);
    let handle = open(ctx, &loc, DOC_MODE_READ_WRITE_TRUNCATE);
    assert!(handle > 0, "{}", error_text());
    assert_eq!(blazer_doc_size(handle), 10, "the open did not truncate");
    assert_eq!(read_at(handle, 0, 8).1, b"01234567".to_vec(), "the bytes are still there");
    assert_eq!(truncate(handle), 0, "{}", error_text());
    assert_eq!(blazer_doc_size(handle), 0, "the truncation emptied it");
    assert_eq!(read_at(handle, 0, 8).0, 0, "nothing is left to read");
    assert_eq!(blazer_doc_close(handle), 0, "{}", error_text());
    assert!(file.exists(), "a truncating close must not remove the file");
    assert_eq!(fs::read(&file).unwrap(), b"");
    blazer_ctx_free(ctx);

    // The same through the daemon.
    std::env::set_var("BLAZER_ROOTD_NO_SU", "1");
    fs::write(&file, b"0123456789").unwrap();
    let ctx = blazer_ctx_new(1);
    let daemon = path_bytes(Path::new(env!("CARGO_BIN_EXE_blazer-rootd")));
    assert_eq!(blazer_set_rootd_path(ctx, daemon.as_ptr(), daemon.len()), 0);
    let loc = root(&file);
    let handle = open(ctx, &loc, DOC_MODE_READ_WRITE_TRUNCATE);
    assert!(handle > 0, "{}", error_text());
    assert_eq!(blazer_doc_size(handle), 10, "the open did not truncate");
    assert_eq!(truncate(handle), 0, "{}", error_text());
    assert_eq!(blazer_doc_size(handle), 0);
    assert_eq!(read_at(handle, 0, 8).0, 0);
    assert_eq!(blazer_doc_close(handle), 0, "{}", error_text());
    assert_eq!(fs::read(&file).unwrap(), b"");
    blazer_ctx_free(ctx);
}

// ---------------------------------------------------------------------------
// Review 3b F1: a truncating open that fails must not have truncated

/// True when this process can read a mode-0200 file (a privileged test run),
/// which makes the permission-based failure trigger below meaningless.
fn process_ignores_mode_bits() -> bool {
    use std::os::unix::fs::PermissionsExt;
    let dir = test_root("doc_mode_probe");
    let f = dir.join("probe");
    fs::write(&f, b"x").unwrap();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o200)).unwrap();
    let readable = fs::read(&f).is_ok();
    let _ = fs::set_permissions(&f, fs::Permissions::from_mode(0o600));
    readable
}

/// F1, the open half: `rwt` on a write-only file.  The read half cannot open, so
/// the open fails — and the 10 bytes that were there must still be there.
///
/// Before 3c's first fix the write half truncated first and the caller got an
/// `access-denied` for a file that the failed open had just emptied.  Since fix
/// round 1 the open never truncates at all (that is a separate step, see
/// `a_write_open_and_close_without_truncating_leaves_the_content`), so this test
/// now pins the open's own half of the property.
#[test]
fn a_truncating_open_that_fails_on_its_read_half_leaves_the_file_intact() {
    use std::os::unix::fs::PermissionsExt;
    if process_ignores_mode_bits() {
        eprintln!("skipping: this test process ignores the mode bits (privileged run)");
        return;
    }
    let dir = test_root("doc_trunc_fail_read");
    let file = dir.join("writeonly.txt");
    fs::write(&file, b"0123456789").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o200)).unwrap();

    let ctx = blazer_ctx_new(1);
    let loc = local(&file);
    let handle = open(ctx, &loc, DOC_MODE_READ_WRITE_TRUNCATE);
    let text = error_text();
    assert_eq!(handle, negative(FsErrorKind::AccessDenied), "the open must fail: {text}");

    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        fs::read(&file).unwrap(),
        b"0123456789",
        "a failed truncating open must leave the file untouched"
    );
    blazer_ctx_free(ctx);
}

/// The same through the daemon: the read half is refused (0200), so nothing is
/// truncated.  Root is the provider's main write path, so it gets its own case.
#[test]
fn a_root_truncating_open_that_fails_on_its_read_half_leaves_the_file_intact() {
    use std::os::unix::fs::PermissionsExt;
    if process_ignores_mode_bits() {
        eprintln!("skipping: this test process ignores the mode bits (privileged run)");
        return;
    }
    std::env::set_var("BLAZER_ROOTD_NO_SU", "1");
    let dir = test_root("doc_root_trunc_fail_read");
    let file = dir.join("writeonly.bin");
    fs::write(&file, b"0123456789").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o200)).unwrap();

    let ctx = blazer_ctx_new(1);
    let daemon = path_bytes(Path::new(env!("CARGO_BIN_EXE_blazer-rootd")));
    assert_eq!(blazer_set_rootd_path(ctx, daemon.as_ptr(), daemon.len()), 0);
    let loc = root(&file);
    let handle = open(ctx, &loc, DOC_MODE_READ_WRITE_TRUNCATE);
    let text = error_text();
    assert!(handle < 0, "the open must fail: {text}");

    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"0123456789", "nothing may be truncated");
    blazer_ctx_free(ctx);
}

/// The other failing order: the read half opens and the truncating write half
/// is refused (read-only file).  Whatever fails, nothing was truncated.
#[test]
fn a_truncating_write_half_that_fails_after_the_read_leaves_the_file_intact() {
    use std::os::unix::fs::PermissionsExt;
    if process_ignores_mode_bits() {
        eprintln!("skipping: this test process ignores the mode bits (privileged run)");
        return;
    }
    let dir = test_root("doc_trunc_fail_write");
    let file = dir.join("readonly.txt");
    fs::write(&file, b"0123456789").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o400)).unwrap();

    let ctx = blazer_ctx_new(1);
    let loc = local(&file);
    let handle = open(ctx, &loc, DOC_MODE_READ_WRITE_TRUNCATE);
    let text = error_text();
    assert_eq!(handle, negative(FsErrorKind::AccessDenied), "the open must fail: {text}");

    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"0123456789");
    blazer_ctx_free(ctx);
}

// ---------------------------------------------------------------------------
// Root backend (the provider's main path)

#[test]
fn root_daemon_documents_read_positionally() {
    std::env::set_var("BLAZER_ROOTD_NO_SU", "1");
    let dir = test_root("doc_root");
    let file = dir.join("daemon.txt");
    fs::write(&file, b"0123456789").unwrap();

    let ctx = blazer_ctx_new(1);
    assert!(!ctx.is_null());
    let daemon = path_bytes(Path::new(env!("CARGO_BIN_EXE_blazer-rootd")));
    assert_eq!(blazer_set_rootd_path(ctx, daemon.as_ptr(), daemon.len()), 0);

    let loc = root(&file);
    let handle = open(ctx, &loc, DOC_MODE_READ);
    assert!(handle > 0, "root open failed: {}", error_text());
    assert_eq!(blazer_doc_size(handle), 10, "{}", error_text());

    let (n, bytes) = read_at(handle, 4, 3);
    assert_eq!(n, 3, "{}", error_text());
    assert_eq!(bytes, b"456".to_vec());
    assert_eq!(read_at(handle, 8, 8).0, 2);
    assert_eq!(read_at(handle, 10, 4).0, 0);
    assert_eq!(blazer_doc_close(handle), 0);

    // A file the daemon cannot see fails the open with a typed error.
    let missing = root(&dir.join("absent.txt"));
    let handle = open(ctx, &missing, DOC_MODE_READ);
    assert_eq!(handle, negative(FsErrorKind::NotFound), "{}", error_text());

    blazer_ctx_free(ctx);
}

/// Write through the daemon, then close: `finish()` is what makes the content
/// durable, so the bytes must be there after a successful close and the close
/// itself must be the thing that reports a failure.
#[test]
fn root_write_mode_persists_its_bytes_when_it_is_closed() {
    std::env::set_var("BLAZER_ROOTD_NO_SU", "1");
    let dir = test_root("doc_root_write");
    let file = dir.join("payload.bin");
    fs::write(&file, b"0123456789").unwrap();

    let ctx = blazer_ctx_new(1);
    let daemon = path_bytes(Path::new(env!("CARGO_BIN_EXE_blazer-rootd")));
    assert_eq!(blazer_set_rootd_path(ctx, daemon.as_ptr(), daemon.len()), 0);

    let loc = root(&file);
    let handle = open(ctx, &loc, DOC_MODE_READ_WRITE);
    assert!(handle > 0, "root read+write open failed: {}", error_text());
    assert_eq!(blazer_doc_size(handle), 10, "{}", error_text());

    // Interior overwrite + a write past EOF, through the daemon's OP_WRITE_AT.
    assert_eq!(write_at(handle, 2, b"LL"), 2, "{}", error_text());
    assert_eq!(write_at(handle, 12, b"TAIL"), 4, "{}", error_text());
    assert_eq!(blazer_doc_fsync(handle), 0, "{}", error_text());
    assert_eq!(blazer_doc_close(handle), 0, "close (finish) failed: {}", error_text());
    assert_eq!(blazer_last_error_code(), 0);

    let got = fs::read(&file).unwrap();
    assert_eq!(got.len(), 16);
    assert_eq!(&got[..10], b"01LL456789");
    assert_eq!(&got[10..12], &[0u8; 2]);
    assert_eq!(&got[12..], b"TAIL");

    // And a write-only open truncates through the daemon too — but only once
    // the caller asks for it.
    let handle = open(ctx, &loc, DOC_MODE_WRITE);
    assert!(handle > 0, "{}", error_text());
    assert_eq!(blazer_doc_size(handle), 16, "the open did not truncate");
    assert_eq!(truncate(handle), 0, "{}", error_text());
    assert_eq!(blazer_doc_size(handle), 0);
    assert_eq!(write_at(handle, 0, b"short"), 5, "{}", error_text());
    assert_eq!(blazer_doc_close(handle), 0, "{}", error_text());
    assert_eq!(fs::read(&file).unwrap(), b"short");

    blazer_ctx_free(ctx);
}

/// I2: a handle must survive the daemon's idle reaper.
///
/// The real idle window is ten minutes (`IDLE_SHUTDOWN`), so the test registers
/// a root backend with a 100 ms window in the same registry the API resolves
/// through: after the handle has sat idle past it, the daemon is gone and the
/// handle belongs to a dead session.  The read must reopen and return the bytes
/// instead of `Disconnected`, and the daemon pid must actually have changed —
/// otherwise the test would pass on a session that never went away.
#[test]
fn a_handle_survives_the_daemons_idle_reaper() {
    std::env::set_var("BLAZER_ROOTD_NO_SU", "1");
    let dir = test_root("doc_idle");
    let file = dir.join("payload.bin");
    fs::write(&file, b"0123456789").unwrap();

    let ctx = blazer_ctx_new(1);
    assert!(!ctx.is_null());

    // The daemon this backend spawns is the crate's own binary; the 100 ms idle
    // window is the only difference from production.
    let daemon = PathBuf::from(env!("CARGO_BIN_EXE_blazer-rootd"));
    let backend = Arc::new(
        fs_root::RootBackend::direct(&daemon).with_idle_shutdown(Duration::from_millis(100)),
    );
    let ctx_arc = blazer_fs_core::handles::contexts()
        .get(ctx as u64)
        .expect("live context");
    ctx_arc
        .registry
        .register(RootSpec::Root, Arc::clone(&backend) as Arc<dyn fs_backend::Backend>);

    let loc = root(&file);
    let handle = open(ctx, &loc, DOC_MODE_READ);
    assert!(handle > 0, "root open failed: {}", error_text());
    assert_eq!(blazer_doc_size(handle), 10);

    let (n, first) = read_at(handle, 0, 4);
    assert_eq!(n, 4, "{}", error_text());
    assert_eq!(first, b"0123".to_vec());
    let pid_before = backend.daemon_pid().expect("a daemon is running");

    // Past the idle window: the reaper stops the child and the open handle's
    // session is gone.
    std::thread::sleep(Duration::from_millis(400));
    assert_ne!(
        backend.daemon_pid(),
        Some(pid_before),
        "the idle reaper did not restart the daemon; the test would prove nothing"
    );

    // The same handle, the same offset: the client reopens once and reads.
    let (n, again) = read_at(handle, 4, 4);
    assert_eq!(n, 4, "read after the idle stop: {}", error_text());
    assert_eq!(again, b"4567".to_vec());
    assert_eq!(blazer_doc_close(handle), 0);

    blazer_ctx_free(ctx);
}
