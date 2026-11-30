//! Focused checks of the client's override of the recursive operations.

use std::fs;
use std::path::PathBuf;

use fs_backend::{Backend, CancelToken, OpCtx};
use fs_root::RootBackend;
use fs_types::BPath;

fn daemon() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_blazer-rootd"))
}

fn bp(p: &std::path::Path) -> BPath {
    use std::os::unix::ffi::OsStrExt;
    BPath::parse(p.as_os_str().as_bytes()).unwrap()
}

#[test]
fn remove_tree_of_a_single_file_returns() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/testdata/rmtree_one");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let f = root.join("up.txt");
    fs::write(&f, b"x").unwrap();
    let be = RootBackend::direct(daemon());
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    let mut removed = Vec::new();
    let r = be.remove_tree(&bp(&f), &cx, &mut |_, _| fs_backend::TreeErrorAction::Skip, &mut |p| {
        removed.push(p.display_lossy())
    });
    assert!(r.is_ok(), "remove_tree: {r:?}");
    assert!(!f.exists());
    println!("removed: {removed:?}");
}

#[test]
fn remove_tree_of_a_directory_returns() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/testdata/rmtree_dir");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("a/b")).unwrap();
    fs::write(root.join("a/one.txt"), b"1").unwrap();
    fs::write(root.join("a/b/two.txt"), b"2").unwrap();
    let be = RootBackend::direct(daemon());
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    let mut removed = Vec::new();
    let r = be.remove_tree(&bp(&root), &cx, &mut |_, _| fs_backend::TreeErrorAction::Skip, &mut |p| {
        removed.push(p.display_lossy())
    });
    assert!(r.is_ok(), "remove_tree: {r:?}");
    assert!(!root.exists(), "the tree is gone");
    assert!(removed.len() >= 4);
}

#[test]
fn raw_remove_tree_frames() {
    use std::io::BufReader;
    use std::process::{Command, Stdio};
    use fs_root::proto::*;
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/testdata/rmtree_raw");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("a/b")).unwrap();
    fs::write(root.join("a/one.txt"), b"1").unwrap();
    let mut child = Command::new(daemon()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut hello = Vec::new();
    put_u8(&mut hello, OP_HELLO); put_u32(&mut hello, 1); put_u16(&mut hello, PROTOCOL_VERSION);
    write_frame(&mut stdin, &hello).unwrap();
    let _ = read_frame(&mut stdout).unwrap();
    let mut body = Vec::new();
    put_blob(&mut body, root.as_os_str().as_encoded_bytes());
    let mut payload = Vec::new();
    put_u8(&mut payload, OP_REMOVE_TREE); put_u32(&mut payload, 2);
    payload.extend_from_slice(&body);
    write_frame(&mut stdin, &payload).unwrap();
    loop {
        let f = read_frame(&mut stdout).unwrap();
        let mut b = Body::new(&f[5..]);
        let more = b.u8().unwrap_or(9);
        let kind = b.u8().unwrap_or(9);
        let path = b.blob().map(|x| String::from_utf8_lossy(x).into_owned()).unwrap_or_default();
        let msg = b.blob().map(|x| String::from_utf8_lossy(x).into_owned()).unwrap_or_default();
        println!("frame op={:#x} more={more} kind={kind} path={path:?} msg={msg:?}", f[0]);
        if more == 0 { break; }
    }
    drop(stdin);
    let _ = child.wait();
    println!("exists after: {}", root.exists());
}
