//! Upload N MiB to an SFTP server through SftpBackend (reproduces the 1 GiB
//! key-renewal stall against the real path, 2026-12-25).  Accepts the host key
//! it is offered on first contact (test tool only; the app never does that).
//! usage: sftp_big HOST USER REMOTE_PATH MIB KNOWN_HOSTS
use std::io::Write;
use std::sync::Arc;
use std::time::Instant;
use fs_backend::{Backend, CancelToken, Create, OpCtx, WriteOpts};
use fs_net::{Credentials, NetConfig, Secret, SftpBackend, StaticCredentials};
use fs_types::{BPath, FsErrorKind, RootSpec};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let (host, user, path, mib, kh) = (&a[0], &a[1], &a[2], a[3].parse::<u64>().unwrap(), &a[4]);
    let root = RootSpec::Sftp { host: host.clone(), port: 22, user: user.clone() };
    let mut creds = StaticCredentials::new();
    creds.add(root.clone(), Credentials { username: user.clone(), secret: Secret::Password("none-first".into()) });
    creds.set_known_hosts(kh.into());
    let b = SftpBackend::new(root, Arc::new(creds), NetConfig { fast_port: None, ..NetConfig::default() }).unwrap();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let dir = BPath::parse(b"/").unwrap();
    if let Err(e) = b.stat(&dir, true, &cx) {
        if let FsErrorKind::HostKeyUnknown { .. } = e.kind {
            let fp = b.pending_host_offer().unwrap().fingerprint;
            b.accept_host_key(&fp).unwrap();
            b.stat(&dir, true, &cx).unwrap();
        } else {
            panic!("connect: {e}");
        }
    }
    let p = BPath::parse(path.as_bytes()).unwrap();
    let opts = WriteOpts { create: Create::Exclusive, truncate: true, append: false, mode: None, in_place: false };
    let mut w = b.open_write(&p, opts, &cx).unwrap();
    let mut chunk = vec![0u8; 1 << 20];
    let start = Instant::now();
    for i in 0..mib {
        for (j, c) in chunk.iter_mut().enumerate() { *c = (i as u8).wrapping_mul(31).wrapping_add(j as u8); }
        if let Err(e) = w.write_all(&chunk) {
            println!("FAILED at {i} MiB after {:.1} s: {e}", start.elapsed().as_secs_f64());
            std::process::exit(1);
        }
        if i % 128 == 0 { eprintln!("{i} MiB {:.1} s", start.elapsed().as_secs_f64()); }
    }
    match w.finish() {
        Ok(()) => println!("OK {mib} MiB in {:.1} s ({:.1} MB/s)", start.elapsed().as_secs_f64(), (mib << 20) as f64 / start.elapsed().as_secs_f64() / 1e6),
        Err(e) => { println!("FAILED at finish after {:.1} s: {e}", start.elapsed().as_secs_f64()); std::process::exit(1); }
    }
}
