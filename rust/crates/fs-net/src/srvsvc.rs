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
    w.u32(0xFFFF_FFFF);
    // [in, out, unique] DWORD* ResumeHandle
    w.u32(0x0002_0008);
    w.u32(0);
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
    if r.u32()? != 0 {
        let _resume = r.u32()?;
    }
    let status = r.u32()?;
    Ok(ShareEnumReply { shares, total, status })
}

// ---------------------------------------------------------------------------
// Transport

/// WERROR `ERROR_ACCESS_DENIED`.
const WERR_ACCESS_DENIED: u32 = 5;
/// WERROR `ERROR_MORE_DATA`: a partial list (still usable).
const WERR_MORE_DATA: u32 = 234;
/// Output buffer for one transceive: several fragments fit.
const TRANSCEIVE_MAX_OUT: u32 = 64 * 1024;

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
    let result = (|| {
        client
            .ipc_connect(host, username, password.to_string())
            .map_err(crate::smb::map_err)?;
        let pipe = client.open_pipe(host, "srvsvc").map_err(crate::smb::map_err)?;
        let transceive = |pdu: Vec<u8>| -> Result<Vec<u8>, FsError> {
            let res = pipe
                .fsctl_with_options(PipeTransceiveRequest::from(IoctlBuffer::from(pdu)), TRANSCEIVE_MAX_OUT)
                .map_err(crate::smb::map_err)?;
            let bytes: &Vec<u8> = &res;
            Ok(bytes.clone())
        };
        let ack = transceive(bind_pdu(1))?;
        parse_bind_ack(&ack)?;
        let reply = transceive(request_pdu(2, OPNUM_NETR_SHARE_ENUM, &share_enum_stub(host)))?;
        let stub = response_stub(&reply, 2)?.ok_or_else(|| {
            proto("the share list is longer than one reply; type the share name")
        })?;
        let parsed = parse_share_enum_stub(&stub)?;
        let _ = pipe.close();
        match parsed.status {
            0 | WERR_MORE_DATA => Ok(parsed.shares),
            WERR_ACCESS_DENIED => Err(FsError::with_message(
                FsErrorKind::AccessDenied,
                "the server refused to list shares",
            )),
            s => Err(proto(format!("NetrShareEnum failed: WERROR {s}"))),
        }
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
