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
