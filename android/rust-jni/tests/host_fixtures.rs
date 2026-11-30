//! Host round-trip tests: the exported C ABI, exactly as the JNI layer calls
//! it.  Also writes the binary fixtures the JVM decoder tests read.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use blazer_fs_core::abi::*;
use blazer_fs_core::ctx::{encode_local_location, Ctx};
use fs_types::wire::*;
use fs_types::{ListingView, QuestionRecord};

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

fn loc(p: &Path) -> Vec<u8> {
    encode_local_location(&path_bytes(p))
}

fn blob_vec(b: *mut Blob) -> Vec<u8> {
    assert!(!b.is_null(), "null blob");
    let code = blazer_blob_code(b);
    assert_eq!(code, 0, "blob error {}", error_text());
    let len = blazer_blob_len(b);
    let ptr = blazer_blob_ptr(b);
    let out = if len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(ptr, len).to_vec() }
    };
    blazer_blob_free(b);
    out
}

fn error_text() -> String {
    let len = blazer_last_error_text_len();
    let mut buf = vec![0u8; len];
    let n = blazer_last_error(buf.as_mut_ptr(), buf.len());
    buf.truncate(n);
    String::from_utf8_lossy(&buf).into_owned()
}

fn list(ctx: *mut Ctx, dir: &Path, sort: i32, reverse: bool, hidden: bool) -> (u64, Vec<u8>) {
    let l = loc(dir);
    let mut id = 0u64;
    let blob = blazer_list(ctx, l.as_ptr(), l.len(), sort, reverse, hidden, &mut id);
    let bytes = blob_vec(blob);
    assert!(id > 0);
    (id, bytes)
}

fn submit(ctx: *mut Ctx, kind: i32, target: &[u8], sources: &[Vec<u8>], extra: &[u8]) -> u64 {
    let ptrs: Vec<*const u8> = sources.iter().map(|s| s.as_ptr()).collect();
    let lens: Vec<usize> = sources.iter().map(|s| s.len()).collect();
    let job = blazer_job_submit(
        ctx,
        kind,
        target.as_ptr(),
        target.len(),
        ptrs.as_ptr(),
        lens.as_ptr(),
        sources.len(),
        extra.as_ptr(),
        extra.len(),
    );
    assert!(job > 0, "submit failed: {}", error_text());
    job as u64
}

fn snapshot(ctx: *mut Ctx, job: u64) -> JobSnapshot {
    let blob = blazer_job_snapshot(ctx, job);
    let tags = blob_vec(blob);
    JobSnapshot::decode(&tags).expect("snapshot decode")
}

