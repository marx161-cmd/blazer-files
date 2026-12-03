//! Host tests for archives in the bridge (step 4): pack (job kind 7) into
//! every writable format, browse the result as a folder through location
//! tag 4, copy one entry out of it with an ordinary copy job, extract it
//! (job kind 8), and the password / forget calls.
//!
//! Same style as `tests/fs_op.rs`: the exported C ABI is called directly.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use blazer_fs_core::abi::*;
use blazer_fs_core::archive::encode_archive_location;
use blazer_fs_core::ctx::{encode_local_location, Ctx};
use fs_types::wire::*;
use fs_types::{FsErrorKind, ListingView};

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

fn error_text() -> String {
    let len = blazer_last_error_text_len();
    let mut buf = vec![0u8; len];
    let n = blazer_last_error(buf.as_mut_ptr(), buf.len());
    buf.truncate(n);
    String::from_utf8_lossy(&buf).into_owned()
}

fn blob_result(b: *mut Blob) -> Result<Vec<u8>, i32> {
    assert!(!b.is_null(), "null blob");
    let code = blazer_blob_code(b);
    let len = blazer_blob_len(b);
    let ptr = blazer_blob_ptr(b);
    let out = if len == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(ptr, len).to_vec() } };
    blazer_blob_free(b);
    if code == 0 {
        Ok(out)
    } else {
        Err(code)
    }
}

fn submit(ctx: *mut Ctx, kind: u8, target: &[u8], sources: &[Vec<u8>], extra: &[u8]) -> i64 {
    let ptrs: Vec<*const u8> = sources.iter().map(|s| s.as_ptr()).collect();
    let lens: Vec<usize> = sources.iter().map(|s| s.len()).collect();
    blazer_job_submit(
        ctx,
        kind as i32,
        target.as_ptr(),
        target.len(),
        ptrs.as_ptr(),
        lens.as_ptr(),
        sources.len(),
        extra.as_ptr(),
        extra.len(),
    )
}

