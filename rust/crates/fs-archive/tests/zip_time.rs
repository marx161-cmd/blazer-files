//! Zip entry times (2026-12-03 phone bug: entries showed one hour late).
//! The DOS date/time in a zip is LOCAL wall time; the extended-timestamp
//! field, when present, is UTC and wins.  Own test binary: it sets `TZ`.

use std::io::Write;
use std::sync::Arc;

use fs_archive::{ArchiveBackend, ArchiveFormat, PackCtx};
use fs_backend::{Backend, CancelToken, Create, OpCtx, WriteOpts};
use fs_local::LocalBackend;
use fs_types::{BPath, Location};

fn bp(p: &std::path::Path) -> BPath {
    use std::os::unix::ffi::OsStrExt;
    BPath::parse(p.as_os_str().as_bytes()).unwrap()
}

fn mtime_of(zip_path: &std::path::Path, entry: &str) -> Option<i64> {
    let b = ArchiveBackend::new(Location::local(bp(zip_path)), Arc::new(LocalBackend::new()));
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let p = BPath::parse(format!("/{entry}").as_bytes()).unwrap();
    b.stat(&p, false, &cx).unwrap().mtime_ns
}

// 2026-06-15 14:30:00 CEST = 12:30:00 UTC.
const JUNE_1430_CEST: i64 = 1_781_526_600;

#[test]
fn zip_times_are_local_wall_time_and_ut_wins() {
    std::env::set_var("TZ", "Europe/Berlin");
    let t = tempfile::tempdir().unwrap();

    // 1. DOS time only (what many writers store): local wall time.
    let dos_only = t.path().join("dos.zip");
    {
        let mut z = zip::ZipWriter::new(std::fs::File::create(&dos_only).unwrap());
        let o = zip::write::SimpleFileOptions::default()
            .last_modified_time(zip::DateTime::from_date_and_time(2026, 6, 15, 14, 30, 0).unwrap());
        z.start_file("a.txt", o).unwrap();
        z.write_all(b"a").unwrap();
        z.finish().unwrap();
    }
    assert_eq!(mtime_of(&dos_only, "a.txt"), Some(JUNE_1430_CEST * 1_000_000_000));

    // 2. Info-ZIP's extended timestamp (0x5455, UTC) beats a disagreeing DOS field.
    let with_ut = t.path().join("ut.zip");
    {
        let mut z = zip::ZipWriter::new(std::fs::File::create(&with_ut).unwrap());
        let mut o = zip::write::FileOptions::<zip::write::ExtendedFileOptions>::default()
            .last_modified_time(zip::DateTime::from_date_and_time(2001, 1, 1, 0, 0, 0).unwrap());
        let mut ut = vec![1u8];
        ut.extend_from_slice(&(JUNE_1430_CEST as u32).to_le_bytes());
        o.add_extra_data(0x5455, ut.into_boxed_slice(), false).unwrap();
        z.start_file("b.txt", o).unwrap();
        z.write_all(b"b").unwrap();
        z.finish().unwrap();
    }
    assert_eq!(mtime_of(&with_ut, "b.txt"), Some(JUNE_1430_CEST * 1_000_000_000));

    // 3. Our own pack stores the file's mtime as local wall time and reads it back.
    let src = t.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    let f = src.join("c.txt");
    std::fs::write(&f, b"c").unwrap();
    let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(JUNE_1430_CEST as u64);
    std::fs::File::options().write(true).open(&f).unwrap().set_modified(when).unwrap();
    let out_path = t.path().join("packed.zip");
    let local = Arc::new(LocalBackend::new());
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut out = local
        .open_write(
            &bp(&out_path),
            WriteOpts { create: Create::Exclusive, truncate: false, append: false, mode: None, in_place: false },
            &cx,
        )
        .unwrap();
    let mut ctl = || Ok(());
    let mut prog = |_: u64| {};
    let mut pctx = PackCtx { control: &mut ctl, progress: &mut prog };
    let sources = vec![(local.clone() as Arc<dyn Backend>, bp(&src))];
    fs_archive::pack_to(&sources, out.as_mut(), ArchiveFormat::Zip, None, &cx, &mut pctx).unwrap();
    out.finish().unwrap();
    let mut z = zip::ZipArchive::new(std::fs::File::open(&out_path).unwrap()).unwrap();
    let d = z.by_name("src/c.txt").unwrap().last_modified().unwrap();
    assert_eq!((d.year(), d.month(), d.day(), d.hour(), d.minute()), (2026, 6, 15, 14, 30));
    drop(z);
    assert_eq!(mtime_of(&out_path, "src/c.txt"), Some(JUNE_1430_CEST * 1_000_000_000));
}

/// Extracted files get the entry's own mtime (2026-12-03 phone check: they
/// all got "now").
#[test]
fn extracted_files_keep_the_entry_mtime() {
    std::env::set_var("TZ", "Europe/Berlin");
    let t = tempfile::tempdir().unwrap();
    let zip_path = t.path().join("dos.zip");
    {
        let mut z = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let o = zip::write::SimpleFileOptions::default()
            .last_modified_time(zip::DateTime::from_date_and_time(2026, 6, 15, 14, 30, 0).unwrap());
        z.start_file("d/a.txt", o).unwrap();
        z.write_all(b"a").unwrap();
        z.finish().unwrap();
    }
    let b = ArchiveBackend::new(Location::local(bp(&zip_path)), Arc::new(LocalBackend::new()));
    let dest = t.path().join("out");
    std::fs::create_dir_all(&dest).unwrap();
    let local = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut ask = |_: &fs_archive::ArchiveEntry| Ok(fs_archive::ExtractConflict::Skip);
    let mut ctl = || Ok(());
    let mut prog = |_: u64| {};
    let mut ectx = fs_archive::ExtractCtx { ask: &mut ask, control: &mut ctl, progress: &mut prog };
    b.extract(&local, &bp(&dest), &cx, &mut ectx).unwrap();
    let m = std::fs::metadata(dest.join("d/a.txt")).unwrap().modified().unwrap();
    assert_eq!(
        m.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64,
        JUNE_1430_CEST
    );
}
