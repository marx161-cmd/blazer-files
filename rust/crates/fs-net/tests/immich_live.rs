//! Live tests against the owner's Immich server (comintern, 2.7.x).
//!
//! Off unless `BLAZER_IMMICH_LIVE=1`: without it every test prints
//! `SKIPPED:` and returns, so the normal suite never touches the server.
//! The secret comes from `IMMICH_SECRET_FILE` (a file holding an API key or
//! a session token), `IMMICH_API_KEY`, or
//! `/home/comrade/homelab/vault-stream/.env`, and is never printed.
//!
//! Read-only, except `live_upload_into_the_test_album`: it creates the album
//! `blazer-test` when it is missing and uploads `tests/data/blazer-test.png`
//! (32x32, fixed bytes, so later runs are server-side duplicates) into it.
//! Nothing is ever deleted.
//!
//! Run: `BLAZER_IMMICH_LIVE=1 cargo test -p fs-net --test immich_live -- --test-threads=1`

use std::io::Read;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fs_backend::{copy_node, Backend, CancelToken, CopyOpts, OpCtx};
use fs_net::immich::{api::Api, vfs, ImmichBackend};
use fs_net::{Credentials, NetConfig, Secret, StaticCredentials};
use fs_types::{BPath, FsErrorKind, RootSpec};
use serde_json::Value;

const HOST: &str = "100.109.55.11";
const PORT: u16 = 2283;
const TEST_ALBUM: &str = "blazer-test";

fn key() -> Option<String> {
    if std::env::var("BLAZER_IMMICH_LIVE").as_deref() != Ok("1") {
        println!("SKIPPED: set BLAZER_IMMICH_LIVE=1 to run against the Immich server");
        eprintln!("SKIPPED: set BLAZER_IMMICH_LIVE=1 to run against the Immich server");
        return None;
    }
    if let Ok(f) = std::env::var("IMMICH_SECRET_FILE") {
        return Some(std::fs::read_to_string(f).expect("secret file").trim().to_string());
    }
    if let Ok(k) = std::env::var("IMMICH_API_KEY") {
        return Some(k);
    }
    let text = std::fs::read_to_string("/home/comrade/homelab/vault-stream/.env").expect("vault-stream .env");
    text.lines()
        .find_map(|l| l.strip_prefix("IMMICH_API_KEY="))
        .map(|v| v.trim().trim_matches('"').to_string())
}

fn backend(key: &str) -> (ImmichBackend, tempfile::TempDir) {
    let root = RootSpec::Immich { host: HOST.into(), port: PORT };
    let mut c = StaticCredentials::new();
    c.add(root.clone(), Credentials { username: "api".into(), secret: Secret::Password(key.into()) });
    let staging = tempfile::tempdir().unwrap();
    let b = ImmichBackend::new(root, Arc::new(c), NetConfig::default(), Some(staging.path().to_path_buf())).unwrap();
    (b, staging)
}

fn api(key: &str) -> Api {
    Api::new(HOST, PORT, key.into(), Duration::from_secs(5), Duration::from_secs(30))
}

fn p(s: &str) -> BPath {
    BPath::parse(s.as_bytes()).unwrap()
}

fn names(b: &ImmichBackend, dir: &str, cx: &OpCtx<'_>) -> Vec<String> {
    let mut out = Vec::new();
    b.list(&p(dir), cx, &mut |e| {
        out.push(String::from_utf8(e.name).unwrap());
        ControlFlow::Continue(())
    })
    .unwrap_or_else(|e| panic!("list {dir}: {e}"));
    out
}

fn read_all(b: &ImmichBackend, path: &str, cx: &OpCtx<'_>) -> Vec<u8> {
    let mut out = Vec::new();
    b.open_read(&p(path), cx).unwrap().read_to_end(&mut out).unwrap();
    out
}

fn sha1_b64(bytes: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    data_encoding::BASE64.encode(&Sha1::digest(bytes))
}

