//! Sorter date folders use the phone's local time, not UTC (2026-12-03 bug:
//! a file written at 00:30 local on 1 July was filed under 30 June).
//! Own test binary: it sets `TZ`, which no other test in this file reads.

use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, SystemTime};

use fs_sort::*;

struct NoDest;
impl DestView for NoDest {
    fn exists(&self, _: &Path) -> bool {
        false
    }
}

#[test]
fn date_folders_follow_local_time_with_dst() {
    std::env::set_var("TZ", "Europe/Berlin");
    // 2026-06-30 22:30:00 UTC = 2026-07-01 00:30 CEST (+2).
    let summer = SystemTime::UNIX_EPOCH + Duration::from_secs(1_782_858_600);
    assert_eq!(local_offset_at(summer).local_minus_utc(), 7200);
    // 2026-12-31 23:30:00 UTC = 2027-01-01 00:30 CET (+1).
    let winter = SystemTime::UNIX_EPOCH + Duration::from_secs(1_798_759_800);
    assert_eq!(local_offset_at(winter).local_minus_utc(), 3600);

    let r = SortRule {
        id: 1,
        name: "dates".into(),
        enabled: true,
        sources: vec![SourceSpec { path: "/src".into(), recursive: false, max_depth: 32 }],
        action: Action::Move {
            dest: DestSpec {
                root: "/dest".into(),
                template: "{year}/{month}/{day}".into(),
                mirror_source_subdirs: false,
            },
        },
        matcher: Matcher { extensions: ExtSet::Any, ..Default::default() },
        conflict: ConflictPolicy::RenameSuffix,
        triggers: Triggers::default(),
        schema_version: 1,
    };
    let file = |name: &str, mtime: SystemTime| ListedFile {
        path: format!("/src/{name}"),
        rel_path: name.into(),
        size: 1,
        mtime,
        mtime_ns: Some(0),
        hidden: false,
        key: None,
    };
    let listing = vec![file("a.jpg", summer), file("b.jpg", winter)];
    let p = plan(&r, &listing, &NoDest, winter + Duration::from_secs(86_400 * 30)).unwrap();
    let dsts: HashSet<String> = p.items.iter().map(|i| i.dst.clone()).collect();
    assert!(dsts.contains("/dest/2026/07/01/a.jpg"), "{dsts:?}");
    assert!(dsts.contains("/dest/2027/01/01/b.jpg"), "{dsts:?}");
}
