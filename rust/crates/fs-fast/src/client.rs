//! The knocking side (the phone): knock, then either open the door and send,
//! or connect to the listener's door and receive.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Instant;

use fs_backend::{CancelToken, FastIncoming, FastOutgoing, OpCtx};
use fs_types::{FsError, FsErrorKind};

use crate::net::{self, Door, DoorError};
use crate::proto::{self, Body, Packet, TransferInfo};
use crate::tls::{self, Ctl, Identity, Tls};

/// Why the fast path is not taken.  `Unavailable` = use the normal path
/// (SFTP) for this file, nothing was written anywhere.
#[derive(Debug)]
pub enum KnockError {
    /// No usable listener or door (absent, silent, unreachable).
    Unavailable(String),
    /// The listener said no to this one file (exists, not found, ...).
    Declined(String),
    Failed(FsError),
}

impl std::fmt::Display for KnockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KnockError::Unavailable(m) => write!(f, "fast path unavailable: {m}"),
            KnockError::Declined(m) => write!(f, "fast path declined: {m}"),
            KnockError::Failed(e) => write!(f, "{e}"),
        }
    }
}

/// Map a data-connection error to the shared error model.
pub fn io_to_fs(e: io::Error) -> FsError {
    if tls::is_cancelled(&e) {
        return FsError::interrupted();
    }
    let m = e.to_string();
    match e.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => FsError::with_message(FsErrorKind::Timeout, m),
        io::ErrorKind::UnexpectedEof
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::BrokenPipe
        | io::ErrorKind::NotConnected
        | io::ErrorKind::WriteZero => FsError::with_message(FsErrorKind::Disconnected, m),
        io::ErrorKind::InvalidData | io::ErrorKind::PermissionDenied | io::ErrorKind::Other => {
            FsError::with_message(FsErrorKind::Protocol(m.clone()), m)
        }
        _ => FsError::from_io(&e, None),
    }
}

/// One peer that may run a listener.
#[derive(Debug, Clone)]
pub struct Client {
    /// The peer's Tailscale name or address (the SFTP place's host).
    pub host: String,
    pub port: u16,
    /// If set, the listener must run as this account (the SFTP place's user).
    pub user: Option<String>,
    /// Data over the Tailscale address only (testing the slow route).
    pub force_tailscale: bool,
}

fn ctl_of(cancel: &CancelToken, deadline: Option<Instant>) -> Ctl {
    Ctl { cancel: Some(cancel.clone()), deadline, stall: crate::STALL_TIMEOUT }
}

impl Client {
    pub fn new(host: &str, port: u16, user: Option<&str>) -> Client {
        Client { host: host.to_string(), port, user: user.map(str::to_string), force_tailscale: false }
    }

    fn route(&self) -> String {
        if self.force_tailscale { "tailscale" } else { "auto" }.to_string()
    }

    /// Knock and read the answer.  Returns the answer and the address the
    /// knock reached (the Tailscale route for the data, too).
    fn knock(&self, pkt: &Packet, cancel: &CancelToken) -> Result<(Packet, SocketAddr), KnockError> {
        let addrs: Vec<SocketAddr> = (self.host.as_str(), self.port)
            .to_socket_addrs()
            .map_err(|e| KnockError::Unavailable(format!("cannot resolve {}: {e}", self.host)))?
            .collect();
        let mut sock = None;
        let mut last = String::from("no address");
        for a in &addrs {
            if cancel.is_cancelled() {
                return Err(KnockError::Failed(FsError::interrupted()));
            }
            match TcpStream::connect_timeout(a, crate::KNOCK_CONNECT_TIMEOUT) {
                Ok(s) => {
                    sock = Some((s, *a));
                    break;
                }
                Err(e) => last = format!("{a}: {e}"),
            }
        }
        let Some((mut s, peer)) = sock else {
            return Err(KnockError::Unavailable(format!("no listener: {last}")));
        };
        let _ = s.set_read_timeout(Some(crate::KNOCK_REPLY_TIMEOUT));
        let _ = s.set_write_timeout(Some(crate::KNOCK_REPLY_TIMEOUT));
        pkt.write_to(&mut s).map_err(|e| KnockError::Unavailable(format!("knock: {e}")))?;
        let reply = Packet::read_from(&mut s).map_err(|e| KnockError::Unavailable(format!("no answer: {e}")))?;
        if reply.kind == proto::REFUSE {
            return Err(KnockError::Declined(format!(
                "refused: {} ({})",
                reply.body.error.as_deref().unwrap_or("?"),
                reply.body.message.as_deref().unwrap_or("")
            )));
        }
        if reply.kind != proto::ACCEPT || reply.body.fp.is_none() {
            return Err(KnockError::Unavailable(format!("unexpected answer {:?}", reply.kind)));
        }
        if let Some(want) = &self.user {
            if reply.body.user.as_deref() != Some(want.as_str()) {
                return Err(KnockError::Unavailable(format!(
                    "the listener runs as {:?}, the place is {want:?}",
                    reply.body.user
                )));
            }
        }
        Ok((reply, peer))
    }

