//! Archive backend tests: reading every format, index invalidation, traversal
//! safety, symlink escapes, hardlinks, pack round trips.

use std::io::{Cursor, Write};
use std::sync::Arc;

use fs_archive::{
    ArchiveBackend, ArchiveFormat, ExtractConflict, ExtractCtx, PackCtx,
};
use fs_backend::{Backend, CancelToken, Create, OpCtx, WriteOpts};
use fs_local::LocalBackend;
use fs_types::{BPath, FileKind, Location};

fn bp(p: &std::path::Path) -> BPath {
    use std::os::unix::ffi::OsStrExt;
    BPath::parse(p.as_os_str().as_bytes()).unwrap()
}

fn open(path: &std::path::Path) -> (ArchiveBackend, LocalBackend, CancelToken) {
    let local = LocalBackend::new();
    let backend = ArchiveBackend::new(Location::local(bp(path)), Arc::new(LocalBackend::new()));
    (backend, local, CancelToken::new())
}

fn names(b: &ArchiveBackend, cx: &OpCtx<'_>) -> Vec<String> {
    let mut v = Vec::new();
    b.list(&BPath::root(), cx, &mut |e| {
        v.push(String::from_utf8_lossy(&e.name).into_owned());
        std::ops::ControlFlow::Continue(())
    })
    .unwrap();
    v.sort();
    v
}

fn read_all(b: &ArchiveBackend, p: &[u8], cx: &OpCtx<'_>) -> Vec<u8> {
    use std::io::Read;
    let mut absolute = vec![b'/'];
    absolute.extend_from_slice(p);
    let path = BPath::parse(&absolute).unwrap();
    let mut h = b.open_read(&path, cx).unwrap();
    let mut v = Vec::new();
    h.read_to_end(&mut v).unwrap();
    v
}

#[test]
fn zip_reads_listing_and_entries() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("a.zip");
    {
        let mut w = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        w.add_directory("dir/", o).unwrap();
        w.start_file("dir/hello.txt", o).unwrap();
        w.write_all(b"hello zip").unwrap();
        w.add_symlink("link", "dir/hello.txt", o).unwrap();
        w.finish().unwrap();
    }
    let (b, _local, token) = open(&path);
    let cx = OpCtx::new(&token);
    let n = names(&b, &cx);
    assert!(n.contains(&"dir".to_string()), "{n:?}");
    assert_eq!(read_all(&b, b"dir/hello.txt", &cx), b"hello zip");
    let link = BPath::parse(b"/link").unwrap();
    assert_eq!(
        b.read_link(&link, &cx).unwrap(),
        b"dir/hello.txt".to_vec()
    );
    let st = b.stat(&BPath::parse(b"/dir/hello.txt").unwrap(), true, &cx).unwrap();
    assert_eq!(st.kind, FileKind::File);
    assert_eq!(st.size, 9);
    // Directory stat through a synthetic parent.
    assert_eq!(
        b.stat(&BPath::parse(b"/dir").unwrap(), true, &cx).unwrap().kind,
        FileKind::Dir
    );
    // Read-only.
    assert!(b
        .mkdir(&BPath::parse(b"/x").unwrap(), None, &cx)
        .unwrap_err()
        .kind
        == fs_types::FsErrorKind::ReadOnly);
}

#[test]
fn apk_apks_xapk_jar_read_as_zip() {
    let t = tempfile::tempdir().unwrap();
    for name in ["app.apk", "Bundle.APKS", "game.xapk", "lib.jar"] {
        let path = t.path().join(name);
        {
            let mut w = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            w.start_file("AndroidManifest.xml", o).unwrap();
            w.write_all(b"manifest").unwrap();
            w.finish().unwrap();
        }
        let (b, _local, token) = open(&path);
        let cx = OpCtx::new(&token);
        assert_eq!(names(&b, &cx), vec!["AndroidManifest.xml".to_string()], "{name}");
        assert_eq!(read_all(&b, b"AndroidManifest.xml", &cx), b"manifest", "{name}");
    }
}

#[test]
fn zip_index_invalidates_on_change() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("inv.zip");
    let make = |extra: bool| {
        let mut w = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        w.start_file("a.txt", o).unwrap();
        w.write_all(b"a").unwrap();
        if extra {
            w.start_file("b.txt", o).unwrap();
            w.write_all(b"bb").unwrap();
        }
        w.finish().unwrap();
    };
    make(false);
    let (b, _l, token) = open(&path);
    let cx = OpCtx::new(&token);
    assert_eq!(names(&b, &cx), vec!["a.txt"]);
    std::thread::sleep(std::time::Duration::from_millis(5));
    make(true);
    // Same path, same index cache: must notice (size, mtime, inode).
    assert_eq!(names(&b, &cx), vec!["a.txt", "b.txt"]);
}

