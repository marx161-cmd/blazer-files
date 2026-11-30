//! Review-07 regressions for the archive remote path and streaming edge cases.

mod support;

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use fs_archive::{ArchiveBackend, ArchiveFormat, ExtractConflict, PackCtx};
use fs_backend::{Backend, CancelToken, Create, OpCtx, WriteOpts};
use fs_local::LocalBackend;
use fs_types::BPath;
use support::*;

fn zip_with(path: &Path, entries: &[(&str, Option<&str>, &[u8])]) {
    let f = std::fs::File::create(path).unwrap();
    let mut w = zip::ZipWriter::new(f);
    let o = zip::write::SimpleFileOptions::default();
    for (name, link, data) in entries {
        match link {
            Some(l) => w.add_symlink(*name, *l, o).unwrap(),
            None => {
                if name.ends_with('/') {
                    w.add_directory(*name, o).unwrap();
                } else {
                    w.start_file(*name, o).unwrap();
                    w.write_all(data).unwrap();
                }
            }
        }
    }
    w.finish().unwrap();
}

fn tar_with(path: &Path, entries: &[(&str, Option<&str>, &[u8])]) {
    let mut b = tar::Builder::new(Vec::new());
    for (name, link, data) in entries {
        let mut h = tar::Header::new_gnu();
        h.set_mode(0o755);
        match link {
            Some(l) => {
                h.set_entry_type(tar::EntryType::Symlink);
                h.set_size(0);
                b.append_link(&mut h, name, l).unwrap();
            }
            None if name.ends_with('/') => {
                h.set_entry_type(tar::EntryType::Directory);
                h.set_size(0);
                b.append_data(&mut h, name, &b""[..]).unwrap();
            }
            None => {
                h.set_entry_type(tar::EntryType::Regular);
                h.set_size(data.len() as u64);
                b.append_data(&mut h, name, *data).unwrap();
            }
        }
    }
    std::fs::write(path, b.into_inner().unwrap()).unwrap();
}

/// M1: a failed remote Replace must leave the user's original intact.
#[test]
fn remote_replace_preserves_the_original_on_failure() {
    let t = tempfile::tempdir().unwrap();
    let arch = t.path().join("a.zip");
    zip_with(&arch, &[("thesis.docx", None, &vec![b'N'; 200_000])]);
    let out = t.path().join("share");
    std::fs::create_dir_all(&out).unwrap();
    let original = b"THE ONLY COPY OF MY THESIS".repeat(100);
    std::fs::write(out.join("thesis.docx"), &original).unwrap();

    let remote = Remoteish::new();
    remote.faults.lock().unwrap().fail_write_after_any = Some(65536);
    let (r, asked) = extract_with(&arch, &remote, &out, ExtractConflict::Replace);
    let now = std::fs::read(out.join("thesis.docx")).ok();
    eprintln!("remote: {r:?}, asked {asked}, now {:?} bytes", now.as_ref().map(|v| v.len()));
    assert!(r.is_err());
    assert_eq!(asked, 1);
    assert_eq!(now.as_deref(), Some(&original[..]), "original was destroyed");

    // No temp or backup litter is left behind.
    let names: Vec<_> = std::fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n != "thesis.docx")
        .collect();
    assert!(names.is_empty(), "left behind: {names:?}");
}

/// M1/N8d: a remote read error leaves no partial file.
#[test]
fn remote_read_error_leaves_no_partial() {
    let t = tempfile::tempdir().unwrap();
    let arch = t.path().join("bad.zip");
    zip_with(&arch, &[("big.bin", None, &vec![0x5Au8; 300_000])]);
    let mut raw = std::fs::read(&arch).unwrap();
    for i in 0..raw.len() - 4 {
        if raw[i..i + 4] == [0x50, 0x4b, 0x01, 0x02] {
            raw[i + 16] ^= 0xff;
        }
        if raw[i..i + 4] == [0x50, 0x4b, 0x03, 0x04] {
            raw[i + 14] ^= 0xff;
        }
    }
    std::fs::write(&arch, &raw).unwrap();
    let out = t.path().join("share");
    std::fs::create_dir_all(&out).unwrap();
    let remote = Remoteish::new();
    let (r, _) = extract_with(&arch, &remote, &out, ExtractConflict::Skip);
    assert!(r.is_err());
    assert!(
        std::fs::metadata(out.join("big.bin")).is_err(),
        "partial file left on the remote path"
    );
    let names: Vec<_> = std::fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(names.is_empty(), "left behind: {names:?}");
}

