//! P4 — crafted frames straight into the real daemon (`rootd`, i.e.
//! fs_root::serve), no client library in between.
use std::fs;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use fs_root::proto::*;
use review11_proofs::{fresh, sibling};

struct D {
    child: Child,
    i: ChildStdin,
    o: ChildStdout,
}

fn start() -> D {
    let mut child = Command::new(sibling("rootd"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let i = child.stdin.take().unwrap();
    let o = child.stdout.take().unwrap();
    D { child, i, o }
}

fn frame(op: u8, id: u32, body: &[u8]) -> Vec<u8> {
    let mut p = vec![op];
    p.extend_from_slice(&id.to_le_bytes());
    p.extend_from_slice(body);
    let mut f = (p.len() as u32).to_le_bytes().to_vec();
    f.extend_from_slice(&p);
    f
}

impl D {
    fn send(&mut self, bytes: &[u8]) {
        let _ = self.i.write_all(bytes);
        let _ = self.i.flush();
    }
    fn req(&mut self, op: u8, id: u32, body: &[u8]) -> Option<(u8, u32, Vec<u8>)> {
        let f = frame(op, id, body);
        self.send(&f);
        let r = read_frame(&mut self.o).ok()?;
        Some((r[0], u32::from_le_bytes([r[1], r[2], r[3], r[4]]), r[5..].to_vec()))
    }
    fn hello(&mut self) {
        let mut b = Vec::new();
        put_u16(&mut b, PROTOCOL_VERSION);
        let r = self.req(OP_HELLO, 1, &b).unwrap();
        assert_eq!(r.0, OP_HELLO | 0x80);
    }
    fn exit_status(mut self) -> String {
        drop(self.i);
        let mut rest = Vec::new();
        let _ = self.o.read_to_end(&mut rest);
        format!("{:?} (+{} stray bytes)", self.child.wait().unwrap(), rest.len())
    }
}

fn err_text(body: &[u8]) -> String {
    let mut b = Body::new(body);
    let code = b.u32().unwrap_or(0);
    let msg = b.blob().map(|s| String::from_utf8_lossy(s).into_owned()).unwrap_or_default();
    format!("code {code}: {}", msg.chars().take(80).collect::<String>())
}

fn path_blob(p: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    put_blob(&mut b, p);
    b
}

fn main() {
    let work = PathBuf::from(std::env::args().nth(1).expect("work dir"));
    let dir = fresh(&work, "p4");

    // a) length below the minimum
    let mut d = start();
    d.send(&4u32.to_le_bytes());
    d.send(&[1, 2, 3, 4]);
    println!("P4a  declared length 4            -> daemon {}", d.exit_status());

    // b) length above MAX_FRAME, nothing allocated
    let mut d = start();
    d.send(&((MAX_FRAME as u32) + 1).to_le_bytes());
    println!("P4b  declared length MAX_FRAME+1  -> daemon {}", d.exit_status());

    // c) truncated frame then EOF
    let mut d = start();
    d.send(&100u32.to_le_bytes());
    d.send(&[OP_HELLO, 1, 0, 0, 0]);
    println!("P4c  truncated frame, then EOF    -> daemon {}", d.exit_status());

    // d) ops before HELLO, unknown op, bad paths: typed errors, connection lives
    let mut d = start();
    let r = d.req(OP_STAT, 5, &path_blob(b"/")).unwrap();
    println!("P4d  STAT before HELLO            -> op {:#x} id {} {}", r.0, r.1, err_text(&r.2));
    d.hello();
    let r = d.req(0x55, 6, &[]).unwrap();
    println!("     unknown op 0x55              -> op {:#x} {}", r.0, err_text(&r.2));
    let r = d.req(OP_STAT, 7, &path_blob(b"/etc/../etc/passwd")).unwrap();
    println!("     STAT /etc/../etc/passwd      -> op {:#x} {}", r.0, err_text(&r.2));
    let r = d.req(OP_STAT, 8, &path_blob(b"etc/passwd")).unwrap();
    println!("     STAT relative path           -> op {:#x} {}", r.0, err_text(&r.2));
    let r = d.req(OP_STAT, 9, &path_blob(b"/etc\0/passwd")).unwrap();
    println!("     STAT path with NUL           -> op {:#x} {}", r.0, err_text(&r.2));
    let r = d.req(OP_READ, 10, &[]).unwrap();
    println!("     READ with an empty body      -> op {:#x} {} (fields default to 0)", r.0, err_text(&r.2));

    // e) RENAME with the trailing no_replace byte missing -> replace semantics
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    fs::write(&a, b"new").unwrap();
    fs::write(&b, b"PRECIOUS OLD CONTENT").unwrap();
    let mut body = path_blob(a.as_os_str().as_bytes());
    body.extend_from_slice(&path_blob(b.as_os_str().as_bytes()));
    let r = d.req(OP_RENAME, 11, &body).unwrap();
    println!(
        "P4e  RENAME a->b without the no_replace byte -> op {:#x}; b now = {:?}",
        r.0,
        String::from_utf8_lossy(&fs::read(&b).unwrap())
    );
    println!("     (server.rs:258 body.u8().unwrap_or(0): a truncated flag means REPLACE, not refuse)");

    // f) handle table: no limit
    let f = dir.join("f.txt");
    fs::write(&f, b"x").unwrap();
    let pid = d.child.id();
    let fds_before = fs::read_dir(format!("/proc/{pid}/fd")).map(|r| r.count()).unwrap_or(0);
    let mut ok = 0;
    let mut first_err = String::new();
    for i in 0..5000u32 {
        let r = d.req(OP_OPEN_READ, 100 + i, &path_blob(f.as_os_str().as_bytes())).unwrap();
        if r.0 == OP_OPEN_READ | 0x80 {
            ok += 1;
        } else if first_err.is_empty() {
            first_err = err_text(&r.2);
        }
    }
    let fds_after = fs::read_dir(format!("/proc/{pid}/fd")).map(|r| r.count()).unwrap_or(0);
    println!(
        "P4f  5000 OPEN_READ, no CLOSE      -> {ok} handles granted, daemon fds {fds_before} -> {fds_after}; first refusal: {:?}",
        first_err
    );
    let r = d.req(OP_STAT, 9000, &path_blob(b"/")).unwrap();
    println!("     next STAT after that         -> op {:#x} {}", r.0, if r.0 == OP_ERROR { err_text(&r.2) } else { "ok".into() });
    let r = d.req(OP_OPEN_WRITE, 9001, &{
        let mut b = path_blob(dir.join("new.txt").as_os_str().as_bytes());
        b.extend_from_slice(&[2, 1, 0, 0xff, 0xff, 0xff, 0xff]);
        b
    })
    .unwrap();
    println!("     OPEN_WRITE after that        -> op {:#x} {}", r.0, if r.0 == OP_ERROR { err_text(&r.2) } else { "ok".into() });

    // g) an error reply larger than MAX_FRAME (path echoed twice) kills the daemon silently
    let long: Vec<u8> = {
        let mut v = b"/nonexistent".to_vec();
        while v.len() < 5 * 1024 * 1024 {
            v.extend_from_slice(b"/");
            v.extend_from_slice(&[b'x'; 200]);
        }
        v
    };
    let r = d.req(OP_STAT, 9100, &path_blob(&long));
    println!(
        "P4g  STAT of a 5 MiB path         -> reply {:?}; daemon {}",
        r.map(|x| format!("op {:#x}", x.0)),
        d.exit_status()
    );
}
