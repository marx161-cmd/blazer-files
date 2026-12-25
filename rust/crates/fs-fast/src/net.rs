//! Sockets: own addresses, keepalive, the door (one connection, 10 s) and the
//! connecting side's "direct first, then Tailscale".

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::tls::{self, Ctl, Identity, Tls};

/// This machine's IPv4 addresses a peer on the home network could reach:
/// up, not loopback / link-local / Tailscale, not a container or VPN bridge,
/// not the phone's mobile data.  The listener learns its own this way (no
/// address is configured anywhere).
pub fn direct_ipv4s() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    // SAFETY: getifaddrs/freeifaddrs pair; every pointer is checked before use
    // and the list is only read between the two calls.
    unsafe {
        let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut head) != 0 {
            return out;
        }
        let mut cur = head;
        while !cur.is_null() {
            let ifa = &*cur;
            cur = ifa.ifa_next;
            if ifa.ifa_addr.is_null() || (*ifa.ifa_addr).sa_family as i32 != libc::AF_INET {
                continue;
            }
            if ifa.ifa_flags & (libc::IFF_UP as u32) == 0 || ifa.ifa_flags & (libc::IFF_LOOPBACK as u32) != 0 {
                continue;
            }
            let name = if ifa.ifa_name.is_null() {
                String::new()
            } else {
                std::ffi::CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned()
            };
            const SKIP: &[&str] = &[
                "docker", "br-", "virbr", "veth", "podman", "cni", "flannel", "tailscale", "tun", "wg", "lo",
                "dummy", "rmnet", "ccmni", "v4-", "ifb", "clat",
            ];
            if SKIP.iter().any(|p| name.starts_with(p)) {
                continue;
            }
            let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
            let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
            if ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() || crate::is_tailscale(&IpAddr::V4(ip)) {
                continue;
            }
            if !out.contains(&ip) {
                out.push(ip);
            }
        }
        libc::freeifaddrs(head);
    }
    out
}