fn run(ctx: *mut Ctx, kind: u8, target: &[u8], sources: &[Vec<u8>], extra: &[u8]) -> u8 {
    let job = submit(ctx, kind, target, sources, extra);
    assert!(job > 0, "submit failed: {}", error_text());
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        let snap = JobSnapshot::decode(&blob_result(blazer_job_snapshot(ctx, job as u64)).unwrap())
            .expect("snapshot");
        if matches!(snap.state, STATE_DONE | STATE_FAILED | STATE_CANCELLED) {
            return snap.state;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("job {job} did not finish");
}

/// Names of one listing in display order, or the typed error code.
fn list_names(ctx: *mut Ctx, l: &[u8]) -> Result<Vec<String>, i32> {
    let mut id = 0u64;
    let bytes = blob_result(blazer_list(ctx, l.as_ptr(), l.len(), 0, false, true, &mut id))?;
    let view = ListingView::parse(&bytes).expect("listing parses");
    Ok((0..view.header.order_count as usize)
        .map(|i| {
            let e = view.entry_by_order(i).unwrap();
            String::from_utf8_lossy(e.name(view.arena).unwrap()).into_owned()
        })
        .collect())
}

fn sample_tree(root: &Path) -> PathBuf {
    let src = root.join("trip");
    fs::create_dir_all(src.join("day1")).unwrap();
    fs::write(src.join("notes.txt"), b"seventeen bytes!\n").unwrap();
    fs::write(src.join("day1/a.jpg"), vec![7u8; 4096]).unwrap();
    fs::write(src.join("day1/b.jpg"), vec![9u8; 1000]).unwrap();
    src
}

#[test]
fn pack_browse_copy_out_and_extract_every_writable_format() {
    let root = test_root("archive_abi_formats");
    let src = sample_tree(&root);
    let ctx = blazer_ctx_new(2);
    for (code, name) in [(1u8, "trip.zip"), (2, "trip.tar"), (3, "trip.tar.gz"), (4, "trip.tar.zst")] {
        let out = root.join(name);
        assert_eq!(run(ctx, JOB_PACK, &loc(&out), &[loc(&src)], &[code]), STATE_DONE, "{name}: {}", error_text());
        assert!(out.is_file(), "{name} written");

        // Browse: the top holds the packed folder, which holds its children.
        let top = encode_archive_location(&loc(&out), b"/");
        assert_eq!(list_names(ctx, &top).unwrap(), vec!["trip"], "{name}");
        let inner = encode_archive_location(&loc(&out), b"/trip");
        assert_eq!(list_names(ctx, &inner).unwrap(), vec!["day1", "notes.txt"], "{name}");

        // Copy one entry out with an ordinary copy job.
        let dest = root.join(format!("out-{code}"));
        fs::create_dir_all(&dest).unwrap();
        let entry = encode_archive_location(&loc(&out), b"/trip/day1/a.jpg");
        assert_eq!(run(ctx, JOB_COPY, &loc(&dest), &[entry], &[]), STATE_DONE, "{name}: {}", error_text());
        assert_eq!(fs::read(dest.join("a.jpg")).unwrap(), vec![7u8; 4096]);

        // Extract all of it.
        let all = root.join(format!("all-{code}"));
        assert_eq!(run(ctx, JOB_EXTRACT, &loc(&all), &[loc(&out)], &[]), STATE_DONE, "{name}: {}", error_text());
        assert_eq!(fs::read(all.join("trip/notes.txt")).unwrap(), b"seventeen bytes!\n");
        assert_eq!(fs::read(all.join("trip/day1/b.jpg")).unwrap(), vec![9u8; 1000]);
    }
    blazer_ctx_free(ctx);
}

#[test]
fn archives_are_read_only_and_refuse_bad_requests() {
    let root = test_root("archive_abi_refusals");
    let src = sample_tree(&root);
    let ctx = blazer_ctx_new(2);
    let out = root.join("trip.zip");
    assert_eq!(run(ctx, JOB_PACK, &loc(&out), &[loc(&src)], &[1]), STATE_DONE);

    // Writing into an archive never succeeds (the engine either fails the job
    // or asks about the read-only error); the archive is unchanged.
    let before = fs::read(&out).unwrap();
    let into = encode_archive_location(&loc(&out), b"/trip");
    let job = submit(ctx, JOB_COPY, &into, &[loc(&src.join("notes.txt"))], &[]);
    assert!(job > 0, "{}", error_text());
    let start = Instant::now();
    let state = loop {
        let snap = JobSnapshot::decode(&blob_result(blazer_job_snapshot(ctx, job as u64)).unwrap()).unwrap();
        if matches!(snap.state, STATE_DONE | STATE_FAILED | STATE_CANCELLED) {
            break snap.state;
        }
        if !blob_result(blazer_job_question(ctx, job as u64)).unwrap().is_empty() {
            assert_eq!(blazer_job_cancel(ctx, job as u64), 0);
        }
        assert!(start.elapsed() < Duration::from_secs(20), "copy into an archive did not end");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_ne!(state, STATE_DONE);
    assert_eq!(fs::read(&out).unwrap(), before);

    // Formats the core cannot write are refused at submit time.
    for code in [0u8, 5, 9] {
        let job = submit(ctx, JOB_PACK, &loc(&root.join("x.7z")), &[loc(&src)], &[code]);
        assert_eq!(job, -(FsErrorKind::NotSupported.code() as i64), "format {code}");
    }
    // A pack without a format byte, or without sources, is refused.
    assert!(submit(ctx, JOB_PACK, &loc(&root.join("y.zip")), &[loc(&src)], &[]) < 0);
    assert!(submit(ctx, JOB_PACK, &loc(&root.join("y.zip")), &[], &[1]) < 0);
    assert!(submit(ctx, JOB_EXTRACT, &loc(&root.join("z")), &[], &[]) < 0);
    // A password that is not UTF-8 is refused without echoing it.
    let job = submit(ctx, JOB_EXTRACT, &loc(&root.join("z")), &[loc(&out)], &[0xff, 0xfe]);
    assert_eq!(job, -(FsErrorKind::InvalidName.code() as i64));
    assert!(!error_text().contains('\u{fffd}'));
    blazer_ctx_free(ctx);
}

#[test]
fn encrypted_zip_needs_its_password_and_forget_closes_it() {
    let root = test_root("archive_abi_password");
    let src = sample_tree(&root);
    let ctx = blazer_ctx_new(2);
    let out = root.join("secret.zip");
    let mut extra = vec![1u8];
    extra.extend_from_slice(b"hunter2");
    assert_eq!(run(ctx, JOB_PACK, &loc(&out), &[loc(&src)], &extra), STATE_DONE, "{}", error_text());

    // Names are listed without the password (zip keeps them in the clear)…
    let inner = encode_archive_location(&loc(&out), b"/trip");
    assert_eq!(list_names(ctx, &inner).unwrap(), vec!["day1", "notes.txt"]);
    // …but copying an entry out stops on a password-required question (the
    // UI's cue to ask for it); the password is set and Retry finishes it.
    let entry = encode_archive_location(&loc(&out), b"/trip/notes.txt");
    let dest = root.join("out");
    fs::create_dir_all(&dest).unwrap();
    let job = submit(ctx, JOB_COPY, &loc(&dest), &[entry], &[]) as u64;
    let start = Instant::now();
    let q = loop {
        let bytes = blob_result(blazer_job_question(ctx, job)).unwrap();
        if !bytes.is_empty() {
            break fs_types::QuestionRecord::decode(&bytes).expect("question");
        }
        assert!(start.elapsed() < Duration::from_secs(20), "no question");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(q.error_code, FsErrorKind::PasswordRequired.code());
    assert!(q.allowed_answers & A_RETRY != 0);
    assert!(!dest.join("notes.txt").exists());

    let pw = b"hunter2";
    assert_eq!(blazer_archive_password(ctx, inner.as_ptr(), inner.len(), pw.as_ptr(), pw.len()), 0, "{}", error_text());
    assert_eq!(blazer_job_answer(ctx, job, q.question_id, A_RETRY, false, std::ptr::null(), 0), 0);
    let start = Instant::now();
    loop {
        let snap = JobSnapshot::decode(&blob_result(blazer_job_snapshot(ctx, job)).unwrap()).unwrap();
        if snap.state == STATE_DONE {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "retry did not finish: state {}", snap.state);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(fs::read(dest.join("notes.txt")).unwrap(), b"seventeen bytes!\n");

    // Extract takes the password in the job itself.
    let all = root.join("all");
    let state = run(ctx, JOB_EXTRACT, &loc(&all), &[loc(&out)], &[]);
    assert_eq!(state, STATE_FAILED, "no password, no extract");
    assert_eq!(run(ctx, JOB_EXTRACT, &loc(&all), &[loc(&out)], b"hunter2"), STATE_DONE, "{}", error_text());
    assert_eq!(fs::read(all.join("trip/day1/a.jpg")).unwrap(), vec![7u8; 4096]);

    // Forget: 1 the first time, 0 after; a non-archive location is refused.
    assert_eq!(blazer_archive_forget(ctx, inner.as_ptr(), inner.len()), 1);
    assert_eq!(blazer_archive_forget(ctx, inner.as_ptr(), inner.len()), 0);
    let plain = loc(&out);
    assert!(blazer_archive_forget(ctx, plain.as_ptr(), plain.len()) < 0);
    assert!(blazer_archive_password(ctx, plain.as_ptr(), plain.len(), pw.as_ptr(), pw.len()) < 0);
    blazer_ctx_free(ctx);
}

/// B6 / R19-9: a job that finished with left-out items hands their texts back
/// through `blazer_job_error` (first three, then a count).
#[test]
fn warning_summary_lists_three_and_counts_the_rest() {
    assert_eq!(warning_summary(&[]), "");
    let w: Vec<String> = (1..=5).map(|i| format!("w{i}")).collect();
    assert_eq!(warning_summary(&w[..1]), "w1");
    assert_eq!(warning_summary(&w), "w1\nw2\nw3\n… and 2 more");
}
