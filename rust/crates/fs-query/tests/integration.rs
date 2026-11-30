//! Integration tests against the real local backend.

use std::io::Write;
use std::os::unix::fs::{symlink, MetadataExt};

use fs_backend::{CancelToken, OpCtx};
use fs_local::LocalBackend;
use fs_query::listing::reference_name_order;
use fs_query::*;
use fs_types::{BPath, ListingView};

fn tmp() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("blazer-query-")
        .tempdir_in(std::env::temp_dir())
        .unwrap()
}

fn bp(p: &std::path::Path) -> BPath {
    BPath::parse(p.to_str().unwrap().as_bytes()).unwrap()
}

struct Env {
    backend: LocalBackend,
    token: CancelToken,
}

impl Env {
    fn new() -> Self {
        Env { backend: LocalBackend::new(), token: CancelToken::new() }
    }
    fn cx(&self) -> OpCtx<'_> {
        OpCtx::new(&self.token)
    }
    fn list(&self, dir: &BPath) -> Vec<fs_backend::DirEntry> {
        self.backend.list_entries(dir, &self.cx()).unwrap()
    }
}

#[test]
fn listing_50k_roundtrips_and_order_matches_reference() {
    let t = tmp();
    let dir = t.path();
    let total = 50_000usize;
    for i in 0..total {
        // Mix names so natural sorting and extensions are both exercised.
        let name = match i % 5 {
            0 => format!("file{}.txt", i),
            1 => format!("data{}.dat", i),
            2 => format!(".hidden{}", i),
            3 => format!("#tmp{}.rs", i),
            _ => format!("plain{i}"),
        };
        let mut f = std::fs::File::create(dir.join(&name)).unwrap();
        // Vary sizes for size sorting.
        f.write_all(&vec![b'x'; i % 100]).unwrap();
    }
    // A few directories.
    for i in 0..10 {
        std::fs::create_dir(dir.join(format!("dir{i}"))).unwrap();
    }

    let env = Env::new();
    let root = bp(dir);
    let entries = env.list(&root);
    assert_eq!(entries.len(), total + 10);

    let mime = MimeTable::standard();
    let listing = DirListing::from_dir_entries(entries, &mime);
    let c = SimpleCollator;

    let started = std::time::Instant::now();
    let order = listing.order(&SortSpec::default(), true, &c);
    let sort_ms = started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(order.len(), total + 10);

    let reference = reference_name_order(&listing.entries);
    assert_eq!(order, reference, "engine order must match the reference sort");

    let buf = listing.encode_with_order(&order);
    let view = ListingView::parse(&buf).unwrap();
    assert_eq!(view.header.entry_count as usize, total + 10);
    assert_eq!(view.order(), order);
    assert_eq!(view.header.order_count as usize, total + 10);

    // Every name round-trips through the arena, and directories sort first.
    let mut names: Vec<Vec<u8>> = view
        .entries()
        .map(|e| e.name(view.arena).unwrap().to_vec())
        .collect();
    names.sort();
    let mut on_disk: Vec<Vec<u8>> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap().into_bytes())
        .collect();
    on_disk.sort();
    assert_eq!(names.len(), on_disk.len());
    for (a, b) in names.iter().zip(on_disk.iter()) {
        assert_eq!(a, b);
    }
    for pos in 0..10 {
        assert!(view.entry_by_order(pos).unwrap().kind().is_dir());
    }

    // Hidden filtering changes only the order array.
    let visible = listing.resort(&SortSpec::default(), false, &c);
    assert!(visible.len() < order.len());
    assert_eq!(visible.len(), total + 10 - (total / 5));

    // A different sort returns a different permutation.
    let by_size = listing.resort(&SortSpec::new(SortKey::Size, true), true, &c);
    assert_eq!(by_size.len(), order.len());
    assert_ne!(by_size, order);

    eprintln!(
        "50k listing: {} entries, sort {:.1} ms, buffer {} KiB",
        total + 10,
        sort_ms,
        buf.len() / 1024
    );
}

