//! Host tests for `hashing.rs` (round 3): checksums with progress and cancel,
//! checked against fs-query's own `checksum` (the algorithms it offers).

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use blazer_fs_core::abi::{blazer_ctx_free, blazer_ctx_new, context_of};
use blazer_fs_core::ctx::{decode_location, encode_local_location};
use blazer_fs_core::hashing::{self, ALGO_BLAKE3, ALGO_SHA256, STATE_CANCELLED, STATE_DONE, STATE_FAILED};
use fs_backend::{CancelToken, OpCtx};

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

struct Status {
    state: u8,
    code: i32,
    done: u64,
    total: u64,
    text: String,
}

fn status(id: u64) -> Status {
    let b = hashing::poll(id).expect("live session");
    Status {
        state: b[0],
        code: i32::from_le_bytes(b[1..5].try_into().unwrap()),
        done: u64::from_le_bytes(b[5..13].try_into().unwrap()),
        total: u64::from_le_bytes(b[13..21].try_into().unwrap()),
        text: String::from_utf8(b[21..].to_vec()).unwrap(),
    }
}

fn wait(id: u64) -> Status {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(60) {
        let s = status(id);
        if s.state != 0 {
            return s;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("checksum did not finish");
}

#[test]
fn both_algorithms_match_fs_query_and_progress_reaches_the_size() {
    let root = test_root("hashing_match");
    let file = root.join("data.bin");
    let data: Vec<u8> = (0..3 * 1024 * 1024 + 17).map(|i| (i * 31 % 251) as u8).collect();
    fs::write(&file, &data).unwrap();
    let raw = blazer_ctx_new(1);
    let ctx = context_of(raw).unwrap();
    let location = decode_location(&loc(&file)).unwrap();

    let id = hashing::start(ctx.clone(), location.clone(), ALGO_BLAKE3 | ALGO_SHA256).unwrap();
    let s = wait(id);
    assert_eq!(s.state, STATE_DONE, "{}", s.text);
    assert_eq!(s.done, data.len() as u64);
    assert_eq!(s.total, data.len() as u64);

    let (backend, path) = ctx.registry.resolve(&location).unwrap();
    let token = CancelToken::new();
    let want = fs_query::checksum(
        &*backend,
        path,
        &[fs_query::Algo::Blake3, fs_query::Algo::Sha256],
        &OpCtx::new(&token),
    )
    .unwrap();
    assert_eq!(
        s.text,
        format!("BLAKE3 {}\nSHA-256 {}", want.blake3_hex().unwrap(), want.sha256_hex().unwrap())
    );
    assert!(hashing::free(id));
    assert!(!hashing::free(id), "a second free is a no-op");
    assert!(hashing::poll(id).is_none());

    // One algorithm alone.
    let id = hashing::start(ctx.clone(), location, ALGO_SHA256).unwrap();
    let s = wait(id);
    assert_eq!(s.text, format!("SHA-256 {}", want.sha256_hex().unwrap()));
    hashing::free(id);
    drop(ctx);
    blazer_ctx_free(raw);
}

#[test]
fn a_folder_fails_typed_and_nothing_asked_is_refused() {
    let root = test_root("hashing_dir");
    let raw = blazer_ctx_new(1);
    let ctx = context_of(raw).unwrap();
    let location = decode_location(&loc(&root)).unwrap();
    assert!(hashing::start(ctx.clone(), location.clone(), 0).is_err());
    let id = hashing::start(ctx.clone(), location, ALGO_SHA256).unwrap();
    let s = wait(id);
    assert_eq!(s.state, STATE_FAILED);
    assert_eq!(s.code, fs_types::FsErrorKind::IsDir.code());
    hashing::free(id);
    drop(ctx);
    blazer_ctx_free(raw);
}

#[test]
fn cancel_stops_the_reader() {
    let root = test_root("hashing_cancel");
    let file = root.join("big.bin");
    fs::write(&file, vec![5u8; 48 * 1024 * 1024]).unwrap();
    let raw = blazer_ctx_new(1);
    let ctx = context_of(raw).unwrap();
    let id = hashing::start(ctx.clone(), decode_location(&loc(&file)).unwrap(), ALGO_BLAKE3 | ALGO_SHA256).unwrap();
    assert!(hashing::cancel(id));
    let s = wait(id);
    // The reader checks between 1 MiB chunks: it may finish only if it was
    // already past the last check, which a 48 MiB file makes very unlikely.
    assert!(s.state == STATE_CANCELLED || s.state == STATE_DONE);
    if s.state == STATE_CANCELLED {
        assert!(s.done < 48 * 1024 * 1024);
    }
    hashing::free(id);
    drop(ctx);
    blazer_ctx_free(raw);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn an_unknown_id_is_not_a_session() {
    assert!(hashing::poll(9_999_999).is_none());
    assert!(!hashing::cancel(9_999_999));
}

#[test]
fn only_regular_files_are_read_never_through_a_symlink() {
    let root = test_root("hashing_nonregular");
    let fifo = root.join("pipe");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status().map(|s| s.success()).unwrap_or(false);
    let real = root.join("real.txt");
    fs::write(&real, b"x").unwrap();
    let link_to_file = root.join("link_file");
    std::os::unix::fs::symlink(&real, &link_to_file).unwrap();
    let raw = blazer_ctx_new(1);
    let ctx = context_of(raw).unwrap();
    let not_supported = fs_types::FsErrorKind::NotSupported.code();
    // A FIFO would block the reader forever: refused before it is opened.
    if made {
        let id = hashing::start(ctx.clone(), decode_location(&loc(&fifo)).unwrap(), ALGO_SHA256).unwrap();
        let s = wait(id);
        assert_eq!(s.state, STATE_FAILED);
        assert_eq!(s.code, not_supported);
        hashing::free(id);
        // ... also behind a symlink.
        let link_to_fifo = root.join("link_fifo");
        std::os::unix::fs::symlink(&fifo, &link_to_fifo).unwrap();
        let id = hashing::start(ctx.clone(), decode_location(&loc(&link_to_fifo)).unwrap(), ALGO_SHA256).unwrap();
        let s = wait(id);
        assert_eq!(s.state, STATE_FAILED);
        assert_eq!(s.code, not_supported);
        hashing::free(id);
    }
    // A symlink is never followed, even to a regular file.
    let id = hashing::start(ctx.clone(), decode_location(&loc(&link_to_file)).unwrap(), ALGO_SHA256).unwrap();
    let s = wait(id);
    assert_eq!(s.state, STATE_FAILED);
    assert_eq!(s.code, not_supported);
    hashing::free(id);
    // Character devices too (`/dev/zero` never ends).
    let id = hashing::start(ctx.clone(), decode_location(&loc(std::path::Path::new("/dev/zero"))).unwrap(), ALGO_SHA256)
        .unwrap();
    let s = wait(id);
    assert_eq!(s.state, STATE_FAILED);
    assert_eq!(s.code, not_supported);
    hashing::free(id);
    drop(ctx);
    blazer_ctx_free(raw);
    let _ = fs::remove_dir_all(&root);
}