#[test]
fn tar_targz_tarzst_read() {
    let t = tempfile::tempdir().unwrap();
    // Build one tar, then compress it twice.
    let mut tar_bytes = Vec::new();
    {
        let mut tb = tar::Builder::new(&mut tar_bytes);
        let mut h = tar::Header::new_gnu();
        h.set_size(4);
        h.set_mode(0o644);
        h.set_mtime(1_600_000_000);
        h.set_entry_type(tar::EntryType::Regular);
        h.set_path("inside.txt").unwrap();
        h.set_cksum();
        tb.append(&h, b"data".as_slice()).unwrap();
        tb.finish().unwrap();
    }
    let plain = t.path().join("a.tar");
    std::fs::write(&plain, &tar_bytes).unwrap();
    let gz = t.path().join("a.tar.gz");
    {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(&tar_bytes).unwrap();
        std::fs::write(&gz, e.finish().unwrap()).unwrap();
    }
    let zst = t.path().join("a.tar.zst");
    std::fs::write(&zst, zstd::stream::encode_all(&tar_bytes[..], 3).unwrap()).unwrap();

    for p in [&plain, &gz, &zst] {
        let (b, _l, token) = open(p);
        let cx = OpCtx::new(&token);
        assert_eq!(names(&b, &cx), vec!["inside.txt"], "{}", p.display());
        assert_eq!(read_all(&b, b"inside.txt", &cx), b"data");
        let st = b.stat(&BPath::parse(b"/inside.txt").unwrap(), true, &cx).unwrap();
        assert_eq!(st.mtime_ns, Some(1_600_000_000 * 1_000_000_000));
    }
}

#[test]
fn single_gzip_is_a_one_entry_archive() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path().join("notes.txt.gz");
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(b"compressed text").unwrap();
    std::fs::write(&p, e.finish().unwrap()).unwrap();
    let (b, _l, token) = open(&p);
    let cx = OpCtx::new(&token);
    assert_eq!(names(&b, &cx), vec!["notes.txt"]);
    assert_eq!(read_all(&b, b"notes.txt", &cx), b"compressed text");
}

#[test]
fn sevenz_reads_listing_and_entries() {
    use sevenz_rust::{SevenZArchiveEntry, SevenZWriter};
    let t = tempfile::tempdir().unwrap();
    let p = t.path().join("a.7z");
    {
        let mut w = SevenZWriter::create(&p).unwrap();
        let mut e = SevenZArchiveEntry::new();
        e.name = "seven.txt".into();
        e.has_stream = true;
        e.size = 7;
        e.has_last_modified_date = true;
        e.last_modified_date = 0u64.into();
        w.push_archive_entry(e, Some(Cursor::new(b"seven 7".to_vec())))
            .unwrap();
        w.finish().unwrap();
    }
    let (b, _l, token) = open(&p);
    let cx = OpCtx::new(&token);
    assert_eq!(names(&b, &cx), vec!["seven.txt"]);
    assert_eq!(read_all(&b, b"seven.txt", &cx), b"seven 7");
}

fn write_tar(path: &std::path::Path, entries: &[(&str, tar::EntryType, &[u8], Option<&str>)]) {
    let mut bytes = Vec::new();
    {
        let mut tb = tar::Builder::new(&mut bytes);
        for (name, kind, data, link) in entries {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_mtime(1_600_000_000);
            h.set_entry_type(*kind);
            h.set_path(name).unwrap();
            if let Some(l) = link {
                h.set_link_name(l).unwrap();
            }
            h.set_cksum();
            tb.append(&h, *data).unwrap();
        }
        tb.finish().unwrap();
    }
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn extraction_refuses_traversal_and_escaping_symlinks() {
    let t = tempfile::tempdir().unwrap();
    let tar_path = t.path().join("evil.tar");
    write_tar(
        &tar_path,
        &[
            // A backslash is a normal character on Unix, so tar accepts this
            // name; the sanitizer must treat it as a traversal.
            ("..\\outside.txt", tar::EntryType::Regular, b"evil", None),
            ("ok.txt", tar::EntryType::Regular, b"fine", None),
            ("escape", tar::EntryType::Symlink, b"", Some("../../outside")),
        ],
    );
    let (b, _l, token) = open(&tar_path);
    let cx = OpCtx::new(&token);
    // Bad names are never listed.
    let n = names(&b, &cx);
    assert!(!n.iter().any(|x| x.contains("outside")));
    let dest = t.path().join("out");
    std::fs::create_dir(&dest).unwrap();
    let dest_b = LocalBackend::new();
    let mut ask = |_: &fs_archive::ArchiveEntry| Ok(ExtractConflict::Skip);
    let mut ctl = || Ok(());
    let mut prog = |_: u64| {};
    let mut ectx = ExtractCtx {
        ask: &mut ask,
        control: &mut ctl,
        progress: &mut prog,
    };
    let stats = b.extract(&dest_b, &bp(&dest), &cx, &mut ectx).unwrap();
    assert_eq!(stats.skipped, 2, "bad name and escaping symlink are skipped");
    assert_eq!(std::fs::read(dest.join("ok.txt")).unwrap(), b"fine");
    assert!(!t.path().join("outside.txt").exists());
    assert!(!dest.join("escape").exists());
}

#[test]
fn extraction_writes_normal_entries_and_symlinks_inside() {
    let t = tempfile::tempdir().unwrap();
    let tar_path = t.path().join("ok.tar");
    write_tar(
        &tar_path,
        &[
            ("data.txt", tar::EntryType::Regular, b"payload", None),
            ("inside", tar::EntryType::Symlink, b"", Some("data.txt")),
        ],
    );
    let (b, _l, token) = open(&tar_path);
    let cx = OpCtx::new(&token);
    let dest = t.path().join("out");
    std::fs::create_dir(&dest).unwrap();
    let dest_b = LocalBackend::new();
    let mut bytes = 0u64;
    let mut ask = |_: &fs_archive::ArchiveEntry| Ok(ExtractConflict::Skip);
    let mut ctl = || Ok(());
    let mut prog = |n: u64| bytes += n;
    let mut ectx = ExtractCtx {
        ask: &mut ask,
        control: &mut ctl,
        progress: &mut prog,
    };
    b.extract(&dest_b, &bp(&dest), &cx, &mut ectx).unwrap();
    assert_eq!(bytes, 7);
    assert_eq!(std::fs::read(dest.join("data.txt")).unwrap(), b"payload");
    let link = std::fs::read_link(dest.join("inside")).unwrap();
    assert_eq!(link, std::path::Path::new("data.txt"));
}

#[test]
fn tar_hardlink_resolves_to_the_target_content() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path().join("hard.tar");
    write_tar(
        &p,
        &[
            ("target.txt", tar::EntryType::Regular, b"shared", None),
            ("hard.txt", tar::EntryType::Link, b"", Some("target.txt")),
        ],
    );
    let (b, _l, token) = open(&p);
    let cx = OpCtx::new(&token);
    let n = names(&b, &cx);
    assert!(n.contains(&"hard.txt".to_string()));
    assert_eq!(read_all(&b, b"target.txt", &cx), b"shared");
}