#[test]
fn live_timeline_month_matches_the_server_bucket() {
    let Some(key) = key() else { return };
    let (b, _s) = backend(&key);
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    assert!(b.check(&cx).unwrap().starts_with("2."));
    let buckets = vfs::buckets(&api(&key).buckets("timeline").unwrap());
    // `BLAZER_IMMICH_MONTH=2026-04` checks a bigger month than the newest.
    let pick = std::env::var("BLAZER_IMMICH_MONTH").ok().and_then(|t| vfs::year_month_of(&t));
    let (y, m, count) = buckets
        .iter()
        .copied()
        .find(|(y, m, _)| pick.is_none_or(|w| w == (*y, *m)))
        .expect("the month is a bucket");
    let years = names(&b, "/Timeline", &cx);
    assert!(years.contains(&format!("{y:04}")), "{years:?}");
    assert!(names(&b, &format!("/Timeline/{y:04}"), &cx).contains(&format!("{m:02}")));
    let t = Instant::now();
    let files = names(&b, &format!("/Timeline/{y:04}/{m:02}"), &cx);
    println!("month {y}-{m:02}: {} files (bucket {count}) in {:?}", files.len(), t.elapsed());
    assert_eq!(files.len() as u64, count, "the month folder holds exactly the bucket's assets");
    let unique: std::collections::HashSet<_> = files.iter().collect();
    assert_eq!(unique.len(), files.len(), "names are unique");
}

#[test]
fn live_archive_month_matches_the_archive_bucket() {
    let Some(key) = key() else { return };
    let (b, _s) = backend(&key);
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    let buckets = vfs::buckets(&api(&key).buckets("archive").unwrap());
    let Some(&(y, m, count)) = buckets.first() else {
        println!("no archived assets on this server");
        return;
    };
    assert!(names(&b, "/", &cx).contains(&"Archive".to_string()));
    assert!(names(&b, "/Archive", &cx).contains(&format!("{y:04}")));
    let files = names(&b, &format!("/Archive/{y:04}/{m:02}"), &cx);
    println!("archive {y}-{m:02}: {} files (bucket {count})", files.len());
    assert_eq!(files.len() as u64, count);
    // An archived asset opens like any other.
    let file = format!("/Archive/{y:04}/{m:02}/{}", files[0]);
    let st = b.stat(&p(&file), false, &cx).unwrap();
    assert!(st.size > 0);
    // Nothing can be uploaded into the archive.
    assert_eq!(
        b.open_write(&p(&format!("/Archive/{y:04}/{m:02}/new.jpg")), fs_backend::WriteOpts::create_new(), &cx).err().map(|e| e.kind),
        Some(FsErrorKind::NotSupported)
    );
}

#[test]
fn live_album_listing_original_and_thumbnail() {
    let Some(key) = key() else { return };
    let (b, _s) = backend(&key);
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    let a = api(&key);
    let albums = vfs::album_rows(&a.albums().unwrap());
    let small = albums
        .iter()
        .filter(|r| r.count.unwrap_or(0) > 0 && r.name != TEST_ALBUM)
        .min_by_key(|r| r.count)
        .expect("an album with assets");
    assert!(names(&b, "/Albums", &cx).contains(&small.name));
    let dir = format!("/Albums/{}", small.name);
    let files = names(&b, &dir, &cx);
    println!("album {:?}: {} files, server says {:?}", small.name, files.len(), small.count);
    assert_eq!(Some(files.len() as u64), small.count);

    // An original streams byte-exact: its SHA-1 is the server's checksum.
    let file = format!("{dir}/{}", files[0]);
    let st = b.stat(&p(&file), false, &cx).unwrap();
    let id = b.asset_id(&p(&file), &cx).unwrap();
    let meta = a.asset(&id).unwrap();
    let bytes = read_all(&b, &file, &cx);
    assert_eq!(bytes.len() as u64, st.size);
    assert_eq!(Some(sha1_b64(&bytes).as_str()), meta.get("checksum").and_then(Value::as_str));

    // Random access through ranges.
    let mut h = b.open_read(&p(&file), &cx).unwrap();
    let mut buf = vec![0u8; 50];
    let off = (bytes.len() / 2) as u64;
    let n = h.read_at(off, &mut buf).unwrap();
    assert!(n > 0);
    assert_eq!(&buf[..n], &bytes[off as usize..off as usize + n]);
    let n = h.read_at(0, &mut buf).unwrap();
    assert_eq!(&buf[..n], &bytes[..n]);
    assert_eq!(h.read_at(st.size, &mut buf).unwrap(), 0);
    // A positional read fills the buffer to the end of the file (the
    // provider's FUSE proxy takes a short read as the end).
    let mut all = vec![0u8; bytes.len() + 10];
    assert_eq!(h.read_at(0, &mut all).unwrap(), bytes.len());
    assert_eq!(&all[..bytes.len()], &bytes[..]);

    let thumb = b.thumbnail(&p(&file), false, &cx).unwrap();
    assert!(thumb.starts_with(b"RIFF") || thumb.starts_with(&[0xFF, 0xD8]), "webp or jpeg");
}

