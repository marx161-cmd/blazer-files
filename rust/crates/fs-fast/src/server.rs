//! The listening side (`blazer-fastd` on the desktop): one knock = one file.
//!
//! A knock is answered only when it arrived on a Tailscale address from a
//! Tailscale address (the unit also binds the socket to the Tailscale
//! interface).  It may read or write any file the listener's account can,
//! like Tailscale SSH for the same peers.

use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::net::{self, Door, DoorError};
use crate::proto::{self, Body, Packet, TransferInfo};
use crate::tls::{Ctl, Identity};

/// Files this process received + sent successfully (tests read it).
pub static SERVED_OK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The listener's stall limit (a bit longer than the phone's, so the phone
/// reports a stall first).
pub const SERVER_STALL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub struct ServeOpts {
    /// Refuse knocks that are not Tailscale -> Tailscale (always on in the
    /// unit; off only for the tests on one machine).
    pub require_tailscale: bool,
    /// The account name reported to the knocker.
    pub user: String,
}

impl ServeOpts {
    pub fn from_env() -> ServeOpts {
        ServeOpts { require_tailscale: true, user: own_user() }
    }
}

/// The account this process runs as.
pub fn own_user() -> String {
    // SAFETY: getpwuid returns a pointer into static storage or null; it is
    // read at once on this thread.
    unsafe {
        let pw = libc::getpwuid(libc::geteuid());
        if !pw.is_null() && !(*pw).pw_name.is_null() {
            return std::ffi::CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned();
        }
    }
    std::env::var("USER").unwrap_or_default()
}

fn code_of(e: &io::Error) -> &'static str {
    match e.raw_os_error() {
        Some(libc::ENOTDIR) => return "not_dir",
        Some(libc::EISDIR) => return "is_dir",
        Some(libc::ENOSPC) => return "no_space",
        _ => {}
    }
    match e.kind() {
        io::ErrorKind::NotFound => "not_found",
        io::ErrorKind::PermissionDenied => "access_denied",
        io::ErrorKind::AlreadyExists => "exists",
        _ => "io",
    }
}

fn refuse(s: &mut TcpStream, error: &str, message: &str) {
    let _ = Packet::refuse(error, message).write_to(s);
}

/// Serve one knock connection to its end.  Every outcome is logged.
pub fn serve(mut s: TcpStream, opts: &ServeOpts) {
    let peer = match s.peer_addr() {
        Ok(p) => p,
        Err(_) => return,
    };
    let local = s.local_addr().ok();
    if opts.require_tailscale {
        let ok = crate::is_tailscale(&peer.ip()) && local.is_some_and(|l| crate::is_tailscale(&l.ip()));
        if !ok {
            crate::log::line(&format!("knock refused from {peer} on {local:?}: not a Tailscale address"));
            return;
        }
    }
    let _ = s.set_read_timeout(Some(crate::KNOCK_REPLY_TIMEOUT));
    let _ = s.set_write_timeout(Some(crate::KNOCK_REPLY_TIMEOUT));
    let pkt = match Packet::read_from(&mut s) {
        Ok(p) => p,
        Err(e) => {
            crate::log::line(&format!("knock from {peer}: unreadable: {e}"));
            return;
        }
    };
    if pkt.body.protocol_version != crate::PROTOCOL_VERSION {
        refuse(&mut s, "bad_request", "protocol version");
        crate::log::line(&format!("knock from {peer}: protocol version {}", pkt.body.protocol_version));
        return;
    }
    let (Some(path), Some(fp), Some(token)) = (pkt.body.path.clone(), pkt.body.fp.clone(), pkt.body.token.as_deref().and_then(crate::unhex)) else {
        refuse(&mut s, "bad_request", "path, fp and token are required");
        crate::log::line(&format!("knock from {peer}: incomplete"));
        return;
    };
    let Ok(token) = <[u8; 32]>::try_from(token.as_slice()) else {
        refuse(&mut s, "bad_request", "token must be 32 bytes");
        return;
    };
    if !path.starts_with('/') || path.contains('\0') {
        refuse(&mut s, "bad_request", "path must be absolute");
        crate::log::line(&format!("knock from {peer}: bad path"));
        return;
    }
    let tailscale_only = pkt.body.route.as_deref() == Some("tailscale");
    match pkt.kind.as_str() {
        proto::SEND => receive_file(s, peer, &pkt, &path, &fp, &token, tailscale_only, opts),
        proto::FETCH => send_file(s, peer, &pkt, &path, &fp, &token, tailscale_only, opts),
        other => {
            refuse(&mut s, "bad_request", "unknown type");
            crate::log::line(&format!("knock from {peer}: unknown type {other:?}"));
        }
    }
}

