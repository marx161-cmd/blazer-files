//! SMB share discovery: a minimal DCE/RPC client for srvsvc `NetrShareEnum`
//! (opnum 15, level 1) in **NDR32**.
//!
//! The `smb` crate's own `list_shares` binds srvsvc with NDR64 only, and Samba
//! refuses that bind (`ProposedTransferSyntaxesNotSupported`).  Here the bind
//! offers the classic NDR transfer syntax (8a885d04-…, v2), which every
//! Windows and Samba server accepts.  The PDUs are written and read by hand:
//! encoding and decoding are pure functions (unit-tested against fixed
//! bytes); only [`list_shares`] touches the network, through the `smb`
//! crate's IPC$ connection and `FSCTL_PIPE_TRANSCEIVE` on the `srvsvc` pipe.
//!
//! References: C706 (DCE 1.1 RPC, chapter 12 connection-oriented PDUs and
//! chapter 14 NDR), MS-SRVS 3.1.4.8 `NetrShareEnum`.

use std::time::Duration;

use fs_types::{FsError, FsErrorKind};

/// `NetrShareEnum`.
pub const OPNUM_NETR_SHARE_ENUM: u16 = 15;

/// srvsvc interface 4b324fc8-1670-01d3-1278-5a47bf6ee188, version 3.0.
const SRVSVC_UUID: [u8; 16] = uuid_le(0x4b32_4fc8, 0x1670, 0x01d3, [0x12, 0x78, 0x5a, 0x47, 0xbf, 0x6e, 0xe1, 0x88]);
const SRVSVC_VERSION: u32 = 3; // major 3, minor 0
/// NDR (32-bit) transfer syntax 8a885d04-1ceb-11c9-9fe8-08002b104860, version 2.
const NDR32_UUID: [u8; 16] = uuid_le(0x8a88_5d04, 0x1ceb, 0x11c9, [0x9f, 0xe8, 0x08, 0x00, 0x2b, 0x10, 0x48, 0x60]);
const NDR32_VERSION: u32 = 2;

const PTYPE_REQUEST: u8 = 0;
const PTYPE_RESPONSE: u8 = 2;
const PTYPE_FAULT: u8 = 3;
const PTYPE_BIND: u8 = 11;
const PTYPE_BIND_ACK: u8 = 12;
const PTYPE_BIND_NAK: u8 = 13;
const PFC_FIRST_FRAG: u8 = 0x01;
const PFC_LAST_FRAG: u8 = 0x02;
/// Little-endian integers, ASCII, IEEE floats.
const DREP_LE: [u8; 4] = [0x10, 0, 0, 0];
const HEADER_LEN: usize = 16;
/// The fragment size we offer; every server accepts 4280.
pub const MAX_FRAG: u16 = 4280;

/// Share type values (MS-SRVS 2.2.2.4).
pub const STYPE_DISKTREE: u32 = 0;
pub const STYPE_SPECIAL: u32 = 0x8000_0000;
pub const STYPE_TEMPORARY: u32 = 0x4000_0000;
const STYPE_MASK: u32 = 0x0FFF_FFFF;

/// Entries we refuse to allocate beyond (a hostile count must not OOM us).
const MAX_ENTRIES: usize = 65_536;

const fn uuid_le(a: u32, b: u16, c: u16, d: [u8; 8]) -> [u8; 16] {
    let a = a.to_le_bytes();
    let b = b.to_le_bytes();
    let c = c.to_le_bytes();
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
}

/// One share from `SHARE_INFO_1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareInfo {
    pub name: String,
    pub share_type: u32,
    pub remark: String,
}

impl ShareInfo {
    /// A plain disk share a place can point at: not a printer, device or IPC,
    /// and not an administrative (`STYPE_SPECIAL`, e.g. `C$`, `IPC$`) share.
    pub fn is_disk(&self) -> bool {
        self.share_type & STYPE_MASK == STYPE_DISKTREE && self.share_type & STYPE_SPECIAL == 0
    }
}

fn proto(msg: impl Into<String>) -> FsError {
    FsError::new(FsErrorKind::Protocol(msg.into()))
}

// ---------------------------------------------------------------------------
// PDU encoding

fn header(ptype: u8, flags: u8, frag_len: u16, call_id: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(frag_len as usize);
    v.extend_from_slice(&[5, 0, ptype, flags]);
    v.extend_from_slice(&DREP_LE);
    v.extend_from_slice(&frag_len.to_le_bytes());
    v.extend_from_slice(&0u16.to_le_bytes()); // auth_length
    v.extend_from_slice(&call_id.to_le_bytes());
    v
}

/// A bind PDU offering srvsvc v3.0 over NDR32 in context 0.
pub fn bind_pdu(call_id: u32) -> Vec<u8> {
    let body_len = 4 + 4 + 4 + (4 + 20 + 20);
    let mut v = header(PTYPE_BIND, PFC_FIRST_FRAG | PFC_LAST_FRAG, (HEADER_LEN + body_len) as u16, call_id);
    v.extend_from_slice(&MAX_FRAG.to_le_bytes()); // max_xmit_frag
    v.extend_from_slice(&MAX_FRAG.to_le_bytes()); // max_recv_frag
    v.extend_from_slice(&0u32.to_le_bytes()); // assoc_group_id: new
    v.extend_from_slice(&[1, 0, 0, 0]); // n_context_elem, reserved
    v.extend_from_slice(&0u16.to_le_bytes()); // p_cont_id
    v.extend_from_slice(&[1, 0]); // n_transfer_syn, reserved
    v.extend_from_slice(&SRVSVC_UUID);
    v.extend_from_slice(&SRVSVC_VERSION.to_le_bytes());
    v.extend_from_slice(&NDR32_UUID);
    v.extend_from_slice(&NDR32_VERSION.to_le_bytes());
    debug_assert_eq!(v.len(), HEADER_LEN + body_len);
    v
}