#[test]
fn search_matches_names_is_cancellable_and_stops_at_loops() {
    let t = tmp();
    std::fs::create_dir_all(t.path().join("a")).unwrap();
    std::fs::create_dir_all(t.path().join("b").join("sub")).unwrap();
    std::fs::write(t.path().join("a").join("file1.txt"), b"1").unwrap();
    std::fs::write(t.path().join("b").join("file2.txt"), b"2").unwrap();
    std::fs::write(t.path().join("b").join("sub").join("file10.txt"), b"3").unwrap();
    std::fs::write(t.path().join("Ärger.txt"), b"4").unwrap();
    // A loop back to the root.
    symlink(t.path(), t.path().join("b").join("loop")).unwrap();

    let env = Env::new();
    let root = bp(t.path());
    let mut hits = Vec::new();
    let stats = search(
        &env.backend,
        &root,
        b"file",
        &SearchOpts::default(),
        &env.cx(),
        &mut |h| {
            hits.push(h.path.display_lossy());
            std::ops::ControlFlow::Continue(())
        },
    )
    .unwrap();
    assert_eq!(stats.files_matched, 3, "hits: {hits:?}");
    assert!(stats.dirs_scanned >= 3);
    assert!(hits.iter().any(|h| h.ends_with("/file10.txt")));

    // Case-insensitive non-ASCII.
    let mut hits = Vec::new();
    search(
        &env.backend,
        &root,
        "ärg".as_bytes(),
        &SearchOpts::default(),
        &env.cx(),
        &mut |h| {
            hits.push(h.name.clone());
            std::ops::ControlFlow::Continue(())
        },
    )
    .unwrap();
    assert_eq!(hits, vec!["Ärger.txt".as_bytes().to_vec()]);

    // Wildcards.
    let mut n = 0;
    search(
        &env.backend,
        &root,
        b"file*.txt",
        &SearchOpts { wildcard: true, ..Default::default() },
        &env.cx(),
        &mut |_| {
            n += 1;
            std::ops::ControlFlow::Continue(())
        },
    )
    .unwrap();
    assert_eq!(n, 3);

    // Truncation.
    let stats = search(
        &env.backend,
        &root,
        b"file",
        &SearchOpts { max_results: 2, ..Default::default() },
        &env.cx(),
        &mut |_| std::ops::ControlFlow::Continue(()),
    )
    .unwrap();
    assert!(stats.truncated);
    assert_eq!(stats.files_matched, 2);

    // Cancel.
    env.token.cancel();
    let e = search(
        &env.backend,
        &root,
        b"file",
        &SearchOpts::default(),
        &env.cx(),
        &mut |_| std::ops::ControlFlow::Continue(()),
    )
    .unwrap_err();
    assert!(e.is_interrupted());
}

#[test]
fn search_skips_unreadable_subdirectories() {
    use std::os::unix::fs::PermissionsExt;
    if read_uid() == 0 {
        eprintln!("skipping: running as root");
        return;
    }
    let t = tmp();
    std::fs::create_dir(t.path().join("good")).unwrap();
    std::fs::create_dir(t.path().join("bad")).unwrap();
    std::fs::write(t.path().join("good").join("target.txt"), b"x").unwrap();
    std::fs::write(t.path().join("bad").join("target.txt"), b"y").unwrap();
    std::fs::set_permissions(t.path().join("bad"), std::fs::Permissions::from_mode(0o000)).unwrap();

    let env = Env::new();
    let root = bp(t.path());
    let mut hits = 0;
    let stats = search(
        &env.backend,
        &root,
        b"target",
        &SearchOpts::default(),
        &env.cx(),
        &mut |_| {
            hits += 1;
            std::ops::ControlFlow::Continue(())
        },
    )
    .unwrap();
    std::fs::set_permissions(t.path().join("bad"), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(hits, 1, "the readable hit is still found");
    assert_eq!(stats.errors, 1, "the unreadable directory is counted");
}

fn read_uid() -> u32 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in s.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            return rest.split_whitespace().next().unwrap().parse().unwrap_or(0);
        }
    }
    0
}

