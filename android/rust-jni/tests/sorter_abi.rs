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
    while start.elapsed() < Duration::from_secs(90) {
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
    let p = blob_json(blazer_sort_plan(ctx, rule.as_ptr(), rule.len(), std::ptr::null(), 0));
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
    let job = blazer_sort_run(ctx, rule.as_ptr(), rule.len(), j.as_ptr(), j.len(), std::ptr::null(), 0);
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
    let p = blob_json(blazer_sort_plan(ctx, rule.as_ptr(), rule.len(), std::ptr::null(), 0));
    assert!(!p["errors"].as_array().unwrap().is_empty(), "{p}");
    let j = root.join("j.jsonl").to_string_lossy().into_owned();
    assert!(blazer_sort_run(ctx, rule.as_ptr(), rule.len(), j.as_ptr(), j.len(), std::ptr::null(), 0) < 0);
    assert!(!root.join("j.jsonl").exists());
    // Not JSON at all, and a relative journal path.
    let bad = b"{not json";
    assert!(blazer_blob_code(blazer_sort_plan(ctx, bad.as_ptr(), bad.len(), std::ptr::null(), 0)) != 0);
    let ok = rule_json(&src, &root.join("Out"), "Copy", r#""Any""#, "");
    let rel = "journal.jsonl";
    assert!(blazer_sort_run(ctx, ok.as_ptr(), ok.len(), rel.as_ptr(), rel.len(), std::ptr::null(), 0) < 0);
    // A missing journal is an empty history.
    let none = root.join("none.jsonl").to_string_lossy().into_owned();
    let h = blob_json(blazer_sort_history(none.as_ptr(), none.len()));
    assert_eq!(h.as_array().unwrap().len(), 0);
    blazer_ctx_free(ctx);
}

/// Step 5: a Delete rule only ever moves into the app's trash; without a trash
/// folder it is refused.  An empty plan starts no job (0) and writes nothing.
#[test]
fn delete_rules_go_to_the_trash_and_undo_restores_them() {
    let root = test_root("sorter_abi_trash");
    let src = root.join("blazer-test/old");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("x.log"), b"xx").unwrap();
    fs::write(src.join("keep.txt"), b"k").unwrap();
    let trash = root.join("files/sorter/trash").to_string_lossy().into_owned();
    let j = root.join("files/sorter/journal.jsonl").to_string_lossy().into_owned();
    let ctx = blazer_ctx_new(2);
    let rule = rule_json(&src, &src, "Delete", r#"{"Set":["log"]}"#, "");

    // A relative trash folder is refused before anything is listed or run.
    let rel = "trash";
    assert_ne!(blazer_blob_code(blazer_sort_plan(ctx, rule.as_ptr(), rule.len(), rel.as_ptr(), rel.len())), 0);
    assert!(blazer_sort_run(ctx, rule.as_ptr(), rule.len(), j.as_ptr(), j.len(), rel.as_ptr(), rel.len()) < 0);
    assert!(src.join("x.log").exists());

    let p = blob_json(blazer_sort_plan(ctx, rule.as_ptr(), rule.len(), trash.as_ptr(), trash.len()));
    assert_eq!(p["proceed"], 1, "{p}");
    assert_eq!(p["items"][0]["outcome"], "trash");
    assert!(p["items"][0]["dst"].as_str().unwrap().contains("/files/sorter/trash/next/old/x.log"), "{p}");
    assert!(src.join("x.log").exists(), "a preview moved something");

    let job = blazer_sort_run(ctx, rule.as_ptr(), rule.len(), j.as_ptr(), j.len(), trash.as_ptr(), trash.len());
    assert!(job > 0, "run: {}", error_text());
    assert_eq!(wait_done(ctx, job as u64), STATE_DONE);
    assert!(!src.join("x.log").exists());
    let h = blob_json(blazer_sort_history(j.as_ptr(), j.len()));
    assert_eq!(h[0]["op"], "trash");
    let run_id = h[0]["run_id"].as_u64().unwrap();
    assert_eq!(fs::read(Path::new(&trash).join(run_id.to_string()).join("old/x.log")).unwrap(), b"xx");

    // Nothing left to do: no job, no new journal run.
    let again = blazer_sort_run(ctx, rule.as_ptr(), rule.len(), j.as_ptr(), j.len(), trash.as_ptr(), trash.len());
    assert_eq!(again, 0, "{}", error_text());
    assert_eq!(blob_json(blazer_sort_history(j.as_ptr(), j.len())).as_array().unwrap().len(), 1);

    // The trash call finds the root through the journal; .nomedia is there.
    assert!(Path::new(&trash).join(".nomedia").exists());
    let tj = blob_json(blazer_sort_trash(j.as_ptr(), j.len(), 0));
    assert_eq!((tj["files"].as_u64(), tj["roots"].as_u64()), (Some(1), Some(1)), "{tj}");
    let u = blob_json(blazer_sort_undo(ctx, j.as_ptr(), j.len(), run_id));
    assert_eq!(u["restored"], 1, "{u}");
    assert_eq!(fs::read(src.join("x.log")).unwrap(), b"xx");
    let tj = blob_json(blazer_sort_trash(j.as_ptr(), j.len(), 2));
    assert_eq!(tj["files"].as_u64(), Some(0), "{tj}");
    blazer_ctx_free(ctx);
}

/// A watcher started through the bridge sorts an arriving file and stops.
#[test]
fn an_arrival_watcher_sorts_and_stops() {
    let root = test_root("sorter_abi_watch");
    let src = root.join("in");
    let dest = root.join("out");
    fs::create_dir_all(&src).unwrap();
    let j = root.join("journal.jsonl").to_string_lossy().into_owned();
    let ctx = blazer_ctx_new(2);
    let rule = rule_json(&src, &dest, "Move", r#""Any""#, "")
        .replace(r#""on_arrival":null"#, r#""on_arrival":{"quiet_ms":150,"settle_checks":2}"#);
    // An off rule does not watch.
    let off = rule.replace(r#""enabled":true"#, r#""enabled":false"#);
    assert!(blazer_sort_watch_start(ctx, off.as_ptr(), off.len(), j.as_ptr(), j.len(), std::ptr::null(), 0) < 0);

    let id = blazer_sort_watch_start(ctx, rule.as_ptr(), rule.len(), j.as_ptr(), j.len(), std::ptr::null(), 0);
    assert!(id > 0, "watch: {}", error_text());
    std::thread::sleep(Duration::from_millis(200));
    fs::write(src.join("new.bin"), b"arrived").unwrap();
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(20) && !dest.join("new.bin").exists() {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(dest.join("new.bin").exists(), "the arrival was not sorted");
    let t = Instant::now();
    assert_eq!(blazer_sort_watch_stop(id), 1);
    assert!(t.elapsed() < Duration::from_millis(500));
    assert_eq!(blazer_sort_watch_stop(id), 0);
    blazer_ctx_free(ctx);
}

/// Round 2: Run executes exactly the previewed plan — a file that arrived
/// after the preview is not touched, a changed one is skipped and named; a
/// changed rule or a used preview is refused.  Validation alone lists nothing.
#[test]
fn a_preview_runs_exactly_as_shown() {
    let root = test_root("sorter_abi_preview");
    let src = root.join("in");
    let dest = root.join("out");
    fs::create_dir_all(&src).unwrap();
    for i in 0..405 {
        fs::write(src.join(format!("f{i:03}.jpg")), b"x").unwrap();
    }
    let j = root.join("journal.jsonl").to_string_lossy().into_owned();
    let ctx = blazer_ctx_new(2);
    let rule = rule_json(&src, &dest, "Move", r#"{"Set":["jpg"]}"#, "");

    let v = blob_json(blazer_sort_validate(rule.as_ptr(), rule.len()));
    assert_eq!(v["errors"].as_array().unwrap().len(), 0, "{v}");
    let bad = rule_json(&src, &src.join("x"), "Move", r#""Any""#, "");
    assert!(!blob_json(blazer_sort_validate(bad.as_ptr(), bad.len()))["errors"].as_array().unwrap().is_empty());

    let p = blob_json(blazer_sort_preview(ctx, rule.as_ptr(), rule.len(), j.as_ptr(), j.len(), std::ptr::null(), 0));
    assert_eq!(p["total"], 405);
    assert_eq!(p["items"].as_array().unwrap().len(), 405, "every item, not the first 400");
    let plan_id = p["plan_id"].as_u64().unwrap();
    fs::write(src.join("f000.jpg"), b"changed").unwrap();
    fs::write(src.join("late.jpg"), b"l").unwrap();

    // Another rule text is refused (and the preview stays usable? no: used up).
    let other = rule.replace(r#""name":"Photos""#, r#""name":"Other""#);
    let b = blazer_sort_run_preview(ctx, plan_id, other.as_ptr(), other.len(), j.as_ptr(), j.len());
    assert_ne!(blazer_blob_code(b), 0);
    blazer_blob_free(b);
    let p = blob_json(blazer_sort_preview(ctx, rule.as_ptr(), rule.len(), j.as_ptr(), j.len(), std::ptr::null(), 0));
    assert_eq!(p["total"], 406);
    let plan_id = p["plan_id"].as_u64().unwrap();
    fs::write(src.join("f001.jpg"), b"changed").unwrap();
    fs::write(src.join("later.jpg"), b"l").unwrap();
    let r = blob_json(blazer_sort_run_preview(ctx, plan_id, rule.as_ptr(), rule.len(), j.as_ptr(), j.len()));
    assert_eq!(r["stale_count"], 1, "{r}");
    assert!(r["stale"][0].as_str().unwrap().ends_with("/f001.jpg"));
    let job = r["job"].as_u64().unwrap();
    assert!(job > 0);
    assert_eq!(wait_done(ctx, job), STATE_DONE);
    assert!(src.join("f001.jpg").exists() && src.join("later.jpg").exists());
    assert!(dest.join("late.jpg").exists() && dest.join("f000.jpg").exists() && dest.join("f404.jpg").exists());
    // A preview runs once.
    let b = blazer_sort_run_preview(ctx, plan_id, rule.as_ptr(), rule.len(), j.as_ptr(), j.len());
    assert_ne!(blazer_blob_code(b), 0);
    blazer_blob_free(b);
    blazer_ctx_free(ctx);
}

/// A Delete preview runs into its own `trash/<run id>`, never `trash/next`.
#[test]
fn a_delete_preview_runs_into_its_run_folder() {
    let root = test_root("sorter_abi_preview_trash");
    let src = root.join("old");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("x.log"), b"xx").unwrap();
    let trash = root.join("trash").to_string_lossy().into_owned();
    let j = root.join("journal.jsonl").to_string_lossy().into_owned();
    let ctx = blazer_ctx_new(2);
    let rule = rule_json(&src, &src, "Delete", r#"{"Set":["log"]}"#, "");
    let p = blob_json(blazer_sort_preview(ctx, rule.as_ptr(), rule.len(), j.as_ptr(), j.len(), trash.as_ptr(), trash.len()));
    assert!(p["items"][0]["dst"].as_str().unwrap().contains("/trash/next/old/x.log"), "{p}");
    let r = blob_json(blazer_sort_run_preview(ctx, p["plan_id"].as_u64().unwrap(), rule.as_ptr(), rule.len(), j.as_ptr(), j.len()));
    assert_eq!(wait_done(ctx, r["job"].as_u64().unwrap()), STATE_DONE);
    let run_id = blob_json(blazer_sort_history(j.as_ptr(), j.len()))[0]["run_id"].as_u64().unwrap();
    assert_eq!(fs::read(Path::new(&trash).join(run_id.to_string()).join("old/x.log")).unwrap(), b"xx");
    assert!(!Path::new(&trash).join("next").exists());
    let u = blob_json(blazer_sort_undo(ctx, j.as_ptr(), j.len(), run_id));
    assert_eq!(u["restored"], 1, "{u}");
    blazer_ctx_free(ctx);
}

#[test]
fn prune_through_the_bridge() {
    let root = test_root("sorter_abi_prune");
    let j = root.join("journal.jsonl");
    let old_id = (std::time::SystemTime::now() - Duration::from_secs(120 * 86400))
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    fs::write(
        &j,
        format!(
            "{}\n",
            serde_json::json!({"Start":{"run_id":old_id,"rule_id":1,"rule_name":"r","dest_roots":[],"created_dirs":[]}})
        ),
    )
    .unwrap();
    let js = j.to_string_lossy().into_owned();
    assert_eq!(blazer_sort_prune(js.as_ptr(), js.len()), 1);
    assert_eq!(blazer_sort_prune(js.as_ptr(), js.len()), 0);
    let rel = "j.jsonl";
    assert!(blazer_sort_prune(rel.as_ptr(), rel.len()) < 0);
}

/// A Delete rule with two sources through the bridge: preview, run exactly,
/// undo.  The trash given here serves both sources; with none given (the
/// app) each source's own volume trash is used (`fs_sort::trash_roots_for`,
/// tested with two stand-in volumes in fs-sort; a different volume only on a
/// phone with an SD card).
#[test]
fn a_two_source_delete_preview_runs_and_undoes() {
    let root = test_root("sorter_abi_two_sources");
    let (a, b) = (root.join("a/logs"), root.join("b/logs"));
    for d in [&a, &b] {
        fs::create_dir_all(d).unwrap();
        fs::write(d.join("x.log"), b"xx").unwrap();
    }
    let trash = root.join("trash").to_string_lossy().into_owned();
    let j = root.join("journal.jsonl").to_string_lossy().into_owned();
    let ctx = blazer_ctx_new(2);
    let one = format!(r#"{{"path":"{}","recursive":true,"max_depth":32}}"#, a.display());
    let two = format!(r#"{}, {{"path":"{}","recursive":true,"max_depth":32}}"#, one, b.display());
    let rule = rule_json(&a, &a, "Delete", r#"{"Set":["log"]}"#, "").replace(&one, &two);
    assert!(rule.contains(&b.display().to_string()));
    let p = blob_json(blazer_sort_preview(ctx, rule.as_ptr(), rule.len(), j.as_ptr(), j.len(), trash.as_ptr(), trash.len()));
    assert_eq!(p["proceed"], 2, "{p}");
    let r = blob_json(blazer_sort_run_preview(ctx, p["plan_id"].as_u64().unwrap(), rule.as_ptr(), rule.len(), j.as_ptr(), j.len()));
    assert_eq!(wait_done(ctx, r["job"].as_u64().unwrap()), STATE_DONE);
    assert!(!a.join("x.log").exists() && !b.join("x.log").exists());
    let run_id = blob_json(blazer_sort_history(j.as_ptr(), j.len()))[0]["run_id"].as_u64().unwrap();
    let tj = blob_json(blazer_sort_trash(j.as_ptr(), j.len(), 0));
    assert_eq!((tj["files"].as_u64(), tj["roots"].as_u64()), (Some(2), Some(1)), "{tj}");
    let u = blob_json(blazer_sort_undo(ctx, j.as_ptr(), j.len(), run_id));
    assert_eq!(u["restored"], 2, "{u}");
    assert!(a.join("x.log").exists() && b.join("x.log").exists());
    blazer_ctx_free(ctx);
}