/// A request PDU (one fragment) carrying `stub` for `opnum` in context 0.
pub fn request_pdu(call_id: u32, opnum: u16, stub: &[u8]) -> Vec<u8> {
    let len = HEADER_LEN + 8 + stub.len();
    let mut v = header(PTYPE_REQUEST, PFC_FIRST_FRAG | PFC_LAST_FRAG, len as u16, call_id);
    v.extend_from_slice(&(stub.len() as u32).to_le_bytes()); // alloc_hint
    v.extend_from_slice(&0u16.to_le_bytes()); // context id
    v.extend_from_slice(&opnum.to_le_bytes());
    v.extend_from_slice(stub);
    v
}

/// NDR32 writer; alignment is relative to the start of the stub.
struct NdrWriter {
    buf: Vec<u8>,
}

impl NdrWriter {
    fn align(&mut self, n: usize) {
        while self.buf.len() % n != 0 {
            self.buf.push(0);
        }
    }
    fn u32(&mut self, v: u32) {
        self.align(4);
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    /// A `[string] wchar_t*` pointee: conformant varying, NUL included.
    fn wstring(&mut self, s: &str) {
        let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        self.u32(units.len() as u32); // max_count
        self.u32(0); // offset
        self.u32(units.len() as u32); // actual_count
        for u in units {
            self.buf.extend_from_slice(&u.to_le_bytes());
        }
    }
}

/// The stub of `NetrShareEnum(\\server, level 1, empty container,
/// prefmaxlen = MAX, resume handle 0)`.
pub fn share_enum_stub(server: &str) -> Vec<u8> {
    share_enum_stub_page(server, 0xFFFF_FFFF, 0)
}

/// One page of `NetrShareEnum`: at most about `pref_max` bytes of entries
/// (the server's own measure), starting at `resume` (0 = the start, else the
/// handle the previous reply returned).
pub fn share_enum_stub_page(server: &str, pref_max: u32, resume: u32) -> Vec<u8> {
    let mut w = NdrWriter { buf: Vec::new() };
    // [in, string, unique] SRVSVC_HANDLE ServerName
    w.u32(0x0002_0000);
    w.wstring(&format!("\\\\{server}"));
    // [in, out] LPSHARE_ENUM_STRUCT InfoStruct (top-level ref: no pointer on wire)
    w.u32(1); // Level
    w.u32(1); // union discriminant (switch_is(Level))
    w.u32(0x0002_0004); // [unique] SHARE_INFO_1_CONTAINER* Level1
    // deferred: the container itself
    w.u32(0); // EntriesRead
    w.u32(0); // Buffer = NULL
    // [in] DWORD PreferedMaximumLength
    w.u32(pref_max);
    // [in, out, unique] DWORD* ResumeHandle
    w.u32(0x0002_0008);
    w.u32(resume);
    w.buf
}

// ---------------------------------------------------------------------------
// PDU decoding

struct Hdr {
    ptype: u8,
    flags: u8,
    frag_len: usize,
    call_id: u32,
}

fn parse_header(b: &[u8]) -> Result<Hdr, FsError> {
    if b.len() < HEADER_LEN {
        return Err(proto("DCE/RPC: short header"));
    }
    if b[0] != 5 || b[1] != 0 {
        return Err(proto(format!("DCE/RPC: version {}.{} is not 5.0", b[0], b[1])));
    }
    if b[4] & 0xF0 != 0x10 {
        return Err(proto("DCE/RPC: big-endian replies are not supported"));
    }
    let frag_len = u16::from_le_bytes([b[8], b[9]]) as usize;
    if frag_len < HEADER_LEN || frag_len > b.len() {
        return Err(proto("DCE/RPC: fragment length out of range"));
    }
    Ok(Hdr {
        ptype: b[2],
        flags: b[3],
        frag_len,
        call_id: u32::from_le_bytes([b[12], b[13], b[14], b[15]]),
    })
}

fn fault_error(frag: &[u8]) -> FsError {
    let status = frag
        .get(24..28)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .unwrap_or(0);
    if status == 5 || status == 0x1c01_0003 {
        // nca_s_fault_access_denied / ERROR_ACCESS_DENIED
        return FsError::with_message(FsErrorKind::AccessDenied, "the server refused to list shares");
    }
    proto(format!("DCE/RPC fault 0x{status:08x}"))
}

/// Check a bind_ack: context 0 accepted with NDR32.  Returns the server's
/// max_xmit_frag.
pub fn parse_bind_ack(b: &[u8]) -> Result<u16, FsError> {
    let h = parse_header(b)?;
    match h.ptype {
        PTYPE_BIND_ACK => {}
        PTYPE_BIND_NAK => return Err(proto("DCE/RPC: the server refused the srvsvc bind")),
        PTYPE_FAULT => return Err(fault_error(&b[..h.frag_len])),
        t => return Err(proto(format!("DCE/RPC: expected bind_ack, got type {t}"))),
    }
    let f = &b[..h.frag_len];
    let rd16 = |o: usize| f.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]));
    let max_xmit = rd16(16).ok_or_else(|| proto("bind_ack: short"))?;
    // secondary address: u16 length + bytes, then pad to 4 (from PDU start)
    let sec_len = rd16(24).ok_or_else(|| proto("bind_ack: short"))? as usize;
    let mut off = 26 + sec_len;
    off = (off + 3) & !3;
    let n = *f.get(off).ok_or_else(|| proto("bind_ack: no result list"))? as usize;
    off += 4;
    if n == 0 {
        return Err(proto("bind_ack: empty result list"));
    }
    let result = rd16(off).ok_or_else(|| proto("bind_ack: short result"))?;
    if result != 0 {
        let reason = rd16(off + 2).unwrap_or(0);
        return Err(proto(format!(
            "DCE/RPC: srvsvc over NDR32 not accepted (result {result}, reason {reason})"
        )));
    }
    let syntax = f.get(off + 4..off + 24).ok_or_else(|| proto("bind_ack: short syntax"))?;
    if syntax[..16] != NDR32_UUID {
        return Err(proto("bind_ack: the server chose another transfer syntax"));
    }
    Ok(max_xmit)
}