/// N8a: remote extraction creates parents for a nested file with no directory
/// entries.
#[test]
fn remote_nested_file_creates_parents() {
    let t = tempfile::tempdir().unwrap();
    let arch = t.path().join("nested.zip");
    zip_with(&arch, &[("photos/2024/a.jpg", None, b"jpeg")]);
    let out = t.path().join("share");
    std::fs::create_dir_all(&out).unwrap();
    let remote = Remoteish::new();
    let (r, _) = extract_with(&arch, &remote, &out, ExtractConflict::Skip);
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(std::fs::read(out.join("photos/2024/a.jpg")).unwrap(), b"jpeg");
}

/// N8c: remote mkdir must not follow a pre-existing server symlink.
#[test]
fn remote_mkdir_does_not_follow_a_symlink() {
    let t = tempfile::tempdir().unwrap();
    let outside = t.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let out = t.path().join("share");
    std::fs::create_dir_all(&out).unwrap();
    std::os::unix::fs::symlink(&outside, out.join("x")).unwrap();
    let arch = t.path().join("d.zip");
    zip_with(&arch, &[("x/evil/", None, b""), ("x/evil/deeper/", None, b"")]);
    let remote = Remoteish::new();
    let (r, _) = extract_with(&arch, &remote, &out, ExtractConflict::Skip);
    eprintln!("remote: {r:?}; outside/evil: {}", outside.join("evil").exists());
    assert!(!outside.join("evil").exists(), "mkdir followed the symlink");
}

/// N7: two archive links that chain through each other are refused.
#[test]
fn chained_archive_symlinks_are_refused() {
    let t = tempfile::tempdir().unwrap();
    let arch = t.path().join("chain.tar");
    tar_with(
        &arch,
        &[("sub/", None, b""), ("sub/b", Some(".."), b""), ("a", Some("sub/b/.."), b"")],
    );
    let target = t.path().join("box").join("out");
    std::fs::create_dir_all(&target).unwrap();
    let (r, _) = extract_local(&arch, &target, ExtractConflict::Skip);
    assert!(r.is_ok(), "{r:?}");
    let escaped = target.join("a");
    if let Ok(real) = std::fs::canonicalize(&escaped) {
        let parent = std::fs::canonicalize(t.path().join("box")).unwrap();
        assert!(real.starts_with(&parent) && real != parent, "{} escaped", real.display());
    }
}

/// R3 nit: an over-long link target is rejected, not truncated.
#[test]
fn overlong_link_target_is_rejected() {
    let t = tempfile::tempdir().unwrap();
    let arch = t.path().join("long.zip");
    let long = "a".repeat(5000);
    zip_with(&arch, &[("link", Some(&long), b"")]);
    let local: Arc<dyn Backend> = Arc::new(LocalBackend::new());
    let ab = ArchiveBackend::new(loc(&arch), local);
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let listed = ab.listed_entries(&cx).unwrap();
    assert!(listed.is_empty(), "an over-long link target was offered");
}

/// M5: a multi-member gzip extracts every member.
#[test]
fn multi_member_gz_extracts_all_members() {
    let t = tempfile::tempdir().unwrap();
    let gz = t.path().join("log.txt.gz");
    let mut bytes = Vec::new();
    for part in [&b"first member\n"[..], &b"second member\n"[..]] {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(part).unwrap();
        bytes.extend(e.finish().unwrap());
    }
    std::fs::write(&gz, &bytes).unwrap();
    let out = t.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let (r, _) = extract_local(&gz, &out, ExtractConflict::Skip);
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(
        std::fs::read(out.join("log.txt")).unwrap(),
        b"first member\nsecond member\n"
    );
}