#[test]
fn dir_size_reports_both_sizes_and_dedupes_hardlinks() {
    let t = tmp();
    std::fs::create_dir(t.path().join("sub")).unwrap();
    let big = t.path().join("big.bin");
    std::fs::write(&big, vec![7u8; 200 * 1024]).unwrap();
    std::fs::write(t.path().join("small.bin"), vec![3u8; 50 * 1024]).unwrap();
    std::fs::write(t.path().join("sub").join("nested.bin"), vec![5u8; 100 * 1024]).unwrap();
    std::fs::hard_link(&big, t.path().join("big-link.bin")).unwrap();

    let env = Env::new();
    let root = bp(t.path());
    let size = dir_size(&env.backend, &root, &env.cx(), true, &mut |_| {}).unwrap();
    assert_eq!(size.files, 4);
    assert_eq!(size.dirs, 1);
    assert_eq!(size.errors, 0);

    // Apparent: every entry including directories, hardlink counted twice.
    let mut expected_apparent = 0u64;
    fn walk(dir: &std::path::Path, acc: &mut u64) {
        for e in std::fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let m = e.metadata().unwrap();
            *acc += m.len();
            if m.is_dir() {
                walk(&e.path(), acc);
            }
        }
    }
    walk(t.path(), &mut expected_apparent);
    assert_eq!(size.apparent, expected_apparent);

    // Allocated: the hardlink inode is counted once.
    let big_blocks = std::fs::metadata(&big).unwrap().blocks() * 512;
    let small_blocks = std::fs::metadata(t.path().join("small.bin")).unwrap().blocks() * 512;
    let nested_blocks = std::fs::metadata(t.path().join("sub").join("nested.bin")).unwrap().blocks() * 512;
    let sub_blocks = std::fs::metadata(t.path().join("sub")).unwrap().blocks() * 512;
    // The root itself is excluded, matching the properties screen.
    let expected_allocated = big_blocks + small_blocks + nested_blocks + sub_blocks;
    assert_eq!(size.allocated, expected_allocated);
    assert!(size.hardlink_deduped >= 1);

    // Without dedupe the hardlink is counted twice.
    let size2 = dir_size(&env.backend, &root, &env.cx(), false, &mut |_| {}).unwrap();
    assert_eq!(size2.allocated, expected_allocated + big_blocks);
    assert_eq!(size2.hardlink_deduped, 0);

    // A single file.
    let one = file_size(&env.backend, &bp(&big), &env.cx()).unwrap();
    assert_eq!(one.apparent, 200 * 1024);
    assert_eq!(one.allocated, big_blocks);
}

#[test]
fn checksums_match_known_vectors() {
    let t = tmp();
    let env = Env::new();
    let p = t.path().join("abc.txt");
    std::fs::write(&p, b"abc").unwrap();
    let c = checksum(
        &env.backend,
        &bp(&p),
        &[Algo::Blake3, Algo::Sha256],
        &env.cx(),
    )
    .unwrap();
    assert_eq!(c.bytes, 3);
    assert_eq!(
        c.sha256_hex().unwrap(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        c.blake3_hex().unwrap(),
        "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
    );

    let empty = t.path().join("empty");
    std::fs::write(&empty, b"").unwrap();
    let c = checksum(&env.backend, &bp(&empty), &[Algo::Blake3, Algo::Sha256], &env.cx()).unwrap();
    assert_eq!(
        c.sha256_hex().unwrap(),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        c.blake3_hex().unwrap(),
        "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
    );
}

#[test]
fn listing_wire_carries_names_links_and_large_files() {
    let t = tmp();
    std::fs::write(t.path().join("a.txt"), b"x").unwrap();
    symlink("a.txt", t.path().join("link")).unwrap();
    symlink("missing", t.path().join("broken")).unwrap();
    std::fs::create_dir(t.path().join("dir")).unwrap();

    let env = Env::new();
    let listing = DirListing::from_dir_entries(env.list(&bp(t.path())), &MimeTable::standard());
    let c = SimpleCollator;
    let buf = listing.encode(&SortSpec::default(), true, &c);
    let view = ListingView::parse(&buf).unwrap();
    assert_eq!(view.header.entry_count, 4);
    // Directories first.
    assert_eq!(view.entry_by_order(0).unwrap().kind(), fs_types::FileKind::Dir);
    // The healthy link resolves to a file; the dangling one has kind 0.
    let mut link_rec = None;
    let mut broken_rec = None;
    for e in view.entries() {
        match e.name(view.arena).unwrap() {
            b"link" => link_rec = Some(e),
            b"broken" => broken_rec = Some(e),
            _ => {}
        }
    }
    let link_rec = link_rec.unwrap();
    assert_eq!(link_rec.kind(), fs_types::FileKind::Symlink);
    assert_eq!(link_rec.target_kind(), fs_types::FileKind::File);
    assert_eq!(link_rec.link(view.arena).unwrap(), b"a.txt");
    let broken_rec = broken_rec.unwrap();
    assert_eq!(broken_rec.target_kind(), fs_types::FileKind::Unknown);
}