#[test]
fn pack_zip_tar_and_read_back() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::write(src.join("a.txt"), b"alpha").unwrap();
    std::fs::write(src.join("sub/b.txt"), b"beta").unwrap();
    let local = Arc::new(LocalBackend::new());
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let sources = vec![(local.clone() as Arc<dyn Backend>, bp(&src))];

    for (name, format) in [
        ("out.zip", ArchiveFormat::Zip),
        ("out.tar", ArchiveFormat::Tar),
        ("out.tar.gz", ArchiveFormat::TarGz),
        ("out.tar.zst", ArchiveFormat::TarZst),
    ] {
        let path = t.path().join(name);
        let mut out = local
            .open_write(
                &bp(&path),
                WriteOpts {
                    create: Create::Exclusive,
                    truncate: false,
                    append: false,
                    mode: None,
                    in_place: false,
                },
                &cx,
            )
            .unwrap();
        let mut ctl = || Ok(());
        let mut prog = |_: u64| {};
        let mut pctx = PackCtx {
            control: &mut ctl,
            progress: &mut prog,
        };
        fs_archive::pack_to(&sources, out.as_mut(), format, None, &cx, &mut pctx).unwrap();
        out.finish().unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() > 0);
        let (b, _l, token2) = open(&path);
        let cx2 = OpCtx::new(&token2);
        let content = read_all(&b, b"src/a.txt", &cx2);
        assert_eq!(content, b"alpha", "{name}");
        assert_eq!(read_all(&b, b"src/sub/b.txt", &cx2), b"beta");
    }
}

/// Step 4 (archives UI): a folder that is both an explicit entry and implied by
/// its children is ONE row, in either order, and a member stored twice (tar
/// appends) is one row carrying the later member's size.
#[test]
fn listing_has_one_row_per_name() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("dupes.zip");
    {
        let mut w = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        // explicit first, then children
        w.add_directory("trip/", o).unwrap();
        w.start_file("trip/a.jpg", o).unwrap();
        w.write_all(b"aaaa").unwrap();
        // children first, then the explicit entry
        w.start_file("late/b.jpg", o).unwrap();
        w.write_all(b"bb").unwrap();
        w.add_directory("late/", o).unwrap();
        w.finish().unwrap();
    }
    let (b, _local, token) = open(&path);
    let cx = OpCtx::new(&token);
    assert_eq!(names(&b, &cx), vec!["late".to_string(), "trip".to_string()]);

    let tar_path = t.path().join("twice.tar");
    {
        let mut builder = tar::Builder::new(std::fs::File::create(&tar_path).unwrap());
        for body in [&b"first"[..], &b"second version"[..]] {
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            builder.append_data(&mut h, "notes.txt", body).unwrap();
        }
        builder.finish().unwrap();
    }
    let (b, _local, token) = open(&tar_path);
    let cx = OpCtx::new(&token);
    let mut rows = Vec::new();
    b.list(&BPath::root(), &cx, &mut |e| {
        rows.push((String::from_utf8_lossy(&e.name).into_owned(), e.stat.size));
        std::ops::ControlFlow::Continue(())
    })
    .unwrap();
    assert_eq!(rows, vec![("notes.txt".to_string(), 14)]);
}