/// Collect the stub of a (possibly multi-fragment) response for `call_id`.
/// `Ok(None)` means more fragments are needed than `b` holds.
pub fn response_stub(b: &[u8], call_id: u32) -> Result<Option<Vec<u8>>, FsError> {
    let mut stub = Vec::new();
    let mut rest = b;
    let mut first = true;
    loop {
        if rest.is_empty() {
            return Ok(None);
        }
        let h = parse_header(rest)?;
        let frag = &rest[..h.frag_len];
        match h.ptype {
            PTYPE_RESPONSE => {}
            PTYPE_FAULT => return Err(fault_error(frag)),
            t => return Err(proto(format!("DCE/RPC: expected a response, got type {t}"))),
        }
        if h.call_id != call_id {
            return Err(proto("DCE/RPC: response for another call"));
        }
        if first && h.flags & PFC_FIRST_FRAG == 0 {
            return Err(proto("DCE/RPC: response does not start with a first fragment"));
        }
        first = false;
        if h.frag_len < HEADER_LEN + 8 {
            return Err(proto("DCE/RPC: short response"));
        }
        stub.extend_from_slice(&frag[HEADER_LEN + 8..]);
        rest = &rest[h.frag_len..];
        if h.flags & PFC_LAST_FRAG != 0 {
            return Ok(Some(stub));
        }
    }
}

struct NdrReader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl NdrReader<'_> {
    fn align(&mut self, n: usize) {
        self.pos = (self.pos + n - 1) / n * n;
    }
    fn u32(&mut self) -> Result<u32, FsError> {
        self.align(4);
        let s = self
            .b
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| proto("NDR: stub ends early"))?;
        self.pos += 4;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn wstring(&mut self) -> Result<String, FsError> {
        let max = self.u32()? as usize;
        let offset = self.u32()? as usize;
        let actual = self.u32()? as usize;
        if offset != 0 || actual > max || actual > (self.b.len() - self.pos) / 2 {
            return Err(proto("NDR: bad string bounds"));
        }
        let mut units = Vec::with_capacity(actual);
        for i in 0..actual {
            let p = self.pos + 2 * i;
            units.push(u16::from_le_bytes([self.b[p], self.b[p + 1]]));
        }
        self.pos += 2 * actual;
        while units.last() == Some(&0) {
            units.pop();
        }
        Ok(String::from_utf16_lossy(&units))
    }
}

/// The decoded `NetrShareEnum` reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareEnumReply {
    pub shares: Vec<ShareInfo>,
    pub total: u32,
    /// The resume handle for the next page, when the server returned one.
    pub resume: Option<u32>,
    /// The WERROR the call returned (0 = success, 234 = more data).
    pub status: u32,
}

pub fn parse_share_enum_stub(stub: &[u8]) -> Result<ShareEnumReply, FsError> {
    let mut r = NdrReader { b: stub, pos: 0 };
    let level = r.u32()?;
    let switch = r.u32()?;
    if level != 1 || switch != 1 {
        return Err(proto(format!("NetrShareEnum: level {level}/{switch}, asked for 1")));
    }
    let mut shares = Vec::new();
    if r.u32()? != 0 {
        let count = r.u32()? as usize;
        if r.u32()? != 0 {
            let max = r.u32()? as usize;
            if max > MAX_ENTRIES || max < count || max > (stub.len() - r.pos) / 12 {
                return Err(proto("NetrShareEnum: entry count out of range"));
            }
            let mut fixed = Vec::with_capacity(max);
            for _ in 0..max {
                let name_ptr = r.u32()?;
                let ty = r.u32()?;
                let remark_ptr = r.u32()?;
                fixed.push((name_ptr, ty, remark_ptr));
            }
            for (name_ptr, ty, remark_ptr) in fixed {
                let name = if name_ptr != 0 { r.wstring()? } else { String::new() };
                let remark = if remark_ptr != 0 { r.wstring()? } else { String::new() };
                shares.push(ShareInfo { name, share_type: ty, remark });
            }
            shares.truncate(count);
        }
    }
    let total = r.u32()?;
    let resume = if r.u32()? != 0 { Some(r.u32()?) } else { None };
    let status = r.u32()?;
    Ok(ShareEnumReply { shares, total, resume, status })
}

