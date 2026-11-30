//! Integration tests against this machine's Samba share.
//!
//! The share `comrade` is this machine's `/home/comrade`, so the scratch
//! directory is `/home/comrade/tmp_blazer_nettest/<test>-<pid>-<seq>` on both
//! sides.  Credentials are read from
//! `/home/comrade/.config/blazer-files/smb.env` and never printed.
//!
//! With `BLAZER_NET_TESTS=1` a missing Samba or smb.env fails the test;
//! otherwise the test prints `SKIPPED:` to stdout and stderr and returns.

mod support;

use std::io::Write;
use std::sync::Arc;
use std::time::Instant;

use fs_backend::{Backend, CancelToken, CopyOpts, OpCtx, RenameFlags, SetAttrs, WriteOpts};
use fs_net::{NetConfig, Secret, SmbBackend, StaticCredentials};
use fs_types::{BPath, FileKind, RootSpec, TimeSpec};

const HOST: &str = "100.108.8.60";
const SHARE: &str = "comrade";

fn env_file() -> &'static str {
    "/home/comrade/.config/blazer-files/smb.env"
}

/// Username and password from smb.env.  Never printed.
fn env_creds() -> Result<(String, String), String> {
    let text = std::fs::read_to_string(env_file())
        .map_err(|_| format!("{} is missing or unreadable", env_file()))?;
    let mut user = None;
    let mut pass = None;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("SMB_USER=") {
            user = Some(v.trim().to_string());
        }
        if let Some(v) = line.strip_prefix("SMB_PASSWORD=") {
            pass = Some(v.trim().to_string());
        }
    }
    match (user, pass) {
        (Some(u), Some(p)) => Ok((u, p)),
        _ => Err(format!("{} has no SMB_USER/SMB_PASSWORD pair", env_file())),
    }
}

fn root() -> RootSpec {
    RootSpec::Smb {
        host: HOST.into(),
        port: 445,
        user: String::new(),
        domain: None,
    }
}

fn smb_path(rel: &str) -> BPath {
    BPath::parse(format!("/{SHARE}/{rel}").as_bytes()).unwrap()
}

/// Build a backend, or print `SKIPPED:` (or fail) when Samba is missing.
fn backend() -> Option<SmbBackend> {
    let (user, pass) = match env_creds() {
        Ok(c) => c,
        Err(reason) => {
            support::skip(&reason);
            return None;
        }
    };
    if !fs_net::probe_root(&root(), NetConfig::default().probe_timeout) {
        support::skip(&format!("Samba is not reachable at {HOST}:445"));
        return None;
    }
    let mut creds = StaticCredentials::new();
    creds.add(
        root(),
        fs_net::Credentials { username: user, secret: Secret::Password(pass) },
    );
    match SmbBackend::new(root(), Arc::new(creds), NetConfig::default()) {
        Ok(b) => Some(b),
        Err(e) => {
            support::skip(&format!("cannot create the SMB backend: {:?}", e.kind));
            None
        }
    }
}

/// The share-relative path of a scratch directory (`comrade` is `/home/comrade`).
fn rel_of(scratch: &support::Scratch) -> String {
    scratch
        .path()
        .strip_prefix("/home/comrade")
        .expect("scratch is below /home/comrade")
        .to_string_lossy()
        .trim_start_matches('/')
        .to_string()
}

fn write_local(path: &std::path::Path, data: &[u8]) {
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(data).unwrap();
    f.sync_all().unwrap();
}

fn write_local_big(path: &std::path::Path, mib: u64) {
    let mut f = std::fs::File::create(path).unwrap();
    let block: Vec<u8> = (0..1024 * 1024).map(|i| (i * 31 % 251) as u8).collect();
    for _ in 0..mib {
        f.write_all(&block).unwrap();
    }
    f.sync_all().unwrap();
}

#[test]
fn smb_core_operations_roundtrip() {
    if !support::enabled("SMB") {
        return;
    }
    let Some(b) = backend() else { return };
    let scratch = support::Scratch::new("ops");
    let rel = rel_of(&scratch);
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    // The scratch directory itself is the remote directory: `comrade` is
    // /home/comrade, so `Scratch::new` created it on both sides.
    let dir = smb_path(&rel);

    let path = dir.join(b"a.bin").unwrap();
    let data = b"hello over smb";
    {
        let mut w = b.open_write(&path, WriteOpts::create_new(), &cx).unwrap();
        w.write_all(data).unwrap();
        w.finish().unwrap();
    }
    let st = b.stat(&path, true, &cx).unwrap();
    assert_eq!(st.kind, FileKind::File);
    assert_eq!(st.size, data.len() as u64);

    {
        use std::io::Read;
        let mut r = b.open_read(&path, &cx).unwrap();
        let mut got = vec![0u8; data.len()];
        r.read_exact(&mut got).unwrap();
        assert_eq!(got, data);
        // The handle must be closed before the name can be removed.
    }

    // list sees the entry with a full stat
    let mut names = Vec::new();
    b.list(&dir, &cx, &mut |e| {
        names.push((e.name.clone(), e.stat.size));
        std::ops::ControlFlow::Continue(())
    })
    .unwrap();
    assert_eq!(names, vec![(b"a.bin".to_vec(), data.len() as u64)]);

    // rename
    let renamed = dir.join(b"b.bin").unwrap();
    b.rename(&path, &renamed, RenameFlags::default(), &cx).unwrap();
    assert!(b.stat(&path, true, &cx).unwrap_err().is_not_found());
    assert_eq!(b.stat(&renamed, true, &cx).unwrap().size, data.len() as u64);

    // set mtime
    let when = TimeSpec::new(1_600_000_000, 0);
    b.set_attrs(
        &renamed,
        &SetAttrs { mtime: Some(when), ..Default::default() },
        false,
        &cx,
    )
    .unwrap();
    let st = b.stat(&renamed, true, &cx).unwrap();
    assert_eq!(st.mtime_ns.unwrap() / 1_000_000_000, 1_600_000_000);

    // statfs
    let info = b.statfs(&dir, &cx).unwrap();
    assert!(info.total_bytes > 0);

    b.remove(&renamed, false, &cx).unwrap();
    b.remove(&dir, true, &cx).unwrap();
    assert!(!scratch.path().exists(), "remove did not delete the directory");
    scratch.finish();
}

