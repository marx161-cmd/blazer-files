//! SMB proofs against this machine's Samba (\\100.108.8.60\comrade = /home/comrade).
//! Scratch: /home/comrade/tmp_blazer_nettest (removed by the caller afterwards).

use std::io::Write;
use std::sync::Arc;

use fs_backend::{Backend, CancelToken, OpCtx, RenameFlags, WriteOpts};
use fs_net::{NetConfig, Secret, SmbBackend, StaticCredentials};
use fs_types::{BPath, RootSpec};

const DISK: &str = "/home/comrade/tmp_blazer_nettest";

fn root() -> RootSpec {
    RootSpec::Smb { host: "100.108.8.60".into(), port: 445, user: String::new(), domain: None }
}

fn backend() -> SmbBackend {
    let text = std::fs::read_to_string("/home/comrade/.config/blazer-files/smb.env").unwrap();
    let get = |k: &str| {
        text.lines().find_map(|l| l.strip_prefix(k)).map(|v| v.trim().to_string()).unwrap()
    };
    let mut c = StaticCredentials::new();
    c.add(root(), fs_net::Credentials { username: get("SMB_USER="), secret: Secret::Password(get("SMB_PASSWORD=")) });
    assert!(fs_net::probe_root(&root(), NetConfig::default().probe_timeout), "Samba must be reachable");
    SmbBackend::new(root(), Arc::new(c), NetConfig::default()).unwrap()
}

fn p(rel: &str) -> BPath {
    BPath::parse(format!("/comrade/tmp_blazer_nettest/{rel}").as_bytes()).unwrap()
}

fn put(b: &SmbBackend, rel: &str, data: &[u8]) {
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut w = b.open_write(&p(rel), WriteOpts::create_new(), &cx).unwrap();
    w.write_all(data).unwrap();
    w.finish().unwrap();
}

// N1: cancelling a listing returns through `?` without closing the directory
// handle.  The leaked handle makes a later rmdir only "delete pending": remove()
// reports Ok, the directory is still on disk, and the name cannot be reused
// until the SMB session ends.
#[test]
fn n1_cancelled_listing_leaks_a_dir_handle() {
    std::fs::create_dir_all(DISK).unwrap();
    let b = backend();
    let ok = CancelToken::new();
    let cx = OpCtx::new(&ok);
    b.mkdir(&p("leakdir"), None, &cx).unwrap();
    for i in 0..5 {
        put(&b, &format!("leakdir/f{i}"), b"x");
    }
    let token = CancelToken::new();
    let lcx = OpCtx::new(&token);
    let r = b.list(&p("leakdir"), &lcx, &mut |_e| {
        token.cancel();
        std::ops::ControlFlow::Continue(())
    });
    assert!(r.is_err(), "listing was cancelled");
    for i in 0..5 {
        b.remove(&p(&format!("leakdir/f{i}")), false, &cx).unwrap();
    }
    let rm = b.remove(&p("leakdir"), true, &cx);
    eprintln!("rmdir -> {rm:?}");
    let on_disk = std::path::Path::new(&format!("{DISK}/leakdir")).exists();
    let again = b.mkdir(&p("leakdir"), None, &cx);
    eprintln!("rmdir ok={} still on disk={on_disk} mkdir again -> {again:?}", rm.is_ok());
    assert!(rm.is_ok() && on_disk, "remove said Ok but the directory is still there");
    drop(b); // session ends, server closes the leaked handle
}

// N2: a refused no-replace rename leaks the source handle (opened with DELETE);
// a later delete of the source is then only pending: remove() says Ok, the file
// stays, and a new file with that name cannot be created.
#[test]
fn n2_failed_rename_leaks_the_source_handle() {
    std::fs::create_dir_all(DISK).unwrap();
    let b = backend();
    let ok = CancelToken::new();
    let cx = OpCtx::new(&ok);
    put(&b, "ren_a.txt", b"a");
    put(&b, "ren_b.txt", b"b");
    let r = b.rename(&p("ren_a.txt"), &p("ren_b.txt"), RenameFlags { no_replace: true }, &cx);
    assert!(r.unwrap_err().is_exists());
    let rm = b.remove(&p("ren_a.txt"), false, &cx);
    let on_disk = std::path::Path::new(&format!("{DISK}/ren_a.txt")).exists();
    let recreate = b.open_write(&p("ren_a.txt"), WriteOpts::create_new(), &cx).map(|_| ());
    eprintln!("remove -> {rm:?}, still on disk={on_disk}, recreate -> {recreate:?}");
    assert!(rm.is_ok() && on_disk);
    b.remove(&p("ren_b.txt"), false, &cx).ok();
    drop(b);
}
