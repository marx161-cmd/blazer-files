//! Fixes after the round-2 review (2026-12-16): duplicate sources, per-volume
//! trash, prune guard, watcher stop, pattern lines, Kotlin pattern fixture.

use std::path::Path;
use std::time::SystemTime;

use fs_sort::*;

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn rule_with_sources(sources: &[(&str, bool)]) -> SortRule {
    SortRule {
        id: 1,
        name: "dup".into(),
        enabled: true,
        sources: sources
            .iter()
            .map(|(p, rec)| SourceSpec { path: p.to_string(), recursive: *rec, max_depth: 32 })
            .collect(),
        action: Action::Delete,
        matcher: Matcher::default(),
        conflict: ConflictPolicy::RenameSuffix,
        triggers: Triggers::default(),
        schema_version: 1,
    }
}

fn has(errors: &[RuleError], needle: &str) -> bool {
    errors.iter().any(|e| e.0.contains(needle))
}

#[test]
fn the_same_source_twice_is_refused_in_any_spelling() {
    // Android aliases (not on this host: compared by normalised spelling).
    for (a, b) in [
        ("/sdcard/Download", "/storage/emulated/0/Download"),
        ("/storage/self/primary/Download", "/sdcard/Download/"),
        ("/sdcard/Download", "/sdcard//Download/."),
    ] {
        let e = validate(&rule_with_sources(&[(a, false), (b, false)]));
        assert!(has(&e, "listed twice"), "{a} + {b}: {e:?}");
    }
    // Real folders: a symlink to the same folder, by (device, inode).
    let t = tempfile::tempdir().unwrap();
    let real = t.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    let link = t.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let e = validate(&rule_with_sources(&[(&s(&real), false), (&s(&link), false)]));
    assert!(has(&e, "listed twice"), "{e:?}");
    // One inside another, reached through a symlink, under a recursive source.
    std::fs::create_dir_all(real.join("inner")).unwrap();
    let e = validate(&rule_with_sources(&[(&s(&real), true), (&s(&link.join("inner")), true)]));
    assert!(has(&e, "redundant under a recursive source"), "{e:?}");
    // Distinct folders, or nested under a NON-recursive source, stay fine.
    let other = t.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    assert!(validate(&rule_with_sources(&[(&s(&real), true), (&s(&other), true)])).is_empty());
    assert!(validate(&rule_with_sources(&[(&s(&real), false), (&s(&real.join("inner")), false)])).is_empty());
    // A doubled source never reaches a plan.
    let r = rule_with_sources(&[(&s(&real), false), (&s(&link), false)]);
    assert!(plan(&r, &[], &DiskDestView, SystemTime::now()).is_err());
}

fn start_line(run_id: u64, dest_roots: &[String]) -> String {
    serde_json::json!({"Start":{"run_id":run_id,"rule_id":1,"rule_name":"r","dest_roots":dest_roots,"created_dirs":[]}})
        .to_string()
}

/// A trash folder that cannot be seen right now (volume unmounted, or not
/// readable) keeps its run; only NotFound with the volume root present drops it.
#[test]
fn prune_keeps_a_run_whose_trash_volume_is_missing_or_unreadable() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let journal = t.path().join("journal.jsonl");
    let now = SystemTime::now();
    let base = now.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_millis() as u64 - 100 * 86_400_000;
    let (unmounted, locked, gone) = (base, base + 1, base + 2);
    // an SD card that is not mounted: the volume root itself is missing
    let unmounted_dir = t.path().join("storage/ABCD-1234/.blazer-trash").join(unmounted.to_string());
    // a volume that is there but cannot be read
    let locked_vol = t.path().join("locked");
    std::fs::create_dir_all(locked_vol.join(".blazer-trash").join(locked.to_string())).unwrap();
    let locked_dir = locked_vol.join(".blazer-trash").join(locked.to_string());
    // a volume that is there and readable, the run's trash folder emptied away
    let vol = t.path().join("vol");
    std::fs::create_dir_all(vol.join(".blazer-trash")).unwrap();
    let gone_dir = vol.join(".blazer-trash").join(gone.to_string());
    let lines = [
        start_line(unmounted, &[s(&unmounted_dir)]),
        start_line(locked, &[s(&locked_dir)]),
        start_line(gone, &[s(&gone_dir)]),
    ];
    std::fs::write(&journal, lines.join("\n") + "\n").unwrap();
    std::fs::set_permissions(&locked_vol, std::fs::Permissions::from_mode(0o000)).unwrap();
    let dropped = prune_journal(&journal, now, JOURNAL_MAX_AGE);
    std::fs::set_permissions(&locked_vol, std::fs::Permissions::from_mode(0o755)).unwrap();
    let ids: Vec<u64> = journal_runs(&journal).unwrap().iter().map(|r| r.run_id).collect();
    // (as root, mode 000 locks nothing: the folder is simply found and kept)
    assert_eq!(dropped.unwrap(), 1);
    assert!(ids.contains(&unmounted), "unmounted volume dropped its run: {ids:?}");
    assert!(ids.contains(&locked), "unreadable volume dropped its run: {ids:?}");
    assert!(!ids.contains(&gone), "a trash folder surely gone keeps its run: {ids:?}");
}