    /// Ask for `path` from `offset` on.  On `Ok` the data connection is up
    /// and authenticated; nothing local has been touched.
    pub fn fetch(&self, path: &str, offset: u64, cancel: &CancelToken, deadline: Option<Instant>) -> Result<Incoming, KnockError> {
        let me = Identity::fresh().map_err(|e| KnockError::Unavailable(e.to_string()))?;
        let token = crate::random_bytes::<32>();
        let pkt = Packet::new(
            proto::FETCH,
            Body {
                path: Some(path.to_string()),
                offset: Some(offset),
                fp: Some(me.fp.clone()),
                token: Some(crate::hex(&token)),
                route: Some(self.route()),
                ..Body::default()
            },
        );
        let (reply, knock_peer) = self.knock(&pkt, cancel)?;
        let size = reply.payload_size.ok_or_else(|| KnockError::Unavailable("no size in the answer".into()))?;
        let info = reply.transfer.clone().ok_or_else(|| KnockError::Unavailable("no door in the answer".into()))?;
        let direct = if self.force_tailscale { Vec::new() } else { net::parse_addrs(&info.addrs, info.port) };
        let ts = SocketAddr::new(knock_peer.ip(), info.port);
        let ctl = ctl_of(cancel, deadline);
        let started = Instant::now();
        let (tls, at) = net::connect_door(&direct, Some(ts), &me, reply.body.fp.as_deref().unwrap_or(""), &token, &ctl)
            .map_err(|e| {
                if tls::is_cancelled(&e) {
                    KnockError::Failed(FsError::interrupted())
                } else {
                    KnockError::Unavailable(format!("cannot reach the door: {e}"))
                }
            })?;
        Ok(Incoming { tls, size, route: crate::route_of(&at.ip()), path: path.to_string(), started })
    }

    /// Offer `size` bytes for `path` (which must not exist on the peer).  On
    /// `Ok` the peer came through our door and is authenticated.
    pub fn store(&self, path: &str, size: u64, cancel: &CancelToken, deadline: Option<Instant>) -> Result<Outgoing, KnockError> {
        let me = Identity::fresh().map_err(|e| KnockError::Unavailable(e.to_string()))?;
        let token = crate::random_bytes::<32>();
        let door = Door::open().map_err(|e| KnockError::Unavailable(format!("cannot open a door: {e}")))?;
        let addrs = if self.force_tailscale {
            Vec::new()
        } else {
            net::direct_ipv4s().iter().map(|a| a.to_string()).collect()
        };
        let mut pkt = Packet::new(
            proto::SEND,
            Body {
                path: Some(path.to_string()),
                size: Some(size),
                offset: Some(0),
                fp: Some(me.fp.clone()),
                token: Some(crate::hex(&token)),
                route: Some(self.route()),
                ..Body::default()
            },
        );
        pkt.payload_size = Some(size);
        pkt.transfer = Some(TransferInfo { port: door.port, addrs });
        let (reply, _) = self.knock(&pkt, cancel)?;
        let ctl = ctl_of(cancel, deadline);
        let started = Instant::now();
        let peer_fp = reply.body.fp.clone().unwrap_or_default();
        let (tls, peer) = door.wait(&me, &peer_fp, &token, crate::DOOR_OPEN_FOR, &ctl).map_err(|e| match e {
            DoorError::Io(e) if tls::is_cancelled(&e) => KnockError::Failed(FsError::interrupted()),
            DoorError::Io(e) => KnockError::Unavailable(format!("door: {e}")),
            DoorError::TimedOut { refused } => {
                KnockError::Unavailable(format!("nobody came through the door ({refused} refused)"))
            }
        })?;
        let route = tls
            .socket()
            .local_addr()
            .map(|l| crate::route_of(&l.ip()))
            .unwrap_or_else(|_| crate::route_of(&peer.ip()));
        Ok(Outgoing { tls, size, route, path: path.to_string(), started })
    }
}

