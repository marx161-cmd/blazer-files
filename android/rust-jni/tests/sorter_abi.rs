//! Host tests for the sorter bridge (step 4): a rule in the exact JSON shape
//! the Kotlin side writes is validated, previewed, run as a job, listed in the
//! history and undone.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use blazer_fs_core::abi::*;
use blazer_fs_core::ctx::Ctx;
use fs_types::wire::*;

fn test_root(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/testdata").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn error_text() -> String {
    let len = blazer_last_error_text_len();
    let mut buf = vec![0u8; len];
    let n = blazer_last_error(buf.as_mut_ptr(), buf.len());
    buf.truncate(n);
    String::from_utf8_lossy(&buf).into_owned()
}

fn blob_json(b: *mut Blob) -> serde_json::Value {
    assert!(!b.is_null());
    let code = blazer_blob_code(b);
    let len = blazer_blob_len(b);
    let ptr = blazer_blob_ptr(b);
    let out = if len == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(ptr, len).to_vec() } };
    blazer_blob_free(b);
    assert_eq!(code, 0, "blob error {}", error_text());
    serde_json::from_slice(&out).expect("json")
}

/// The shape `logic/SortRules.kt` writes (serde's external tagging).
fn rule_json(src: &Path, dest: &Path, action: &str, exts: &str, template: &str) -> String {
    format!(
        r#"{{"id":5,"name":"Photos","enabled":true,
            "sources":[{{"path":"{src}","recursive":true,"max_depth":32}}],
            "action":{action_obj},
            "matcher":{{"extensions":{exts},"kinds":[],"name":null,"exclude":[],
                        "min_size":null,"max_size":null,"min_age_days":null,"max_age_days":null,
                        "include_hidden":false,"skip_incomplete":true}},
            "conflict":"RenameSuffix",
            "triggers":{{"on_arrival":null,"shortcut":false}},
            "schema_version":1}}"#,
        src = src.display(),
        action_obj = if action == "Delete" {
            "\"Delete\"".to_string()
        } else {
            format!(
                r#"{{"{action}":{{"dest":{{"root":"{}","template":"{template}","mirror_source_subdirs":false}}}}}}"#,
                dest.display()
            )
        },
    )
}

fn wait_done(ctx: *mut Ctx, job: u64) -> u8 {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        let b = blazer_job_snapshot(ctx, job);
        let len = blazer_blob_len(b);
        let bytes = unsafe { std::slice::from_raw_parts(blazer_blob_ptr(b), len).to_vec() };
        blazer_blob_free(b);
        let snap = JobSnapshot::decode(&bytes).unwrap();
        if matches!(snap.state, STATE_DONE | STATE_FAILED | STATE_CANCELLED) {
            return snap.state;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("run did not finish");
}

#[test]
fn preview_run_history_undo() {
    let root = test_root("sorter_abi");
    let src = root.join("Download");
    let dest = root.join("Pictures/Sorted");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::write(src.join("a.jpg"), b"a").unwrap();
    fs::write(src.join("sub/b.JPG"), b"bb").unwrap();
    fs::write(src.join("notes.txt"), b"keep").unwrap();
    let journal = root.join("sorter/journal.jsonl");
    let ctx = blazer_ctx_new(2);
    let rule = rule_json(&src, &dest, "Move", r#"{"Set":["jpg"]}"#, "{ext}");

    // Preview: two matches, the txt is rejected; nothing moves yet.
    let p = blob_json(blazer_sort_plan(ctx, rule.as_ptr(), rule.len()));
    assert_eq!(p["errors"].as_array().unwrap().len(), 0, "{p}");
    assert_eq!(p["total"], 2);
    assert_eq!(p["proceed"], 2);
    assert_eq!(p["rejected"], 1);
    let items = p["items"].as_array().unwrap();
    assert_eq!(items[0]["outcome"], "move");
    assert!(items[0]["dst"].as_str().unwrap().ends_with("/Pictures/Sorted/jpg/a.jpg"), "{p}");
    assert!(src.join("a.jpg").exists());

    // Run: one job, both files moved, the journal written.
    let j = journal.to_string_lossy().into_owned();
    let job = blazer_sort_run(ctx, rule.as_ptr(), rule.len(), j.as_ptr(), j.len());
    assert!(job > 0, "run: {}", error_text());
    assert_eq!(wait_done(ctx, job as u64), STATE_DONE);
    assert!(dest.join("jpg/a.jpg").exists());
    assert!(dest.join("jpg/b.JPG").exists());
    assert!(src.join("notes.txt").exists());

    // History: one run with two done items.
    let h = blob_json(blazer_sort_history(j.as_ptr(), j.len()));
    let runs = h.as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["done"], 2);
    assert_eq!(runs[0]["rule_name"], "Photos");
    let run_id = runs[0]["run_id"].as_u64().unwrap();

    // Undo: both back where they were.
    let u = blob_json(blazer_sort_undo(ctx, j.as_ptr(), j.len(), run_id));
    assert_eq!(u["restored"], 2, "{u}");
    assert_eq!(fs::read(src.join("sub/b.JPG")).unwrap(), b"bb");
    let h = blob_json(blazer_sort_history(j.as_ptr(), j.len()));
    assert_eq!(h[0]["undone"], 2);
    blazer_ctx_free(ctx);
}

#[test]
fn invalid_rules_are_reported_and_never_run() {
    let root = test_root("sorter_abi_invalid");
    let src = root.join("Download");
    fs::create_dir_all(&src).unwrap();
    let ctx = blazer_ctx_new(2);
    // Destination inside a recursive source.
    let rule = rule_json(&src, &src.join("Sorted"), "Move", r#""Any""#, "");
    let p = blob_json(blazer_sort_plan(ctx, rule.as_ptr(), rule.len()));
    assert!(!p["errors"].as_array().unwrap().is_empty(), "{p}");
    let j = root.join("j.jsonl").to_string_lossy().into_owned();
    assert!(blazer_sort_run(ctx, rule.as_ptr(), rule.len(), j.as_ptr(), j.len()) < 0);
    assert!(!root.join("j.jsonl").exists());
    // Not JSON at all, and a relative journal path.
    let bad = b"{not json";
    assert!(blazer_blob_code(blazer_sort_plan(ctx, bad.as_ptr(), bad.len())) != 0);
    let ok = rule_json(&src, &root.join("Out"), "Copy", r#""Any""#, "");
    let rel = "journal.jsonl";
    assert!(blazer_sort_run(ctx, ok.as_ptr(), ok.len(), rel.as_ptr(), rel.len()) < 0);
    // A missing journal is an empty history.
    let none = root.join("none.jsonl").to_string_lossy().into_owned();
    let h = blob_json(blazer_sort_history(none.as_ptr(), none.len()));
    assert_eq!(h.as_array().unwrap().len(), 0);
    blazer_ctx_free(ctx);
}