#[test]
fn live_people_and_search() {
    let Some(key) = key() else { return };
    let (b, _s) = backend(&key);
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    let people = names(&b, "/People", &cx);
    println!("{} named people", people.len());
    assert!(!people.is_empty());
    assert!(!names(&b, &format!("/People/{}", people[0]), &cx).is_empty());
    // Smart search, or the file-name fallback when the server's ML is down.
    let t = Instant::now();
    let hits = names(&b, "/Search/IMG", &cx);
    println!("search: {} hits in {:?}", hits.len(), t.elapsed());
    // A query by meaning finds assets whose names do not contain it (smart
    // search needs the server's machine learning; skip when it is down).
    let meant = names(&b, "/Search/a dog on a beach", &cx);
    println!("smart search: {} hits", meant.len());
    if std::env::var("BLAZER_IMMICH_SMART").as_deref() == Ok("1") {
        assert!(meant.iter().any(|n| !n.to_lowercase().contains("dog")), "{meant:?}");
    }
    assert!(names(&b, "/Search", &cx).contains(&"IMG".to_string()));
}

#[test]
fn live_upload_into_the_test_album() {
    let Some(key) = key() else { return };
    let (b, _s) = backend(&key);
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    match b.mkdir(&p(&format!("/Albums/{TEST_ALBUM}")), None, &cx) {
        Ok(()) => println!("created album {TEST_ALBUM}"),
        Err(e) if e.kind == FsErrorKind::Exists => {}
        Err(e) => panic!("mkdir: {e}"),
    }
    let src_path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/blazer-test.png");
    let want = std::fs::read(src_path).unwrap();
    let local = fs_local::LocalBackend::new();
    let dest = format!("/Albums/{TEST_ALBUM}/blazer-test.png");
    let r = copy_node(&local, &p(src_path), &b, &p(&dest), &CopyOpts::default(), &cx, &mut |_| {});
    match r {
        Ok(_) => println!("uploaded (or deduplicated) into {TEST_ALBUM}"),
        Err(e) if e.kind == FsErrorKind::Exists => println!("already in {TEST_ALBUM}"),
        Err(e) => panic!("upload: {e}"),
    }
    let files = names(&b, &format!("/Albums/{TEST_ALBUM}"), &cx);
    assert!(files.contains(&"blazer-test.png".to_string()), "{files:?}");
    // Byte-exact round trip.
    assert_eq!(read_all(&b, &dest, &cx), want);
    let id = b.asset_id(&p(&dest), &cx).unwrap();

    // The same bytes under another name: the server reports a duplicate and
    // the album still holds one asset.
    let dup = format!("/Albums/{TEST_ALBUM}/blazer-test-dup.png");
    copy_node(&local, &p(src_path), &b, &p(&dup), &CopyOpts::default(), &cx, &mut |_| {}).unwrap();
    let after = names(&b, &format!("/Albums/{TEST_ALBUM}"), &cx);
    assert_eq!(after.iter().filter(|n| n.starts_with("blazer-test")).count(), 1, "{after:?}");
    assert_eq!(b.asset_id(&p(&dest), &cx).unwrap(), id);

    // "Add to album" = a copy inside the place: no bytes move, the server
    // gets the album add (here the asset is already in it: a no-op).
    // (A search lists file-name matches first, then smart results.)
    let hits = names(&b, "/Search/blazer-test", &cx);
    assert!(hits.contains(&"blazer-test.png".to_string()), "{hits:?}");
    copy_node(&b, &p("/Search/blazer-test/blazer-test.png"), &b, &p(&format!("/Albums/{TEST_ALBUM}/again.png")), &CopyOpts::default(), &cx, &mut |_| {})
        .unwrap();
    assert_eq!(b.asset_id(&p(&dest), &cx).unwrap(), id);

    // Nothing on the server can be removed from here.
    assert_eq!(b.remove(&p(&dest), false, &cx).unwrap_err().kind, FsErrorKind::NotSupported);
}