fn wait_until(
    ctx: *mut Ctx,
    job: u64,
    what: &str,
    pred: impl Fn(&JobSnapshot) -> bool,
) -> JobSnapshot {
    let start = Instant::now();
    let mut last = snapshot(ctx, job);
    while start.elapsed() < Duration::from_secs(20) {
        last = snapshot(ctx, job);
        if pred(&last) {
            return last;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("job {job} did not reach {what}; last state {}", last.state);
}

fn is_finished(s: &JobSnapshot) -> bool {
    matches!(s.state, STATE_DONE | STATE_FAILED | STATE_CANCELLED)
}

fn pending_question(ctx: *mut Ctx, job: u64) -> Option<QuestionRecord> {
    let blob = blazer_job_question(ctx, job);
    let bytes = blob_vec(blob);
    if bytes.is_empty() {
        None
    } else {
        QuestionRecord::decode(&bytes)
    }
}

fn wait_question(ctx: *mut Ctx, job: u64) -> QuestionRecord {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        if let Some(q) = pending_question(ctx, job) {
            return q;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("no question for job {job}");
}

fn fixture_dir() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../app/src/test/resources/fixtures");
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Fixtures live in the app's test resources and are only rewritten when
/// `BLAZER_WRITE_FIXTURES=1` is set, so `cargo test` never edits the app tree
/// by default (review F19).
fn write_fixture(name: &str, bytes: &[u8]) {
    if std::env::var("BLAZER_WRITE_FIXTURES").as_deref() != Ok("1") {
        return;
    }
    fs::write(fixture_dir().join(name), bytes).unwrap();
}

// ---------------------------------------------------------------------------
// Tests

#[test]
fn list_and_decode_like_kotlin() {
    let root = test_root("list");
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("a.txt"), b"x").unwrap();
    fs::write(root.join("b.txt"), b"yy").unwrap();
    fs::write(root.join(".hidden"), b"zzz").unwrap();

    let ctx = blazer_ctx_new(2);
    assert!(!ctx.is_null());

    let (id, bytes) = list(ctx, &root, 0, false, false);
    let view = ListingView::parse(&bytes).expect("listing parses");
    assert_eq!(view.header.entry_count, 4);
    assert_eq!(view.header.order_count, 3, "hidden file filtered");
    let names: Vec<String> = (0..view.header.order_count as usize)
        .map(|i| {
            let e = view.entry_by_order(i).unwrap();
            String::from_utf8_lossy(e.name(view.arena).unwrap()).into_owned()
        })
        .collect();
    assert_eq!(names, vec!["sub", "a.txt", "b.txt"]);
    let first = view.entry_by_order(0).unwrap();
    assert_eq!(first.kind(), fs_types::FileKind::Dir);
    let a = view.entry_by_order(1).unwrap();
    assert_eq!(a.size, 1);
    assert_eq!(a.kind(), fs_types::FileKind::File);

    // The cached bytes are the same buffer.
    let cached = blob_vec(blazer_list_bytes(ctx, id));
    assert_eq!(cached, bytes);

    // Re-sort by size (descending): files only reorder, nothing is re-listed.
    let blob = blazer_resort(ctx, id, 1, false, false);
    let order = blob_vec(blob);
    assert_eq!(order.len(), 3 * 4);
    let idx: Vec<u32> = order
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    assert_eq!(idx.len(), 3);
    // Only file sizes are compared: a directory's own size is filesystem
    // dependent (40 on tmpfs, 4096 on ext4 — review F19).
    let first_entry = view.entry(idx[0] as usize).unwrap();
    assert_eq!(first_entry.kind(), fs_types::FileKind::Dir, "directories first");
    let file_sizes: Vec<u64> = idx
        .iter()
        .map(|i| view.entry(*i as usize).unwrap())
        .filter(|e| e.kind() == fs_types::FileKind::File)
        .map(|e| e.size)
        .collect();
    assert!(file_sizes.windows(2).all(|w| w[0] <= w[1]), "file size sort: {file_sizes:?}");

    // Showing hidden adds one row.
    let blob = blazer_resort(ctx, id, 0, false, true);
    assert_eq!(blob_vec(blob).len(), 4 * 4);

    blazer_list_free(ctx, id);
    blazer_ctx_free(ctx);
}

#[test]
fn listing_fixtures_for_the_jvm_decoders() {
    let root = test_root("fixtures");
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("a.txt"), b"x").unwrap();
    fs::write(root.join("b.txt"), b"yy").unwrap();
    fs::write(root.join("sub/inner.bin"), b"abcde").unwrap();
    fs::write(root.join(".hidden"), b"zzz").unwrap();

    let ctx = blazer_ctx_new(2);
    let (id, bytes) = list(ctx, &root, 0, false, false);
    write_fixture("listing.bin", &bytes);

    let order = blob_vec(blazer_resort(ctx, id, 1, true, false));
    write_fixture("resort_size_desc.bin", &order);

    // Properties of sub/ (recursive): one 5-byte file.
    let l = loc(&root.join("sub"));
    let props = blob_vec(blazer_properties(ctx, l.as_ptr(), l.len(), true));
    write_fixture("properties.bin", &props);
    assert!(props.len() > 160, "fixed record plus the name blob");

    // MIME table.
    let mimes = blob_vec(blazer_mime_table(ctx));
    write_fixture("mimes.bin", &mimes);

    // A synthetic but real snapshot, and one produced by a running job.
    let snap = JobSnapshot {
        job_id: 42,
        seq: 7,
        kind: JOB_COPY,
        state: STATE_RUNNING,
        phase: PHASE_TRANSFER,
        flags: SNAP_FLAG_CANCELLABLE | SNAP_FLAG_PAUSED,
        question_id: 0,
        files_total: 10,
        files_done: 4,
        bytes_total: 1_000,
        bytes_done: 400,
        skipped: 1,
        errors: 2,
        started_ms: 1_700_000_000_000,
        rate_bps: 123_456,
        current_name_off: 0,
        current_name_len: 0,
        last_error_code: 0,
    };
    write_fixture("snapshot.bin", &snap.encode());

    // A real conflict question from a real job.
    let dst = root.join("dst");
    fs::create_dir_all(&dst).unwrap();
    fs::write(dst.join("a.txt"), b"old").unwrap();
    let l2 = loc(&dst);
    let job = submit(ctx, JOB_COPY as i32, &l2, &[loc(&root.join("a.txt"))], &[0]);
    let q = wait_question(ctx, job);
    write_fixture("question.bin", &q.encode());
    assert_eq!(q.kind, Q_CONFLICT);
    assert!(q.allowed_answers & (A_REPLACE | A_SKIP | A_KEEP_BOTH | A_CANCEL) != 0);
    assert_eq!(q.src_name, b"a.txt");
    assert_eq!(q.dst_name, b"a.txt");
    assert_eq!(
        blazer_job_answer(ctx, job, q.question_id, A_REPLACE, false, std::ptr::null(), 0),
        0
    );
    wait_until(ctx, job, "done", is_finished);

    // Changed-path batch from that job.
    let results = blob_vec(blazer_job_results(ctx, job));
    write_fixture("results.bin", &results);

    // Watch diffs: one added, then one removed.
    let wl = loc(&root.join("sub"));
    let watch = blazer_watch_start(ctx, wl.as_ptr(), wl.len());
    assert!(!watch.is_null(), "watch start: {}", error_text());
    std::thread::sleep(Duration::from_millis(100));
    fs::write(root.join("sub/new.txt"), b"new").unwrap();
    let mut added = Vec::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        let b = blob_vec(blazer_watch_poll(watch));
        if !b.is_empty() {
            added = b;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!added.is_empty(), "no add diff");
    write_fixture("diffs_added.bin", &added);

    std::thread::sleep(Duration::from_millis(150));
    fs::remove_file(root.join("sub/new.txt")).unwrap();
    let mut removed = Vec::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        let b = blob_vec(blazer_watch_poll(watch));
        if !b.is_empty() {
            removed = b;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!removed.is_empty(), "no remove diff");
    write_fixture("diffs_removed.bin", &removed);
    blazer_watch_stop(watch);

    blazer_ctx_free(ctx);
}

#[test]
fn copy_job_runs_to_completion() {
    let root = test_root("copy");
    let src = root.join("src");
    let dst = root.join("dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    fs::write(src.join("one.txt"), b"hello world").unwrap();
    fs::create_dir(src.join("nested")).unwrap();
    fs::write(src.join("nested/two.txt"), b"abcdef").unwrap();

    let ctx = blazer_ctx_new(2);
    let dst_loc = loc(&dst);
    let job = submit(
        ctx,
        JOB_COPY as i32,
        &dst_loc,
        &[loc(&src.join("one.txt")), loc(&src.join("nested"))],
        &[0],
    );
    let end = wait_until(ctx, job, "done", is_finished);
    assert_eq!(end.state, STATE_DONE, "error: {}", error_text());
    assert_eq!(end.files_done, end.files_total);
    assert!(end.bytes_done <= end.bytes_total);
    assert_eq!(fs::read(dst.join("one.txt")).unwrap(), b"hello world");
    assert_eq!(fs::read(dst.join("nested/two.txt")).unwrap(), b"abcdef");
    blazer_ctx_free(ctx);
}

#[test]
fn conflict_question_replace_and_cancel() {
    let root = test_root("conflict");
    let src = root.join("src");
    let dst = root.join("dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    fs::write(src.join("same.txt"), b"NEW").unwrap();
    fs::write(dst.join("same.txt"), b"OLD").unwrap();

    let ctx = blazer_ctx_new(2);
    let dst_loc = loc(&dst);
    let job = submit(ctx, JOB_COPY as i32, &dst_loc, &[loc(&src.join("same.txt"))], &[0]);
    let q = wait_question(ctx, job);
    assert_eq!(q.kind, Q_CONFLICT);
    assert!(q.allowed_answers & A_REPLACE != 0);
    assert!(q.allowed_answers & A_KEEP_BOTH != 0);
    assert_eq!(
        blazer_job_answer(ctx, job, q.question_id, A_REPLACE, false, std::ptr::null(), 0),
        0
    );
    let snap = wait_until(ctx, job, "done", is_finished);
    assert_eq!(snap.state, STATE_DONE);
    assert_eq!(fs::read(dst.join("same.txt")).unwrap(), b"NEW");

    // A second answer for the same question is rejected.
    assert_ne!(
        blazer_job_answer(ctx, job, q.question_id, A_SKIP, false, std::ptr::null(), 0),
        0
    );

    // Skip leaves the file alone.
    fs::write(src.join("same.txt"), b"NEWER").unwrap();
    let job2 = submit(ctx, JOB_COPY as i32, &dst_loc, &[loc(&src.join("same.txt"))], &[0]);
    let q2 = wait_question(ctx, job2);
    assert_eq!(
        blazer_job_answer(ctx, job2, q2.question_id, A_SKIP, false, std::ptr::null(), 0),
        0
    );
    let snap = wait_until(ctx, job2, "done", is_finished);
    assert_eq!(snap.state, STATE_DONE);
    assert_eq!(fs::read(dst.join("same.txt")).unwrap(), b"NEW");

    // Cancelling a parked question cancels the job promptly.
    let job3 = submit(ctx, JOB_COPY as i32, &dst_loc, &[loc(&src.join("same.txt"))], &[0]);
    let _q3 = wait_question(ctx, job3);
    let t0 = Instant::now();
    blazer_job_cancel(ctx, job3);
    let snap = wait_until(ctx, job3, "cancelled", is_finished);
    assert_eq!(snap.state, STATE_CANCELLED);
    assert!(t0.elapsed() < Duration::from_secs(5));

    blazer_ctx_free(ctx);
}

#[test]
fn rename_mkdir_delete_jobs() {
    let root = test_root("simple");
    let ctx = blazer_ctx_new(2);

    // mkdir
    let new_dir = root.join("made");
    let l = loc(&new_dir);
    let job = submit(ctx, JOB_MKDIR as i32, &l, &[], &[]);
    wait_until(ctx, job, "done", is_finished);
    assert!(new_dir.is_dir());

    // create file, rename it, delete it
    let f = new_dir.join("file.txt");
    let lf = loc(&f);
    let job = submit(ctx, JOB_CREATE_FILE as i32, &lf, &[], &[]);
    wait_until(ctx, job, "done", is_finished);
    assert!(f.exists());

    let job = submit(ctx, JOB_RENAME as i32, &lf, &[], b"renamed.txt");
    wait_until(ctx, job, "done", is_finished);
    assert!(new_dir.join("renamed.txt").exists());

    let lr = loc(&new_dir.join("renamed.txt"));
    let job = submit(ctx, JOB_DELETE as i32, &l, &[lr], &[]);
    wait_until(ctx, job, "done", is_finished);
    assert!(!new_dir.join("renamed.txt").exists());

    // Deleting a directory tree.
    fs::write(new_dir.join("x.txt"), b"x").unwrap();
    let l = loc(&new_dir);
    let job = submit(ctx, JOB_DELETE as i32, &l, &[l.clone()], &[]);
    wait_until(ctx, job, "done", is_finished);
    assert!(!new_dir.exists());

    blazer_ctx_free(ctx);
}

#[test]
fn search_streams_and_cancels() {
    let root = test_root("search");
    fs::create_dir(root.join("deep")).unwrap();
    fs::write(root.join("one.txt"), b"1").unwrap();
    fs::write(root.join("deep/two.txt"), b"22").unwrap();
    fs::write(root.join("deep/other.bin"), b"333").unwrap();

    let ctx = blazer_ctx_new(1);
    let l = loc(&root);
    let q = b"txt";
    let search = blazer_search_start(ctx, l.as_ptr(), l.len(), q.as_ptr(), q.len(), 100);
    assert!(!search.is_null(), "{}", error_text());

    let mut names: Vec<String> = Vec::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        let batch = blob_vec(blazer_search_poll(ctx, search));
        if !batch.is_empty() {
            let view = ListingView::parse(&batch).unwrap();
            for i in 0..view.header.order_count as usize {
                let e = view.entry_by_order(i).unwrap();
                names.push(String::from_utf8_lossy(e.name(view.arena).unwrap()).into_owned());
            }
        }
        if blazer_search_done(search) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    names.sort();
    assert_eq!(names, vec!["deep/two.txt", "one.txt"]);
    blazer_search_free(search);

    // Cancel a longer walk: it must finish (cancelled) instead of hanging.
    let big = test_root("search_cancel");
    for i in 0..200 {
        fs::write(big.join(format!("f{i}.txt")), b"x").unwrap();
    }
    let l = loc(&big);
    let search = blazer_search_start(ctx, l.as_ptr(), l.len(), q.as_ptr(), q.len(), 100_000);
    blazer_search_cancel(search);
    let start = Instant::now();
    while !blazer_search_done(search) && start.elapsed() < Duration::from_secs(10) {
        let _ = blob_vec(blazer_search_poll(ctx, search));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(blazer_search_done(search));
    blazer_search_free(search);
    blazer_ctx_free(ctx);
}

#[test]
fn errors_are_typed_not_panics() {
    let ctx = blazer_ctx_new(1);
    let missing = test_root("missing").join("nope");
    let l = loc(&missing);
    let mut id = 0u64;
    let blob = blazer_list(ctx, l.as_ptr(), l.len(), 0, false, false, &mut id);
    assert_eq!(blazer_blob_code(blob), fs_types::FsErrorKind::NotFound.code());
    blazer_blob_free(blob);
    assert!(!error_text().is_empty());

    // Bogus location tag.
    let bad = [9u8, b'/'];
    let blob = blazer_properties(ctx, bad.as_ptr(), bad.len(), false);
    assert_eq!(blazer_blob_code(blob), fs_types::FsErrorKind::NotSupported.code());
    blazer_blob_free(blob);

    // A copy with no sources is refused before any worker runs.
    let job = submit_checked(ctx, JOB_COPY as i32, &l, &[], &[]);
    assert!(job < 0, "empty copy must be refused");
    blazer_ctx_free(ctx);
}

fn submit_checked(ctx: *mut Ctx, kind: i32, target: &[u8], sources: &[Vec<u8>], extra: &[u8]) -> i64 {
    let ptrs: Vec<*const u8> = sources.iter().map(|s| s.as_ptr()).collect();
    let lens: Vec<usize> = sources.iter().map(|s| s.len()).collect();
    blazer_job_submit(
        ctx,
        kind,
        target.as_ptr(),
        target.len(),
        ptrs.as_ptr(),
        lens.as_ptr(),
        sources.len(),
        extra.as_ptr(),
        extra.len(),
    )
}

#[test]
fn snapshot_all_has_an_explicit_record_count() {
    // Review C2: the trailing name arena must never be read as records.
    let root = test_root("snapshot_all");
    let src = root.join("src");
    let dst = root.join("dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    let ctx = blazer_ctx_new(2);
    let mut jobs = Vec::new();
    for i in 0..4 {
        let name = format!("PXL_20261127_18300{i}_holiday_video_from_the_coast_with_friends_4k.mp4");
        fs::write(src.join(&name), b"x".repeat(100)).unwrap();
        jobs.push(submit(
            ctx,
            JOB_COPY as i32,
            &loc(&dst),
            &[loc(&src.join(&name))],
            &[0],
        ));
    }
    for job in &jobs {
        wait_until(ctx, *job, "done", is_finished);
    }
    let bytes = blob_vec(blazer_job_snapshots(ctx));
    assert_eq!(&bytes[0..4], b"BLJ2", "magic");
    let count = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let header = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    assert_eq!(count, jobs.len(), "explicit record count");
    assert_eq!(header, 16);
    let records_len = header + count * SNAPSHOT_LEN;
    assert!(bytes.len() > records_len, "the name arena follows the records");
    // Every record's name offset points into the arena, never into the records.
    for i in 0..count {
        let off = header + i * SNAPSHOT_LEN;
        let snap = JobSnapshot::decode(&bytes[off..off + SNAPSHOT_LEN]).unwrap();
        assert!(snap.job_id >= 1);
        if snap.current_name_len > 0 {
            assert!(snap.current_name_off as usize >= records_len);
            assert!((snap.current_name_off as usize) + (snap.current_name_len as usize) <= bytes.len());
        }
    }
    blazer_ctx_free(ctx);
}

#[test]
fn native_handles_are_free_once_and_typed_when_stale() {
    // Review F1/F2: a repeated free or a poll after free must be a typed error,
    // never a second free or a dereference of freed memory.
    let root = test_root("handles");
    fs::write(root.join("needle.txt"), b"x").unwrap();
    let ctx = blazer_ctx_new(1);

    let l = loc(&root);
    let q = b"needle";
    let search = blazer_search_start(ctx, l.as_ptr(), l.len(), q.as_ptr(), q.len(), 10);
    assert!(!search.is_null());
    let start = Instant::now();
    while !blazer_search_done(search) && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(5));
    }
    blazer_search_free(search);
    // Second free: harmless, no UB.
    blazer_search_free(search);
    // Polling a closed handle is a typed NotFound, not a crash.
    let blob = blazer_search_poll(ctx, search);
    assert_eq!(blazer_blob_code(blob), fs_types::FsErrorKind::NotFound.code());
    blazer_blob_free(blob);
    assert!(blazer_search_done(search), "a closed search reads as done");

    let watch = blazer_watch_start(ctx, l.as_ptr(), l.len());
    assert!(!watch.is_null(), "watch: {}", error_text());
    blazer_watch_free(watch);
    blazer_watch_free(watch);
    let blob = blazer_watch_poll(watch);
    assert_eq!(blazer_blob_code(blob), fs_types::FsErrorKind::NotFound.code());
    blazer_blob_free(blob);
    assert!(blazer_watch_ended(watch));

    blazer_ctx_free(ctx);
    blazer_ctx_free(ctx);
    // Any call on a closed context is a typed error too.
    let blob = blazer_mime_table(ctx);
    assert_eq!(blazer_blob_code(blob), fs_types::FsErrorKind::NotFound.code());
    blazer_blob_free(blob);
}