/// `.blazer-tmp-fast-<pid>-<nanos>-<rand>` next to `target`.
fn temp_next_to(target: &Path) -> Option<PathBuf> {
    let parent = target.parent()?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let r = crate::hex(&crate::random_bytes::<4>());
    Some(parent.join(format!(".blazer-tmp-fast-{}-{nanos}-{r}", std::process::id())))
}

/// rename(2) that never replaces (renameat2 RENAME_NOREPLACE; link + unlink
/// where the file system does not offer it).
fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    let a = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let b = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: two valid C strings; plain syscall.
    let r = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if r == 0 {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    match e.raw_os_error() {
        Some(libc::EINVAL) | Some(libc::ENOSYS) => {
            std::fs::hard_link(from, to)?;
            std::fs::remove_file(from)
        }
        _ => Err(e),
    }
}

/// Removes the temp file unless it was published.
struct TempGuard(Option<PathBuf>);

impl Drop for TempGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(&p);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn receive_file(
    mut s: TcpStream,
    peer: SocketAddr,
    pkt: &Packet,
    path: &str,
    fp: &str,
    token: &[u8; 32],
    tailscale_only: bool,
    opts: &ServeOpts,
) {
    let size = pkt.body.size.or(pkt.payload_size);
    let (Some(size), Some(info)) = (size, pkt.transfer.clone()) else {
        refuse(&mut s, "bad_request", "size and door required");
        return;
    };
    if pkt.body.offset.unwrap_or(0) != 0 {
        refuse(&mut s, "bad_request", "a send starts at offset 0");
        return;
    }
    let target = PathBuf::from(path);
    if let Ok(m) = std::fs::symlink_metadata(&target) {
        let _ = m;
        refuse(&mut s, "exists", "the target exists");
        crate::log::line(&format!("receive {path} from {peer}: refused: exists"));
        return;
    }
    let Some(tmp) = temp_next_to(&target) else {
        refuse(&mut s, "bad_request", "no parent folder");
        return;
    };
    let file = match File::options().write(true).create_new(true).open(&tmp) {
        Ok(f) => f,
        Err(e) => {
            refuse(&mut s, code_of(&e), &e.to_string());
            crate::log::line(&format!("receive {path} from {peer}: refused: {e}"));
            return;
        }
    };
    let mut guard = TempGuard(Some(tmp.clone()));
    let me = match Identity::fresh() {
        Ok(m) => m,
        Err(e) => {
            refuse(&mut s, "io", &e.to_string());
            return;
        }
    };
    let mut reply = Packet::new(proto::ACCEPT, Body { fp: Some(me.fp.clone()), user: Some(opts.user.clone()), ..Body::default() });
    reply.payload_size = Some(size);
    if reply.write_to(&mut s).is_err() {
        return;
    }
    drop(s);
    let ctl = Ctl::new(SERVER_STALL);
    let started = Instant::now();
    let direct = if tailscale_only { Vec::new() } else { net::parse_addrs(&info.addrs, info.port) };
    let ts = SocketAddr::new(peer.ip(), info.port);
    let (mut tls, at) = match net::connect_door(&direct, Some(ts), &me, fp, token, &ctl) {
        Ok(v) => v,
        Err(e) => {
            crate::log::line(&crate::transfer_line("receive", path, "none", 0, started.elapsed().as_secs_f64(), &format!("error: cannot reach the door: {e}")));
            return;
        }
    };
    let route = crate::route_of(&at.ip());
    let mut out = io::BufWriter::with_capacity(crate::CHUNK, file);
    let r = crate::data::receive_content(&mut tls, &mut out, size, &ctl, &mut |_| {})
        .and_then(|n| {
            let f = out.into_inner().map_err(|e| e.into_error())?;
            f.sync_all()?;
            drop(f);
            rename_noreplace(&tmp, &target)?;
            guard.0 = None;
            if let Some(dir) = target.parent() {
                if let Ok(d) = File::open(dir) {
                    let _ = d.sync_all();
                }
            }
            Ok(n)
        });
    let secs = started.elapsed().as_secs_f64();
    match r {
        Ok(n) => {
            crate::data::answer(tls, Ok(()), &ctl);
            SERVED_OK.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            crate::log::line(&crate::transfer_line("receive", path, route, n, secs, "ok"));
        }
        Err(e) => {
            drop(guard);
            crate::data::answer(tls, Err(e.to_string()), &ctl);
            crate::log::line(&crate::transfer_line("receive", path, route, 0, secs, &format!("error: {e}")));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn send_file(
    mut s: TcpStream,
    peer: SocketAddr,
    pkt: &Packet,
    path: &str,
    fp: &str,
    token: &[u8; 32],
    tailscale_only: bool,
    opts: &ServeOpts,
) {
    let offset = pkt.body.offset.unwrap_or(0);
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) => {
            refuse(&mut s, code_of(&e), &e.to_string());
            crate::log::line(&format!("send {path} to {peer}: refused: {e}"));
            return;
        }
    };
    let meta = match file.metadata() {
        Ok(m) => m,
        Err(e) => {
            refuse(&mut s, code_of(&e), &e.to_string());
            return;
        }
    };
    if meta.is_dir() {
        refuse(&mut s, "is_dir", "a folder");
        return;
    }
    if !meta.is_file() {
        refuse(&mut s, "bad_request", "not a regular file");
        return;
    }
    if offset > meta.len() {
        refuse(&mut s, "bad_request", "offset past the end");
        return;
    }
    if offset > 0 && file.seek(SeekFrom::Start(offset)).is_err() {
        refuse(&mut s, "io", "seek");
        return;
    }
    let len = meta.len() - offset;
    let me = match Identity::fresh() {
        Ok(m) => m,
        Err(e) => {
            refuse(&mut s, "io", &e.to_string());
            return;
        }
    };
    let door = match Door::open() {
        Ok(d) => d,
        Err(e) => {
            refuse(&mut s, "io", &format!("door: {e}"));
            return;
        }
    };
    let addrs = if tailscale_only { Vec::new() } else { net::direct_ipv4s().iter().map(|a| a.to_string()).collect() };
    let mut reply = Packet::new(proto::ACCEPT, Body { fp: Some(me.fp.clone()), user: Some(opts.user.clone()), ..Body::default() });
    reply.payload_size = Some(len);
    reply.transfer = Some(TransferInfo { port: door.port, addrs });
    if reply.write_to(&mut s).is_err() {
        return;
    }
    let _ = s.flush();
    drop(s);
    let ctl = Ctl::new(SERVER_STALL);
    let started = Instant::now();
    let (mut tls, at) = match door.wait(&me, fp, token, crate::DOOR_OPEN_FOR, &ctl) {
        Ok(v) => v,
        Err(e) => {
            let why = match e {
                DoorError::TimedOut { refused } => format!("nobody came through the door ({refused} refused)"),
                DoorError::Io(e) => e.to_string(),
            };
            crate::log::line(&crate::transfer_line("send", path, "none", 0, started.elapsed().as_secs_f64(), &format!("error: {why}")));
            return;
        }
    };
    let route = tls
        .socket()
        .local_addr()
        .map(|l| crate::route_of(&l.ip()))
        .unwrap_or_else(|_| crate::route_of(&at.ip()));
    let mut moved = 0u64;
    let r = crate::data::send_content(&mut tls, &mut file, len, &ctl, &mut |d| moved += d);
    let secs = started.elapsed().as_secs_f64();
    match r {
        Ok(n) => {
            tls.close(&ctl);
            SERVED_OK.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            crate::log::line(&crate::transfer_line("send", path, route, n, secs, "ok"));
        }
        Err(e) => crate::log::line(&crate::transfer_line("send", path, route, moved, secs, &format!("error: {e}"))),
    }
}