/// A file coming in (fetch), connected and authenticated.
pub struct Incoming {
    tls: Tls,
    size: u64,
    pub route: &'static str,
    path: String,
    started: Instant,
}

impl Incoming {
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Stream into `out`, check length + BLAKE3, answer, log one line.
    pub fn receive_into(mut self, out: &mut dyn Write, ctl: &Ctl, prog: &mut dyn FnMut(u64)) -> io::Result<u64> {
        let mut moved = 0u64;
        let mut count = |d: u64| {
            moved += d;
            prog(d)
        };
        let r = crate::data::receive_content(&mut self.tls, out, self.size, ctl, &mut count);
        let secs = self.started.elapsed().as_secs_f64();
        let result = match &r {
            Ok(_) => "ok".to_string(),
            Err(e) => format!("error: {e}"),
        };
        crate::log::line(&crate::transfer_line("fetch", &self.path, self.route, moved, secs, &result));
        match r {
            Ok(n) => {
                crate::data::answer(self.tls, Ok(()), ctl);
                Ok(n)
            }
            Err(e) => {
                // No answer: dropping the connection tells the sender.
                Err(e)
            }
        }
    }
}

impl FastIncoming for Incoming {
    fn size(&self) -> u64 {
        self.size
    }

    fn receive(self: Box<Self>, out: &mut dyn Write, cx: &OpCtx<'_>, prog: &mut dyn FnMut(u64)) -> Result<u64, FsError> {
        let ctl = ctl_of(cx.cancel, cx.deadline);
        (*self).receive_into(out, &ctl, prog).map_err(io_to_fs)
    }
}

/// A file going out (store), the peer authenticated at our door.
pub struct Outgoing {
    tls: Tls,
    size: u64,
    pub route: &'static str,
    path: String,
    started: Instant,
}

impl Outgoing {
    /// Stream `size` bytes from `input`, wait for the peer's `OK`, log.
    pub fn send_from(mut self, input: &mut dyn Read, ctl: &Ctl, prog: &mut dyn FnMut(u64)) -> io::Result<u64> {
        let mut moved = 0u64;
        let mut count = |d: u64| {
            moved += d;
            prog(d)
        };
        let r = crate::data::send_content(&mut self.tls, input, self.size, ctl, &mut count);
        let secs = self.started.elapsed().as_secs_f64();
        let result = match &r {
            Ok(_) => "ok".to_string(),
            Err(e) => format!("error: {e}"),
        };
        crate::log::line(&crate::transfer_line("send", &self.path, self.route, moved, secs, &result));
        if r.is_ok() {
            self.tls.close(ctl);
        }
        r
    }
}

impl FastOutgoing for Outgoing {
    fn send(self: Box<Self>, input: &mut dyn Read, cx: &OpCtx<'_>, prog: &mut dyn FnMut(u64)) -> Result<u64, FsError> {
        let ctl = ctl_of(cx.cancel, cx.deadline);
        (*self).send_from(input, &ctl, prog).map_err(io_to_fs)
    }
}