/// M2: a tar pack of a file that grew after stat writes exactly the declared
/// bytes and still produces a readable archive (no silent corruption).
#[test]
fn tar_pack_of_a_changed_file_is_not_corrupt() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("album");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a_recording.m4a"), vec![b'A'; 10_000]).unwrap();
    std::fs::write(dir.join("b_photo.jpg"), vec![b'B'; 3000]).unwrap();
    std::fs::write(dir.join("c_notes.txt"), b"notes").unwrap();
    let rb = Arc::new(Remoteish::new());
    rb.faults
        .lock()
        .unwrap()
        .stat_size_minus
        .insert(b"a_recording.m4a".to_vec(), 1000);
    let src: Arc<dyn Backend> = rb;
    let out = t.path().join("album.tar");
    let local = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut w = local
        .open_write(
            &bp(&out),
            WriteOpts {
                create: Create::Exclusive,
                truncate: true,
                append: false,
                mode: None,
                in_place: false,
            },
            &cx,
        )
        .unwrap();
    let mut control = || Ok(());
    let mut progress = |_d: u64| {};
    let mut pctx = PackCtx {
        control: &mut control,
        progress: &mut progress,
    };
    let r = fs_archive::pack_to(
        &[(src, bp(&dir))],
        w.as_mut(),
        ArchiveFormat::Tar,
        None,
        &cx,
        &mut pctx,
    );
    w.finish().unwrap();
    assert!(r.is_ok(), "{r:?}");
    let mut a = tar::Archive::new(std::fs::File::open(&out).unwrap());
    let mut seen = Vec::new();
    for e in a.entries().unwrap() {
        seen.push(String::from_utf8_lossy(&e.unwrap().path_bytes()).into_owned());
    }
    assert!(seen.iter().any(|n| n.ends_with("b_photo.jpg")), "{seen:?}");
    assert!(seen.iter().any(|n| n.ends_with("c_notes.txt")), "{seen:?}");
}

/// M2: a file that shrank under stat must fail the pack, not write a corrupt
/// archive.
#[test]
fn tar_pack_of_a_file_that_shrank_fails() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("album");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.bin"), vec![b'A'; 10_000]).unwrap();
    let rb = Arc::new(Remoteish::new());
    rb.faults.lock().unwrap().read_limit.insert(b"a.bin".to_vec(), 9000);
    let src: Arc<dyn Backend> = rb;
    let out = t.path().join("album.tar");
    let local = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut w = local
        .open_write(
            &bp(&out),
            WriteOpts { create: Create::Exclusive, truncate: true, append: false, mode: None, in_place: false },
            &cx,
        )
        .unwrap();
    let mut control = || Ok(());
    let mut progress = |_d: u64| {};
    let mut pctx = PackCtx { control: &mut control, progress: &mut progress };
    let r = fs_archive::pack_to(
        &[(src, bp(&dir))],
        w.as_mut(),
        ArchiveFormat::Tar,
        None,
        &cx,
        &mut pctx,
    );
    let _ = w.finish();
    assert!(r.is_err(), "a short read was packed as success: {r:?}");
}

/// M5: concatenated xz streams are all read.
#[test]
fn concatenated_xz_extracts_all_streams() {
    let t = tempfile::tempdir().unwrap();
    let mut bytes = Vec::new();
    for part in [&b"first stream
"[..], &b"second stream
"[..]] {
        let mut out = Vec::new();
        lzma_rs::xz_compress(&mut std::io::Cursor::new(part), &mut out).unwrap();
        bytes.extend(out);
    }
    let path = t.path().join("log.txt.xz");
    std::fs::write(&path, &bytes).unwrap();
    let out = t.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let (r, _) = extract_local(&path, &out, ExtractConflict::Skip);
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(
        std::fs::read(out.join("log.txt")).unwrap(),
        b"first stream
second stream
"
    );
}

/// X2/D7 regression: encrypted zip round-trips (password path).
#[test]
fn encrypted_zip_round_trips() {
    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("secret.txt"), b"pin 1234").unwrap();
    let out = t.path().join("out.zip");
    let local = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut w = std::fs::File::create(&out).unwrap();
    let mut control = || Ok(());
    let mut progress = |_d: u64| {};
    let mut pctx = PackCtx {
        control: &mut control,
        progress: &mut progress,
    };
    fs_archive::pack_zip_seekable(
        &[(
            Arc::new(local.clone()) as Arc<dyn Backend>,
            bp(&t.path().join("secret.txt")),
        )],
        &mut w,
        Some("hunter2"),
        &cx,
        &mut pctx,
    )
    .unwrap();
    let mut z = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
    assert!(z.by_index_raw(0).unwrap().encrypted());
    use std::io::Read;
    let mut data = Vec::new();
    z.by_index_decrypt(0, b"hunter2")
        .unwrap()
        .read_to_end(&mut data)
        .unwrap();
    assert_eq!(data, b"pin 1234");
    let _ = BPath::root();
}
