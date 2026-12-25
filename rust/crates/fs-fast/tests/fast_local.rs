//! Both ends on one machine: the listener runs in a thread of the test
//! (`require_tailscale` off, since everything is 127.0.0.1 here).

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fs_backend::CancelToken;
use fs_fast::client::{Client, KnockError};
use fs_fast::net::Door;
use fs_fast::server::{serve, ServeOpts};
use fs_fast::tls::{self, Ctl, Identity, Tls};

fn listener() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let opts = ServeOpts { require_tailscale: false, user: "tester".into() };
        for s in l.incoming() {
            let s = s.unwrap();
            let o = opts.clone();
            std::thread::spawn(move || serve(s, &o));
        }
    });
    port
}

fn ctl(c: &CancelToken) -> Ctl {
    Ctl { cancel: Some(c.clone()), deadline: None, stall: Duration::from_secs(10) }
}

fn data(n: usize, seed: u8) -> Vec<u8> {
    (0..n).map(|i| (i as u32).wrapping_mul(2654435761).wrapping_shr(13) as u8 ^ seed).collect()
}

fn leftovers(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with(".blazer-tmp"))
        .collect()
}

fn wait_until(what: &str, f: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < until, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn send_and_fetch_round_trip_byte_identical() {
    let port = listener();
    let dir = tempfile::tempdir().unwrap();
    let c = Client::new("127.0.0.1", port, Some("tester"));
    let cancel = CancelToken::new();
    let body = data(9 << 20 | 12345, 7);

    let target = dir.path().join("sent.bin");
    let out = c.store(target.to_str().unwrap(), body.len() as u64, &cancel, None).unwrap();
    let mut seen = 0u64;
    let n = out.send_from(&mut &body[..], &ctl(&cancel), &mut |d| seen += d).unwrap();
    assert_eq!(n, body.len() as u64);
    assert_eq!(seen, n);
    assert_eq!(std::fs::read(&target).unwrap(), body);
    assert!(leftovers(dir.path()).is_empty());

    let inc = c.fetch(target.to_str().unwrap(), 0, &cancel, None).unwrap();
    assert_eq!(inc.size(), body.len() as u64);
    let mut got = Vec::new();
    inc.receive_into(&mut got, &ctl(&cancel), &mut |_| {}).unwrap();
    assert_eq!(got, body);

    // The forced-Tailscale route is the same code over the knock's address.
    let mut c2 = c.clone();
    c2.force_tailscale = true;
    let inc = c2.fetch(target.to_str().unwrap(), 0, &cancel, None).unwrap();
    assert_eq!(inc.route, "direct", "127.0.0.1 is not a Tailscale address, but it is the knock's");
    let mut got = Vec::new();
    inc.receive_into(&mut got, &ctl(&cancel), &mut |_| {}).unwrap();
    assert_eq!(got, body);

    // An empty file.
    let empty = dir.path().join("empty");
    c.store(empty.to_str().unwrap(), 0, &cancel, None).unwrap().send_from(&mut &b""[..], &ctl(&cancel), &mut |_| {}).unwrap();
    assert_eq!(std::fs::read(&empty).unwrap(), b"");
}

#[test]
fn an_existing_target_or_a_missing_file_is_declined() {
    let port = listener();
    let dir = tempfile::tempdir().unwrap();
    let c = Client::new("127.0.0.1", port, None);
    let cancel = CancelToken::new();
    std::fs::write(dir.path().join("there"), b"x").unwrap();
    let r = c.store(dir.path().join("there").to_str().unwrap(), 1, &cancel, None);
    assert!(matches!(r, Err(KnockError::Declined(_))), "{:?}", r.err());
    let r = c.fetch(dir.path().join("missing").to_str().unwrap(), 0, &cancel, None);
    assert!(matches!(r, Err(KnockError::Declined(_))), "{:?}", r.err());
    assert_eq!(std::fs::read(dir.path().join("there")).unwrap(), b"x");
}

#[test]
fn no_listener_is_unavailable_and_fast() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    drop(l);
    let c = Client::new("127.0.0.1", port, None);
    let t = Instant::now();
    let r = c.fetch("/etc/hostname", 0, &CancelToken::new(), None);
    assert!(matches!(r, Err(KnockError::Unavailable(_))));
    assert!(t.elapsed() < Duration::from_secs(2));
}

#[test]
fn a_wrong_user_is_unavailable() {
    let port = listener();
    let c = Client::new("127.0.0.1", port, Some("somebody-else"));
    let r = c.fetch("/etc/hostname", 0, &CancelToken::new(), None);
    assert!(matches!(r, Err(KnockError::Unavailable(_))), "{:?}", r.err());
}

#[test]
fn a_knock_from_outside_tailscale_gets_no_answer() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let opts = ServeOpts { require_tailscale: true, user: "tester".into() };
        let (s, _) = l.accept().unwrap();
        serve(s, &opts);
    });
    let c = Client::new("127.0.0.1", port, None);
    let r = c.fetch("/etc/hostname", 0, &CancelToken::new(), None);
    assert!(matches!(r, Err(KnockError::Unavailable(_))), "{:?}", r.err());
}