/// KDE Connect's keepalive (kdeconnect-kde `lanlinkprovider.cpp`,
/// `enableKeepAlive`): first probe after 30 s idle, every 10 s, 3 probes, and
/// unacknowledged data aborts after 60 s, so a peer that vanished (Wi-Fi off)
/// ends the transfer within about a minute.
pub fn keepalive(s: &TcpStream) {
    use std::os::fd::AsRawFd;
    let fd = s.as_raw_fd();
    let set = |level: libc::c_int, name: libc::c_int, v: libc::c_int| {
        // SAFETY: fd is a valid socket for the duration of the call; the value
        // is a plain int.
        unsafe {
            libc::setsockopt(
                fd,
                level,
                name,
                &v as *const libc::c_int as *const libc::c_void,
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
    };
    set(libc::SOL_SOCKET, libc::SO_KEEPALIVE, 1);
    set(libc::IPPROTO_TCP, libc::TCP_KEEPIDLE, 30);
    set(libc::IPPROTO_TCP, libc::TCP_KEEPINTVL, 10);
    set(libc::IPPROTO_TCP, libc::TCP_KEEPCNT, 3);
    set(libc::IPPROTO_TCP, libc::TCP_USER_TIMEOUT, 60_000);
}

/// A door: a listening socket on a free port (KDE: `openServerSocketOnFreePort`
/// / `startListening`; here the kernel picks the port), all IPv4 addresses,
/// so one port serves the direct and the Tailscale route.
pub struct Door {
    listener: TcpListener,
    pub port: u16,
}

/// Why a door produced no connection.
#[derive(Debug)]
pub enum DoorError {
    /// Nobody (or nobody with the right keys) came in time.
    TimedOut { refused: u32 },
    Io(io::Error),
}

impl Door {
    pub fn open() -> io::Result<Door> {
        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        Ok(Door { listener, port })
    }

    /// Wait up to `open_for` for one connection that passes TLS with the
    /// pinned peer certificate AND proves `token`.  Anything else is refused,
    /// logged, and the door stays open for the right peer.  The door is closed
    /// (the listener dropped) on return, whatever happened.
    pub fn wait(
        self,
        me: &Identity,
        peer_fp: &str,
        token: &[u8; 32],
        open_for: Duration,
        ctl: &Ctl,
    ) -> Result<(Tls, SocketAddr), DoorError> {
        let cfg = tls::server_config(me, peer_fp).map_err(DoorError::Io)?;
        let until = Instant::now() + open_for;
        let mut refused = 0u32;
        loop {
            if let Some(c) = &ctl.cancel {
                if c.is_cancelled() {
                    return Err(DoorError::Io(tls::cancelled()));
                }
            }
            if Instant::now() >= until || refused >= 8 {
                return Err(DoorError::TimedOut { refused });
            }
            match self.listener.accept() {
                Ok((s, peer)) => {
                    let _ = s.set_nonblocking(false);
                    keepalive(&s);
                    match authenticate_incoming(s, &cfg, token, ctl) {
                        Ok(tls) => return Ok((tls, peer)),
                        Err(e) => {
                            if tls::is_cancelled(&e) {
                                return Err(DoorError::Io(e));
                            }
                            refused += 1;
                            crate::log::line(&format!("door port={} refused {peer}: {e}", self.port));
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(20)),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(DoorError::Io(e)),
            }
        }
    }
}

/// TLS as server, then the one-time secret from the client, then `1` back.
fn authenticate_incoming(s: TcpStream, cfg: &std::sync::Arc<rustls::ServerConfig>, token: &[u8; 32], ctl: &Ctl) -> io::Result<Tls> {
    let hctl = Ctl { stall: crate::HANDSHAKE_TIMEOUT, deadline: Some(Instant::now() + crate::HANDSHAKE_TIMEOUT), ..ctl.clone() };
    let mut tls = Tls::server(s, cfg.clone())?;
    tls.handshake(&hctl)?;
    let mut got = [0u8; 32];
    tls.read_exact(&mut got, &hctl)
        .map_err(|e| io::Error::new(e.kind(), format!("no secret: {e}")))?;
    if !crate::constant_time_eq(&got, token) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "wrong secret"));
    }
    tls.write_all(&[1], &hctl)?;
    Ok(tls)
}

/// TLS as client, send the secret, wait for the door's `1`.
fn authenticate_outgoing(s: TcpStream, cfg: &std::sync::Arc<rustls::ClientConfig>, token: &[u8; 32], ctl: &Ctl) -> io::Result<Tls> {
    let hctl = Ctl { stall: crate::HANDSHAKE_TIMEOUT, deadline: Some(Instant::now() + crate::HANDSHAKE_TIMEOUT), ..ctl.clone() };
    let mut tls = Tls::client(s, cfg.clone())?;
    tls.handshake(&hctl)?;
    tls.write_all(token, &hctl)?;
    let mut ok = [0u8; 1];
    tls.read_exact(&mut ok, &hctl)
        .map_err(|e| io::Error::new(e.kind(), format!("the door did not let us in: {e}")))?;
    if ok[0] != 1 {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the door refused us"));
    }
    Ok(tls)
}

/// Connect to a door: every direct address at once (the first that answers
/// and passes TLS wins), and only if none does within
/// [`crate::DIRECT_CONNECT_TIMEOUT`], the Tailscale address.
pub fn connect_door(
    direct: &[SocketAddr],
    tailscale: Option<SocketAddr>,
    me: &Identity,
    peer_fp: &str,
    token: &[u8; 32],
    ctl: &Ctl,
) -> io::Result<(Tls, SocketAddr)> {
    let cfg = tls::client_config(me, peer_fp)?;
    let mut last_err: Option<io::Error> = None;
    if !direct.is_empty() {
        let (tx, rx) = mpsc::channel::<(SocketAddr, io::Result<TcpStream>)>();
        for a in direct {
            let tx = tx.clone();
            let a = *a;
            std::thread::spawn(move || {
                let r = TcpStream::connect_timeout(&a, crate::DIRECT_CONNECT_TIMEOUT);
                let _ = tx.send((a, r));
            });
        }
        drop(tx);
        let until = Instant::now() + crate::DIRECT_CONNECT_TIMEOUT + Duration::from_millis(200);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left.min(Duration::from_millis(100))) {
                Ok((a, Ok(s))) => {
                    keepalive(&s);
                    match authenticate_outgoing(s, &cfg, token, ctl) {
                        Ok(tls) => return Ok((tls, a)),
                        Err(e) => {
                            if tls::is_cancelled(&e) {
                                return Err(e);
                            }
                            crate::log::line(&format!("door {a}: {e}"));
                            last_err = Some(e);
                        }
                    }
                }
                Ok((_, Err(e))) => last_err = Some(e),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if ctl.cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
                        return Err(tls::cancelled());
                    }
                    if Instant::now() >= until {
                        break;
                    }
                }
            }
        }
    }
    if let Some(a) = tailscale {
        let s = TcpStream::connect_timeout(&a, crate::TAILSCALE_CONNECT_TIMEOUT)?;
        keepalive(&s);
        return authenticate_outgoing(s, &cfg, token, ctl).map(|t| (t, a));
    }
    Err(last_err.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "no address to reach the door")))
}

/// Socket addresses from the strings in a knock (bad ones are skipped).
pub fn parse_addrs(addrs: &[String], port: u16) -> Vec<SocketAddr> {
    addrs
        .iter()
        .filter_map(|a| a.parse::<IpAddr>().ok())
        .map(|ip| SocketAddr::new(ip, port))
        .collect()
}
