//! Peak-RSS measurement for the step-2 streaming rewrite.
//! `mem gen <kind> <dir> <MiB>` then `mem run <kind> <dir>` in a fresh
//! process so the peak belongs to the operation only.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fs_archive::{ArchiveBackend, ArchiveFormat, PackCtx};
use fs_backend::{Backend, CancelToken, Create, OpCtx, WriteOpts};
use fs_local::LocalBackend;
use fs_types::{BPath, Location};

fn maxrss_mib() -> f64 {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    ru.ru_maxrss as f64 / 1024.0
}

fn loc(p: &Path) -> Location {
    Location::local_bytes(p.to_string_lossy().as_bytes()).unwrap()
}

fn gen(kind: &str, dir: &Path, mib: usize) {
    std::fs::create_dir_all(dir).unwrap();
    let zeros = vec![0u8; 1 << 20];
    match kind {
        "zip" => {
            let mut w = zip::ZipWriter::new(std::fs::File::create(dir.join("big.zip")).unwrap());
            let o = zip::write::SimpleFileOptions::default().large_file(true);
            w.start_file("video.mp4", o).unwrap();
            for _ in 0..mib {
                w.write_all(&zeros).unwrap();
            }
            w.start_file("tiny.txt", o).unwrap();
            w.write_all(b"hi").unwrap();
            w.finish().unwrap();
        }
        "tar" | "txz" => {
            let mut b = tar::Builder::new(Vec::new());
            let mut h = tar::Header::new_gnu();
            h.set_mode(0o644);
            h.set_size((mib as u64) << 20);
            let big: Vec<u8> = vec![0u8; mib << 20];
            b.append_data(&mut h, "video.mp4", &big[..]).unwrap();
            let mut h = tar::Header::new_gnu();
            h.set_mode(0o644);
            h.set_size(2);
            b.append_data(&mut h, "tiny.txt", &b"hi"[..]).unwrap();
            let bytes = b.into_inner().unwrap();
            if kind == "tar" {
                std::fs::write(dir.join("big.tar"), bytes).unwrap();
            } else {
                let mut out = Vec::new();
                lzma_rs::xz_compress(&mut std::io::Cursor::new(bytes), &mut out).unwrap();
                std::fs::write(dir.join("big.tar.xz"), out).unwrap();
            }
        }
        "symbomb" => {
            let mut w = zip::ZipWriter::new(std::fs::File::create(dir.join("bomb.zip")).unwrap());
            let o = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .unix_permissions(0o120777)
                .large_file(true);
            w.start_file("innocent_link", o).unwrap();
            for _ in 0..mib {
                w.write_all(&zeros).unwrap();
            }
            w.finish().unwrap();
            let p = dir.join("bomb.zip");
            let mut d = std::fs::read(&p).unwrap();
            let cd = d.windows(4).rposition(|w| w == b"PK\x01\x02").unwrap();
            d[cd + 5] = 3;
            d[cd + 38..cd + 42].copy_from_slice(&(0o120777u32 << 16).to_le_bytes());
            std::fs::write(&p, d).unwrap();
        }
        "declared" => {
            let p = dir.join("declared.zip");
            let mut w = zip::ZipWriter::new(std::fs::File::create(&p).unwrap());
            let o = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored)
                .large_file(true);
            w.start_file("x.bin", o).unwrap();
            w.write_all(b"tiny").unwrap();
            w.finish().unwrap();
            let mut d = std::fs::read(&p).unwrap();
            let cd = d.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
            let name_len = u16::from_le_bytes([d[cd + 28], d[cd + 29]]) as usize;
            let extra_len = u16::from_le_bytes([d[cd + 30], d[cd + 31]]) as usize;
            let mut e = cd + 46 + name_len;
            let end = e + extra_len;
            let mut patched = false;
            while e + 4 <= end {
                let tag = u16::from_le_bytes([d[e], d[e + 1]]);
                let len = u16::from_le_bytes([d[e + 2], d[e + 3]]) as usize;
                if tag == 1 {
                    d[e + 4..e + 12].copy_from_slice(&(1u64 << 40).to_le_bytes());
                    patched = true;
                }
                e += 4 + len;
            }
            assert!(patched, "zip64 extra not found");
            std::fs::write(&p, d).unwrap();
        }
        "packsrc" => {
            let mut f = std::fs::File::create(dir.join("video.mp4")).unwrap();
            for i in 0..mib {
                let block: Vec<u8> =
                    (0..(1 << 20)).map(|j: usize| ((i * 31 + j * 7) % 251) as u8).collect();
                f.write_all(&block).unwrap();
            }
        }
        _ => panic!("unknown kind"),
    }
}

fn run(kind: &str, dir: &Path) {
    let local = Arc::new(LocalBackend::new());
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    if kind == "packsrc" {
        let src = BPath::parse(dir.join("video.mp4").to_string_lossy().as_bytes()).unwrap();
        let out_path = dir.join("out.tar.zst");
        let before = maxrss_mib();
        let out = local
            .open_write(
                &BPath::parse(out_path.to_string_lossy().as_bytes()).unwrap(),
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
        let mut out = out;
        fs_archive::pack_to(
            &[(Arc::clone(&local) as Arc<dyn Backend>, src)],
            out.as_mut(),
            ArchiveFormat::TarZst,
            None,
            &cx,
            &mut pctx,
        )
        .unwrap();
        out.finish().unwrap();
        let size = std::fs::metadata(&out_path).unwrap().len();
        println!(
            "packsrc: tar.zst {} MiB on disk, peak RSS {:.0} MiB (before {:.0})",
            size >> 20,
            maxrss_mib(),
            before
        );
        return;
    }
    let file = match kind {
        "zip" => dir.join("big.zip"),
        "tar" => dir.join("big.tar"),
        "txz" => dir.join("big.tar.xz"),
        "symbomb" => dir.join("bomb.zip"),
        "declared" => dir.join("declared.zip"),
        _ => panic!(),
    };
    let entry: &[u8] = match kind {
        "zip" | "tar" => b"/video.mp4",
        "txz" => b"/tiny.txt",
        "declared" => b"/x.bin",
        "symbomb" => b"",
        _ => panic!(),
    };
    let ab = ArchiveBackend::new(loc(&file), Arc::clone(&local) as Arc<dyn Backend>);
    let before = maxrss_mib();
    let entries = ab.entries(&cx);
    println!(
        "{kind}: entries() -> {:?} items, peak RSS {:.0} MiB (before {:.0})",
        entries.as_ref().map(|e| e.len()),
        maxrss_mib(),
        before
    );
    if entry.is_empty() {
        return;
    }
    let p = BPath::parse(entry).unwrap();
    let st = ab.stat(&p, false, &cx).unwrap();
    println!(
        "{kind}: declared size of {} = {}",
        String::from_utf8_lossy(entry),
        st.size
    );
    let mut h = ab.open_read(&p, &cx).unwrap();
    let mut buf = [0u8; 4];
    let n = h.read_at(0, &mut buf).unwrap();
    println!(
        "{kind}: open_read + read {n} bytes: peak RSS {:.0} MiB",
        maxrss_mib()
    );
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let dir = PathBuf::from(&a[3]);
    match a[1].as_str() {
        "gen" => gen(&a[2], &dir, a.get(4).map(|s| s.parse().unwrap()).unwrap_or(1)),
        "run" => run(&a[2], &dir),
        _ => panic!(),
    }
}
