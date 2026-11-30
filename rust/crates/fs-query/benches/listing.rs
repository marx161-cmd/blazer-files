//! Benchmark: list + stat + sort a directory of 50,000 files.
//!
//! Run with `cargo bench -p fs-query --bench listing` (release profile).
//! The fixture lives under the workspace `target/` directory and is reused
//! between runs when its entry count is right.

use std::path::{Path, PathBuf};
use std::time::Instant;

use fs_backend::{CancelToken, OpCtx};
use fs_local::LocalBackend;
use fs_query::{DirListing, MimeTable, SimpleCollator, SortSpec};
use fs_types::BPath;

const FILES: usize = 50_000;

fn fixture_dir() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest.join("../../target/bench-listing-50k")
}

fn ensure_fixture(dir: &Path) {
    let ok = std::fs::read_dir(dir)
        .map(|it| it.count() == FILES)
        .unwrap_or(false);
    if ok {
        return;
    }
    if dir.exists() {
        std::fs::remove_dir_all(dir).expect("remove old fixture");
    }
    std::fs::create_dir_all(dir).expect("create fixture dir");
    for i in 0..FILES {
        let name = match i % 4 {
            0 => format!("file{i}.txt"),
            1 => format!("data{i}.dat"),
            2 => format!("photo{i:06}.jpg"),
            _ => format!("plain{i}"),
        };
        std::fs::File::create(dir.join(name)).expect("create fixture file");
    }
}

fn main() {
    let dir = fixture_dir();
    ensure_fixture(&dir);
    // `BPath` rejects `..`; the fixture path is relative to the manifest.
    let dir = std::fs::canonicalize(&dir).unwrap_or(dir);

    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let root = BPath::parse(dir.to_str().unwrap().as_bytes()).unwrap();

    let mut best_list = f64::MAX;
    let mut best_sort = f64::MAX;
    let mut best_encode = f64::MAX;
    let mut bytes = 0usize;
    let mut count = 0usize;
    let rounds = 5;

    for _ in 0..rounds {
        let t0 = Instant::now();
        let entries = backend.list_entries(&root, &cx).expect("list");
        let list_ms = t0.elapsed().as_secs_f64() * 1000.0;
        count = entries.len();

        let t1 = Instant::now();
        let listing = DirListing::from_dir_entries(entries, &MimeTable::standard());
        let order = listing.order(&SortSpec::default(), true, &SimpleCollator);
        let sort_ms = t1.elapsed().as_secs_f64() * 1000.0;

        let t2 = Instant::now();
        let buf = listing.encode_with_order(&order);
        let encode_ms = t2.elapsed().as_secs_f64() * 1000.0;
        bytes = buf.len();

        best_list = best_list.min(list_ms);
        best_sort = best_sort.min(sort_ms);
        best_encode = best_encode.min(encode_ms);

        assert_eq!(order.len(), count);
    }

    println!("blazer-files bench: list + stat + sort + encode");
    println!("  entries:      {count}");
    println!("  list+stat:    {best_list:.1} ms");
    println!("  sort:         {best_sort:.1} ms");
    println!("  encode:       {best_encode:.1} ms");
    println!("  total:        {:.1} ms", best_list + best_sort + best_encode);
    println!("  buffer:       {:.1} MiB", bytes as f64 / (1024.0 * 1024.0));
    println!(
        "  throughput:   {:.0} entries/s",
        count as f64 / ((best_list + best_sort + best_encode) / 1000.0)
    );
}