#[test]
fn smb_replace_and_cancel_through_the_backend() {
    if !support::enabled("SMB") {
        return;
    }
    let Some(b) = backend() else { return };
    let scratch = support::Scratch::new("cancel");
    let rel = rel_of(&scratch);
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let dir = smb_path(&format!("{rel}/remote"));
    b.mkdir(&dir, None, &cx).unwrap();
    let local_dir = scratch.join("local");
    std::fs::create_dir_all(&local_dir).unwrap();

    // A copy that replaces an existing target must replace its content.
    let local_src = local_dir.join("x.txt");
    write_local(&local_src, b"new");
    let remote = dir.join(b"x.txt").unwrap();
    {
        let mut w = b.open_write(&remote, WriteOpts::create_new(), &cx).unwrap();
        w.write_all(b"old").unwrap();
        w.finish().unwrap();
    }
    let local = fs_local::LocalBackend::new();
    let src = BPath::parse(local_src.to_string_lossy().as_bytes()).unwrap();
    fs_backend::transfer::copy_node(
        &local,
        &src,
        &b,
        &remote,
        &CopyOpts { replace: true, ..Default::default() },
        &cx,
        &mut |_| {},
    )
    .expect("replace copy");
    let mut got = Vec::new();
    {
        use std::io::Read;
        let mut r = b.open_read(&remote, &cx).unwrap();
        r.read_to_end(&mut got).unwrap();
    }
    assert_eq!(got, b"new");

    // A cancelled copy must stop early and leave no partial target.
    let big = local_dir.join("big.bin");
    write_local_big(&big, 256);
    let cancel = CancelToken::new();
    let cancel_cx = OpCtx::new(&cancel);
    let big_src = BPath::parse(big.to_string_lossy().as_bytes()).unwrap();
    let big_dst = dir.join(b"big.bin").unwrap();
    let mut sent = 0u64;
    let res = fs_backend::transfer::copy_node(
        &local,
        &big_src,
        &b,
        &big_dst,
        &CopyOpts { replace: true, ..Default::default() },
        &cancel_cx,
        &mut |n| {
            sent += n;
            if sent >= 8 * 1024 * 1024 {
                cancel.cancel();
            }
        },
    );
    let err = res.expect_err("a cancelled SMB copy must fail");
    assert!(err.is_interrupted(), "expected Interrupted, got {:?}", err.kind);

    let mut left = Vec::new();
    b.list(&dir, &cx, &mut |e| {
        left.push(String::from_utf8_lossy(&e.name).into_owned());
        std::ops::ControlFlow::Continue(())
    })
    .unwrap();
    assert_eq!(left, vec!["x.txt".to_string()], "partial target left on SMB");

    b.remove(&remote, false, &cx).expect("remove remote file");
    b.remove(&dir, true, &cx).expect("remove remote dir");
    assert!(!scratch.join("remote").exists(), "remote remove did not delete the dir");
    scratch.finish();
}

#[test]
fn smb_large_copy_throughput() {
    if !support::enabled("SMB") {
        return;
    }
    let Some(b) = backend() else { return };
    let scratch = support::Scratch::new("throughput");
    let rel = rel_of(&scratch);
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let smb_dir = smb_path(&format!("{rel}/remote"));
    b.mkdir(&smb_dir, None, &cx).unwrap();
    let local_dir = scratch.join("local");
    std::fs::create_dir_all(&local_dir).unwrap();

    let mib: u64 = 256;
    let local_src = local_dir.join("big.bin");
    write_local_big(&local_src, mib);
    let local = fs_local::LocalBackend::new();
    let src = BPath::parse(local_src.to_string_lossy().as_bytes()).unwrap();
    let remote = smb_dir.join(b"big.bin").unwrap();

    let t = Instant::now();
    fs_backend::transfer::copy_node(
        &local,
        &src,
        &b,
        &remote,
        &CopyOpts { replace: true, ..Default::default() },
        &cx,
        &mut |_| {},
    )
    .expect("upload");
    let up = mib as f64 / t.elapsed().as_secs_f64();
    assert_eq!(b.stat(&remote, true, &cx).unwrap().size, mib * 1024 * 1024);

    let back_dir = scratch.join("back");
    std::fs::create_dir_all(&back_dir).unwrap();
    let dst = BPath::parse(back_dir.join("big.bin").to_string_lossy().as_bytes()).unwrap();
    let t = Instant::now();
    fs_backend::transfer::copy_node(
        &b,
        &remote,
        &local,
        &dst,
        &CopyOpts { replace: true, ..Default::default() },
        &cx,
        &mut |_| {},
    )
    .expect("download");
    let down = mib as f64 / t.elapsed().as_secs_f64();
    let want_size = mib * 1024 * 1024;
    let got = std::fs::metadata(back_dir.join("big.bin")).unwrap().len();
    assert_eq!(got, want_size);
    println!("SMB copy {mib} MiB: up {up:.1} MiB/s, down {down:.1} MiB/s");

    b.remove(&remote, false, &cx).expect("remove remote file");
    b.remove(&smb_dir, true, &cx).expect("remove remote dir");
    assert!(!scratch.join("remote").exists(), "remote remove did not delete the dir");
    scratch.finish();
}