/// Connect to a door with the right certificate pin and the given secret.
fn knock_at_door(port: u16, me: &Identity, door_fp: &str, token: &[u8; 32]) -> std::io::Result<Tls> {
    let s = TcpStream::connect(("127.0.0.1", port))?;
    let mut t = Tls::client(s, tls::client_config(me, door_fp)?)?;
    let c = Ctl::new(Duration::from_secs(5));
    t.handshake(&c)?;
    t.write_all(token, &c)?;
    let mut ok = [0u8; 1];
    t.read_exact(&mut ok, &c)?;
    Ok(t)
}

#[test]
fn a_door_refuses_a_wrong_secret_lets_the_right_one_in_then_is_closed() {
    let door_id = Identity::fresh().unwrap();
    let peer_id = Identity::fresh().unwrap();
    let token = fs_fast::random_bytes::<32>();
    let door = Door::open().unwrap();
    let port = door.port;
    let peer_fp = peer_id.fp.clone();
    let door_fp = door_id.fp.clone();
    let t = std::thread::spawn(move || door.wait(&door_id, &peer_fp, &token, Duration::from_secs(5), &Ctl::new(Duration::from_secs(5))));
    // Wrong secret, right certificate: refused (the door stays open).
    let mut wrong = token;
    wrong[0] ^= 0xff;
    assert!(knock_at_door(port, &peer_id, &door_fp, &wrong).is_err(), "a wrong secret got in");
    // No secret at all: refused.
    {
        let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut t = Tls::client(s, tls::client_config(&peer_id, &door_fp).unwrap()).unwrap();
        let c = Ctl::new(Duration::from_secs(5));
        t.handshake(&c).unwrap();
        drop(t);
    }
    // A stranger's certificate with the right secret: refused.
    let stranger = Identity::fresh().unwrap();
    assert!(knock_at_door(port, &stranger, &door_fp, &token).is_err(), "a wrong certificate got in");
    // The right one.
    let _good = knock_at_door(port, &peer_id, &door_fp, &token).expect("the right peer");
    let (tls, _) = t.join().unwrap().expect("door let the right peer in");
    drop(tls);
    // One connection only: the door is gone.
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err(), "the door is still open");
}

#[test]
fn a_door_closes_after_its_time() {
    let door_id = Identity::fresh().unwrap();
    let door = Door::open().unwrap();
    let port = door.port;
    let t = Instant::now();
    let r = door.wait(&door_id, "00", &[0u8; 32], Duration::from_millis(400), &Ctl::new(Duration::from_secs(5)));
    assert!(matches!(r, Err(fs_fast::net::DoorError::TimedOut { refused: 0 })));
    assert!(t.elapsed() < Duration::from_secs(2));
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err(), "the door is still open");
}

/// A reader that cancels the transfer after `after` bytes.
struct CancelAfter<'a> {
    inner: &'a [u8],
    left: usize,
    cancel: CancelToken,
}

impl Read for CancelAfter<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.left == 0 {
            self.cancel.cancel();
        }
        let n = buf.len().min(self.inner.len()).min(self.left.max(1 << 16));
        buf[..n].copy_from_slice(&self.inner[..n]);
        self.inner = &self.inner[n..];
        self.left = self.left.saturating_sub(n);
        Ok(n)
    }
}

#[test]
fn a_cancelled_send_leaves_no_temp_file_and_no_target() {
    let port = listener();
    let dir = tempfile::tempdir().unwrap();
    let c = Client::new("127.0.0.1", port, None);
    let cancel = CancelToken::new();
    let body = data(64 << 20, 3);
    let target = dir.path().join("big.bin");
    let out = c.store(target.to_str().unwrap(), body.len() as u64, &cancel, None).unwrap();
    let mut rd = CancelAfter { inner: &body, left: 8 << 20, cancel: cancel.clone() };
    let e = out.send_from(&mut rd, &ctl(&cancel), &mut |_| {}).unwrap_err();
    assert!(tls::is_cancelled(&e), "{e}");
    wait_until("the listener removed its temp file", || leftovers(dir.path()).is_empty());
    assert!(!target.exists());
}

#[test]
fn a_cancelled_fetch_stops_at_once() {
    let port = listener();
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src.bin");
    std::fs::write(&src, data(64 << 20, 9)).unwrap();
    let c = Client::new("127.0.0.1", port, None);
    let cancel = CancelToken::new();
    let inc = c.fetch(src.to_str().unwrap(), 0, &cancel, None).unwrap();
    struct Sink(u64, CancelToken);
    impl Write for Sink {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0 += b.len() as u64;
            if self.0 > (4 << 20) {
                self.1.cancel();
            }
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut sink = Sink(0, cancel.clone());
    let e = inc.receive_into(&mut sink, &ctl(&cancel), &mut |_| {}).unwrap_err();
    assert!(tls::is_cancelled(&e), "{e}");
    assert!(sink.0 < (16 << 20));
}

#[test]
fn a_short_source_is_an_error_and_publishes_nothing() {
    let port = listener();
    let dir = tempfile::tempdir().unwrap();
    let c = Client::new("127.0.0.1", port, None);
    let cancel = CancelToken::new();
    let target: PathBuf = dir.path().join("short.bin");
    let out = c.store(target.to_str().unwrap(), 1000, &cancel, None).unwrap();
    assert!(out.send_from(&mut &[1u8; 10][..], &ctl(&cancel), &mut |_| {}).is_err());
    wait_until("the listener removed its temp file", || leftovers(dir.path()).is_empty());
    assert!(!target.exists());
}