// ---------------------------------------------------------------------------
// Transport

/// WERROR `ERROR_ACCESS_DENIED`.
const WERR_ACCESS_DENIED: u32 = 5;
/// WERROR `ERROR_MORE_DATA`: a partial list (still usable).
const WERR_MORE_DATA: u32 = 234;
/// Output buffer for one transceive: several fragments fit.
const TRANSCEIVE_MAX_OUT: u32 = 64 * 1024;
/// The second try when a reply did not fit (Samba ignores the page size and
/// answers every share at once).  1 MiB is within every SMB 2.1+ server's
/// MaxTransactSize; smb-rs charges the credits for it.
const TRANSCEIVE_BIG_OUT: u32 = 1024 * 1024;
/// The page size asked for: a page of level-1 entries this size fits one
/// 4280-byte response fragment, which matters for a server that hands out one
/// fragment per transceive (Windows).  Samba ignores it.
const PAGE_PREF_MAX: u32 = 2048;
/// Pages followed at most (a server that never stops must not loop us).
const MAX_PAGES: usize = 256;
/// `STATUS_BUFFER_OVERFLOW`: the reply was longer than the output buffer.
const STATUS_BUFFER_OVERFLOW: u32 = 0x8000_0005;

/// Why one transceive did not return a reply.
#[derive(Debug)]
pub enum PipeError {
    /// The reply was longer than `max_out` (`STATUS_BUFFER_OVERFLOW`).  smb-rs
    /// drops the partial data with the status, and the rest is still queued
    /// in the pipe, so the pipe must be reopened before it is used again.
    Overflow,
    Other(FsError),
}

/// The srvsvc pipe as [`enumerate_shares`] uses it.
pub trait PipeIo {
    /// One `FSCTL_PIPE_TRANSCEIVE`: write `pdu`, read at most `max_out` bytes.
    fn transceive(&mut self, pdu: Vec<u8>, max_out: u32) -> Result<Vec<u8>, PipeError>;
    /// Close the pipe and open a fresh one (the old one may hold unread data).
    fn reopen(&mut self) -> Result<(), FsError>;
}

/// The whole share list over one srvsvc pipe (round-3 item 6: it used to be
/// one 64 KiB transceive, and a longer list failed).
///
/// - Paging: `NetrShareEnum` is asked for pages of [`PAGE_PREF_MAX`] and
///   followed through `ERROR_MORE_DATA` + resume handle, the protocol's own
///   continuation (MS-SRVS 3.1.4.8).  Names already seen are skipped.
/// - A reply that does not fit the output buffer (`STATUS_BUFFER_OVERFLOW`,
///   or fragments that end before the last one) is asked again once on a
///   fresh pipe with a 1 MiB buffer.  smb-rs exposes neither the partial
///   overflow data nor a pipe READ, so "read the rest" is not possible; a
///   larger single read is.
pub fn enumerate_shares(io: &mut dyn PipeIo, host: &str) -> Result<Vec<ShareInfo>, FsError> {
    let mut max_out = TRANSCEIVE_MAX_OUT;
    'pipe: loop {
        let other = |e: PipeError| match e {
            PipeError::Other(e) => e,
            PipeError::Overflow => proto("DCE/RPC: the bind reply did not fit"),
        };
        let ack = io.transceive(bind_pdu(1), max_out).map_err(other)?;
        parse_bind_ack(&ack)?;
        let mut shares: Vec<ShareInfo> = Vec::new();
        let mut resume = 0u32;
        let mut call_id = 2u32;
        for _ in 0..MAX_PAGES {
            let pdu = request_pdu(call_id, OPNUM_NETR_SHARE_ENUM, &share_enum_stub_page(host, PAGE_PREF_MAX, resume));
            let reply = match io.transceive(pdu, max_out) {
                Ok(r) => Some(r),
                Err(PipeError::Overflow) => None,
                Err(PipeError::Other(e)) => return Err(e),
            };
            let stub = match reply.as_deref().map(|r| response_stub(r, call_id)).transpose()?.flatten() {
                Some(stub) => stub,
                None if max_out < TRANSCEIVE_BIG_OUT => {
                    max_out = TRANSCEIVE_BIG_OUT;
                    io.reopen()?;
                    continue 'pipe;
                }
                None => return Err(proto("the share list is longer than 1 MiB; type the share name")),
            };
            let page = parse_share_enum_stub(&stub)?;
            let got = page.shares.len();
            for sh in page.shares {
                if !shares.iter().any(|s| s.name == sh.name) {
                    shares.push(sh);
                }
            }
            match page.status {
                0 => return Ok(shares),
                WERR_MORE_DATA => match page.resume {
                    // A server that says "more" but gives no way on (no
                    // handle, the same handle, an empty page): the list is
                    // incomplete, and a partial list would silently hide
                    // shares, so it is an error.
                    Some(r) if r != resume && got > 0 => {
                        resume = r;
                        call_id += 1;
                    }
                    _ => return Err(incomplete(shares.len(), "the server announced more without a usable resume handle")),
                },
                WERR_ACCESS_DENIED => {
                    return Err(FsError::with_message(
                        FsErrorKind::AccessDenied,
                        "the server refused to list shares",
                    ))
                }
                s => return Err(proto(format!("NetrShareEnum failed: WERROR {s}"))),
            }
        }
        return Err(incomplete(shares.len(), format!("still more after {MAX_PAGES} pages")));
    }
}

/// The share list could not be read to its end.
fn incomplete(got: usize, why: impl std::fmt::Display) -> FsError {
    proto(format!(
        "the share list is incomplete ({got} shares read; {why}); type the share name"
    ))
}

/// List the shares of `host:port` as `username` (already `domain\user` if a
/// domain is set) through IPC$ and the srvsvc pipe.  Every share is returned;
/// filter with [`ShareInfo::is_disk`].
pub fn list_shares(
    host: &str,
    port: u16,
    username: &str,
    password: &str,
    connect_timeout: Duration,
    op_timeout: Duration,
) -> Result<Vec<ShareInfo>, FsError> {
    use smb::{Client, ClientConfig, ConnectionConfig, IoctlBuffer, PipeTransceiveRequest};

    if !crate::probe_tcp(host, port, connect_timeout) {
        return Err(FsError::with_message(FsErrorKind::Timeout, "SMB host is not reachable"));
    }
    let client = Client::new(ClientConfig {
        connection: ConnectionConfig {
            port: Some(port),
            timeout: Some(op_timeout),
            ..Default::default()
        },
        ..Default::default()
    });
    struct SmbPipe<'a> {
        client: &'a Client,
        host: &'a str,
        pipe: Option<smb::Pipe>,
    }
    impl PipeIo for SmbPipe<'_> {
        fn transceive(&mut self, pdu: Vec<u8>, max_out: u32) -> Result<Vec<u8>, PipeError> {
            let pipe = self.pipe.as_ref().ok_or_else(|| PipeError::Other(proto("srvsvc pipe is closed")))?;
            match pipe.fsctl_with_options(PipeTransceiveRequest::from(IoctlBuffer::from(pdu)), max_out) {
                Ok(res) => {
                    let bytes: &Vec<u8> = &res;
                    Ok(bytes.clone())
                }
                Err(smb::Error::UnexpectedMessageStatus(STATUS_BUFFER_OVERFLOW))
                | Err(smb::Error::ReceivedErrorMessage(STATUS_BUFFER_OVERFLOW, _)) => Err(PipeError::Overflow),
                Err(e) => Err(PipeError::Other(crate::smb::map_err(e))),
            }
        }
        fn reopen(&mut self) -> Result<(), FsError> {
            if let Some(p) = self.pipe.take() {
                let _ = p.close();
            }
            self.pipe = Some(self.client.open_pipe(self.host, "srvsvc").map_err(crate::smb::map_err)?);
            Ok(())
        }
    }

    let result = (|| {
        client
            .ipc_connect(host, username, password.to_string())
            .map_err(crate::smb::map_err)?;
        let mut io = SmbPipe { client: &client, host, pipe: None };
        io.reopen()?;
        let shares = enumerate_shares(&mut io, host);
        if let Some(p) = io.pipe.take() {
            let _ = p.close();
        }
        shares
    })();
    let _ = client.close();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn bind_offers_srvsvc_over_ndr32() {
        // Byte for byte what Windows' and smbclient's binds put on the wire
        // (minus their second, bind-time-feature context).
        let expect = hex(
            "05000b03 10000000 4800 0000 01000000
             b810 b810 00000000
             01000000
             0000 0100
             c84f324b 7016 d301 12785a47bf6ee188 03000000
             045d888a eb1c c911 9fe808002b104860 02000000",
        );
        assert_eq!(bind_pdu(1), expect);
    }

    #[test]
    fn share_enum_request_encodes_ndr32() {
        let stub = share_enum_stub("ab");
        let expect = hex(
            "00000200
             05000000 00000000 05000000 5c005c00 61006200 0000 0000
             01000000 01000000 04000200
             00000000 00000000
             ffffffff
             08000200 00000000",
        );
        assert_eq!(stub, expect);
        let pdu = request_pdu(2, OPNUM_NETR_SHARE_ENUM, &stub);
        assert_eq!(&pdu[..4], &[5, 0, 0, 3]);
        assert_eq!(u16::from_le_bytes([pdu[8], pdu[9]]) as usize, pdu.len());
        assert_eq!(u32::from_le_bytes([pdu[16], pdu[17], pdu[18], pdu[19]]) as usize, stub.len());
        assert_eq!(&pdu[22..24], &15u16.to_le_bytes());
        assert_eq!(&pdu[24..], &stub[..]);
    }

    fn bind_ack(result: u16, syntax: [u8; 16]) -> Vec<u8> {
        let mut v = header(PTYPE_BIND_ACK, 3, 0, 1);
        v.extend_from_slice(&4280u16.to_le_bytes());
        v.extend_from_slice(&4280u16.to_le_bytes());
        v.extend_from_slice(&0x1234u32.to_le_bytes());
        // sec addr "\PIPE\srvsvc\0" = 13 bytes
        let sec = b"\\PIPE\\srvsvc\0";
        v.extend_from_slice(&(sec.len() as u16).to_le_bytes());
        v.extend_from_slice(sec);
        while v.len() % 4 != 0 {
            v.push(0);
        }
        v.extend_from_slice(&[1, 0, 0, 0]);
        v.extend_from_slice(&result.to_le_bytes());
        v.extend_from_slice(&(if result == 0 { 0u16 } else { 2u16 }).to_le_bytes());
        v.extend_from_slice(&syntax);
        v.extend_from_slice(&2u32.to_le_bytes());
        let len = v.len() as u16;
        v[8..10].copy_from_slice(&len.to_le_bytes());
        v
    }

    #[test]
    fn bind_ack_accepting_ndr32_is_read() {
        assert_eq!(parse_bind_ack(&bind_ack(0, NDR32_UUID)).unwrap(), 4280);
    }

    #[test]
    fn a_refused_or_other_syntax_bind_is_an_error() {
        assert!(parse_bind_ack(&bind_ack(2, NDR32_UUID)).is_err());
        assert!(parse_bind_ack(&bind_ack(0, SRVSVC_UUID)).is_err());
        let mut nak = header(PTYPE_BIND_NAK, 3, 20, 1);
        nak.extend_from_slice(&[0; 4]);
        assert!(parse_bind_ack(&nak).is_err());
    }

    fn wstr(w: &mut NdrWriter, s: &str) {
        w.wstring(s);
    }

    /// A level-1 reply with the given shares, encoded the way Samba does.
    fn reply_stub(shares: &[(&str, u32, &str)]) -> Vec<u8> {
        let mut w = NdrWriter { buf: Vec::new() };
        w.u32(1);
        w.u32(1);
        w.u32(0x0002_0000);
        w.u32(shares.len() as u32);
        w.u32(0x0002_0004);
        w.u32(shares.len() as u32);
        let mut refid = 0x0002_0008;
        for (_, ty, _) in shares {
            w.u32(refid);
            w.u32(*ty);
            w.u32(refid + 4);
            refid += 8;
        }
        for (name, _, remark) in shares {
            wstr(&mut w, name);
            wstr(&mut w, remark);
        }
        w.u32(shares.len() as u32); // total
        w.u32(0x0002_1000);
        w.u32(0); // resume
        w.u32(0); // WERR_OK
        w.buf
    }

    fn response(call_id: u32, flags: u8, stub: &[u8]) -> Vec<u8> {
        let mut v = header(PTYPE_RESPONSE, flags, (HEADER_LEN + 8 + stub.len()) as u16, call_id);
        v.extend_from_slice(&(stub.len() as u32).to_le_bytes());
        v.extend_from_slice(&[0, 0, 0, 0]);
        v.extend_from_slice(stub);
        v
    }

    #[test]
    fn a_share_list_reply_decodes() {
        let stub = reply_stub(&[
            ("DDRXT4", STYPE_DISKTREE, "external disk"),
            ("IPC$", 3 | STYPE_SPECIAL, "IPC Service (Samba)"),
            ("comrade", STYPE_DISKTREE, ""),
            ("C$", STYPE_SPECIAL, "Default share"),
            ("laser", 1, "printer"),
        ]);
        let pdu = response(2, 3, &stub);
        let got = parse_share_enum_stub(&response_stub(&pdu, 2).unwrap().unwrap()).unwrap();
        assert_eq!(got.status, 0);
        assert_eq!(got.total, 5);
        let names: Vec<_> = got.shares.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["DDRXT4", "IPC$", "comrade", "C$", "laser"]);
        assert_eq!(got.shares[0].remark, "external disk");
        let disks: Vec<_> = got.shares.iter().filter(|s| s.is_disk()).map(|s| s.name.as_str()).collect();
        assert_eq!(disks, ["DDRXT4", "comrade"]);
    }

    #[test]
    fn fragments_are_joined_and_a_missing_last_fragment_is_reported() {
        let stub = reply_stub(&[("a", 0, "x"), ("bb", 0, "yy")]);
        let (s1, s2) = stub.split_at(13);
        let mut two = response(7, PFC_FIRST_FRAG, s1);
        two.extend(response(7, PFC_LAST_FRAG, s2));
        let joined = response_stub(&two, 7).unwrap().unwrap();
        assert_eq!(joined, stub);
        assert_eq!(parse_share_enum_stub(&joined).unwrap().shares.len(), 2);
        assert_eq!(response_stub(&response(7, PFC_FIRST_FRAG, s1), 7).unwrap(), None);
        assert!(response_stub(&two, 8).is_err());
    }

    #[test]
    fn an_empty_list_and_a_fault_decode() {
        let mut w = NdrWriter { buf: Vec::new() };
        for v in [1, 1, 0x20000, 0, 0, 0, 0, 5] {
            w.u32(v);
        }
        let got = parse_share_enum_stub(&w.buf).unwrap();
        assert!(got.shares.is_empty());
        assert_eq!(got.status, 5);

        let mut fault = header(PTYPE_FAULT, 3, 32, 2);
        fault.extend_from_slice(&[0; 8]);
        fault.extend_from_slice(&0x1c01_0002u32.to_le_bytes());
        fault.extend_from_slice(&[0; 4]);
        let e = response_stub(&fault, 2).unwrap_err();
        assert!(format!("{e:?}").contains("1c010002"), "{e:?}");
    }

    #[test]
    fn a_page_request_carries_its_size_and_resume_handle() {
        let stub = share_enum_stub_page("ab", 2048, 7);
        let n = stub.len();
        assert_eq!(&stub[n - 12..n - 8], &2048u32.to_le_bytes());
        assert_eq!(&stub[n - 8..n - 4], &0x0002_0008u32.to_le_bytes());
        assert_eq!(&stub[n - 4..], &7u32.to_le_bytes());
        // The first page is the old request with another size.
        let first = share_enum_stub("ab");
        assert_eq!(&first[..n - 12], &stub[..n - 12]);
    }

    /// A reply stub with an explicit status and resume handle.
    fn page_stub(shares: &[(&str, u32, &str)], total: u32, resume: Option<u32>, status: u32) -> Vec<u8> {
        let mut v = reply_stub(shares);
        // reply_stub ends with: total, 0x00021000, resume 0, WERR_OK.
        v.truncate(v.len() - 16);
        let mut w = NdrWriter { buf: v };
        w.u32(total);
        match resume {
            Some(r) => {
                w.u32(0x0002_1000);
                w.u32(r);
            }
            None => w.u32(0),
        }
        w.u32(status);
        w.buf
    }

    #[test]
    fn the_resume_handle_is_read() {
        let got = parse_share_enum_stub(&page_stub(&[("a", 0, "")], 3, Some(1), WERR_MORE_DATA)).unwrap();
        assert_eq!(got.resume, Some(1));
        assert_eq!(got.status, WERR_MORE_DATA);
        let got = parse_share_enum_stub(&page_stub(&[("a", 0, "")], 1, None, 0)).unwrap();
        assert_eq!(got.resume, None);
    }

    /// A scripted srvsvc pipe: answers the bind, then serves `NetrShareEnum`
    /// from `pages(resume, max_out)`.
    struct FakePipe<F: FnMut(u32, u32) -> Result<Vec<u8>, PipeError>> {
        pages: F,
        reopens: u32,
        resumes: Vec<u32>,
        max_outs: Vec<u32>,
    }

    impl<F: FnMut(u32, u32) -> Result<Vec<u8>, PipeError>> PipeIo for FakePipe<F> {
        fn transceive(&mut self, pdu: Vec<u8>, max_out: u32) -> Result<Vec<u8>, PipeError> {
            self.max_outs.push(max_out);
            if pdu[2] == PTYPE_BIND {
                return Ok(bind_ack(0, NDR32_UUID));
            }
            let n = pdu.len();
            let resume = u32::from_le_bytes(pdu[n - 4..].try_into().unwrap());
            let pref = u32::from_le_bytes(pdu[n - 12..n - 8].try_into().unwrap());
            assert_eq!(pref, PAGE_PREF_MAX);
            let call_id = u32::from_le_bytes(pdu[12..16].try_into().unwrap());
            self.resumes.push(resume);
            let stub = (self.pages)(resume, max_out)?;
            Ok(fragmented(call_id, &stub))
        }
        fn reopen(&mut self) -> Result<(), FsError> {
            self.reopens += 1;
            Ok(())
        }
    }

    /// A response split the way a server sends it: fragments of at most
    /// `MAX_FRAG` bytes.
    fn fragmented(call_id: u32, stub: &[u8]) -> Vec<u8> {
        let chunk = MAX_FRAG as usize - HEADER_LEN - 8;
        let parts: Vec<&[u8]> = if stub.is_empty() { vec![stub] } else { stub.chunks(chunk).collect() };
        let mut out = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            let mut flags = 0;
            if i == 0 {
                flags |= PFC_FIRST_FRAG;
            }
            if i + 1 == parts.len() {
                flags |= PFC_LAST_FRAG;
            }
            out.extend(response(call_id, flags, part));
        }
        out
    }

    fn fake<F: FnMut(u32, u32) -> Result<Vec<u8>, PipeError>>(pages: F) -> FakePipe<F> {
        FakePipe { pages, reopens: 0, resumes: Vec::new(), max_outs: Vec::new() }
    }

    fn names(v: &[ShareInfo]) -> Vec<&str> {
        v.iter().map(|s| s.name.as_str()).collect()
    }

    #[test]
    fn pages_are_followed_through_the_resume_handle() {
        // Round-3 item 6: a server that pages (Windows honours the page size)
        // used to give only the first page, the rest silently dropped.
        let mut io = fake(|resume, _| {
            Ok(match resume {
                0 => page_stub(&[("a", 0, ""), ("b", 0, "")], 5, Some(2), WERR_MORE_DATA),
                2 => page_stub(&[("c", 0, ""), ("d", 0, "")], 5, Some(4), WERR_MORE_DATA),
                4 => page_stub(&[("e", 0, "")], 5, None, 0),
                r => panic!("unexpected resume {r}"),
            })
        });
        let got = enumerate_shares(&mut io, "srv").unwrap();
        assert_eq!(names(&got), ["a", "b", "c", "d", "e"]);
        assert_eq!(io.resumes, [0, 2, 4]);
        assert_eq!(io.reopens, 0);
    }

    #[test]
    fn an_overflowing_reply_is_asked_again_with_a_big_buffer() {
        // Samba ignores the page size: with many shares the single reply is
        // longer than 64 KiB and the transceive ends in BUFFER_OVERFLOW.
        let all: Vec<(String, u32, String)> =
            (0..900).map(|i| (format!("share{i:04}"), 0, format!("remark number {i}"))).collect();
        let refs: Vec<(&str, u32, &str)> = all.iter().map(|(n, t, r)| (n.as_str(), *t, r.as_str())).collect();
        let big = page_stub(&refs, 900, Some(0), 0);
        assert!(big.len() > TRANSCEIVE_MAX_OUT as usize, "the fixture must not fit 64 KiB");
        let wire_len = fragmented(2, &big).len() as u32;
        let mut io = fake(move |_, max_out| {
            if wire_len > max_out {
                Err(PipeError::Overflow)
            } else {
                Ok(big.clone())
            }
        });
        let got = enumerate_shares(&mut io, "srv").unwrap();
        assert_eq!(got.len(), 900);
        assert_eq!(got[899].name, "share0899");
        assert_eq!(io.reopens, 1, "the pipe with unread data is not reused");
        assert_eq!(io.max_outs, [TRANSCEIVE_MAX_OUT, TRANSCEIVE_MAX_OUT, TRANSCEIVE_BIG_OUT, TRANSCEIVE_BIG_OUT]);
    }

    #[test]
    fn a_reply_cut_before_its_last_fragment_is_asked_again() {
        // The other face of the same limit: fragments that stop before the
        // last one (no overflow status) also retry with the big buffer.
        let stub = reply_stub(&[("a", 0, "x"), ("bb", 0, "yy")]);
        struct Cut {
            stub: Vec<u8>,
            reopens: u32,
        }
        impl PipeIo for Cut {
            fn transceive(&mut self, pdu: Vec<u8>, max_out: u32) -> Result<Vec<u8>, PipeError> {
                if pdu[2] == PTYPE_BIND {
                    return Ok(bind_ack(0, NDR32_UUID));
                }
                let call_id = u32::from_le_bytes(pdu[12..16].try_into().unwrap());
                let (s1, s2) = self.stub.split_at(13);
                let mut out = response(call_id, PFC_FIRST_FRAG, s1);
                if max_out >= TRANSCEIVE_BIG_OUT {
                    out.extend(response(call_id, PFC_LAST_FRAG, s2));
                }
                Ok(out)
            }
            fn reopen(&mut self) -> Result<(), FsError> {
                self.reopens += 1;
                Ok(())
            }
        }
        let mut io = Cut { stub, reopens: 0 };
        let got = enumerate_shares(&mut io, "srv").unwrap();
        assert_eq!(names(&got), ["a", "bb"]);
        assert_eq!(io.reopens, 1);
    }

    fn assert_incomplete(r: Result<Vec<ShareInfo>, FsError>) {
        let e = r.expect_err("a partial share list must be an error");
        assert!(matches!(e.kind, FsErrorKind::Protocol(_)), "{e:?}");
        assert!(format!("{e:?}").contains("incomplete"), "{e:?}");
    }

    #[test]
    fn a_server_that_never_moves_on_cannot_loop_us() {
        // MORE_DATA with the same handle forever: stop at once.  Review fix:
        // an ERROR saying the list is incomplete, never the partial list.
        let mut io = fake(|_, _| Ok(page_stub(&[("a", 0, "")], 9, Some(0), WERR_MORE_DATA)));
        assert_incomplete(enumerate_shares(&mut io, "srv"));
        assert_eq!(io.resumes.len(), 1);
        // MORE_DATA without any resume handle, after a good page.
        let mut io = fake(|resume, _| {
            Ok(match resume {
                0 => page_stub(&[("a", 0, "")], 9, Some(1), WERR_MORE_DATA),
                _ => page_stub(&[("b", 0, "")], 9, None, WERR_MORE_DATA),
            })
        });
        assert_incomplete(enumerate_shares(&mut io, "srv"));
        assert_eq!(io.resumes, [0, 1]);
        // MORE_DATA with an empty page.
        let mut io = fake(|_, _| Ok(page_stub(&[], 9, Some(5), WERR_MORE_DATA)));
        assert_incomplete(enumerate_shares(&mut io, "srv"));
        // Still too long with the big buffer: a typed error, not a hang.
        let mut io = fake(|_, _| Err(PipeError::Overflow));
        let e = enumerate_shares(&mut io, "srv").unwrap_err();
        assert!(format!("{e:?}").contains("longer than 1 MiB"), "{e:?}");
        assert_eq!(io.reopens, 1);
    }

    #[test]
    fn the_page_cap_is_an_error_not_a_partial_list() {
        // A server that keeps paging with fresh handles past MAX_PAGES.
        let mut io = fake(|resume, _| {
            let name = format!("s{resume}");
            Ok(page_stub(&[(name.as_str(), 0, "")], u32::MAX, Some(resume + 1), WERR_MORE_DATA))
        });
        assert_incomplete(enumerate_shares(&mut io, "srv"));
        assert_eq!(io.resumes.len(), MAX_PAGES);
    }

    #[test]
    fn access_denied_and_other_errors_stay_typed() {
        let mut io = fake(|_, _| Ok(page_stub(&[], 0, None, WERR_ACCESS_DENIED)));
        assert_eq!(enumerate_shares(&mut io, "srv").unwrap_err().kind, FsErrorKind::AccessDenied);
        let mut io = fake(|_, _| Err(PipeError::Other(FsError::new(FsErrorKind::Timeout))));
        assert_eq!(enumerate_shares(&mut io, "srv").unwrap_err().kind, FsErrorKind::Timeout);
    }

    #[test]
    fn hostile_counts_and_strings_are_refused_not_allocated() {
        let mut w = NdrWriter { buf: Vec::new() };
        for v in [1, 1, 0x20000, 0xFFFF_FFF0, 0x20004, 0xFFFF_FFF0] {
            w.u32(v);
        }
        assert!(parse_share_enum_stub(&w.buf).is_err());
        let mut w = NdrWriter { buf: Vec::new() };
        for v in [1, 1, 0x20000, 1, 0x20004, 1, 0x20008, 0, 0, 0x7FFF_FFFF, 0, 0x7FFF_FFFF] {
            w.u32(v);
        }
        assert!(parse_share_enum_stub(&w.buf).is_err());
    }
}
