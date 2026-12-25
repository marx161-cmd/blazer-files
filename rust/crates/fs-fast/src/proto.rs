//! The knock packets: KDE Connect's `NetworkPacket` shape (`id`, `type`,
//! `body`, `payloadSize`, `payloadTransferInfo`), one JSON object per line,
//! read with a bounded line reader (kdeconnect-android `NetworkPacket.kt`,
//! `helpers/BoundedLineReader.kt`; kdeconnect-kde `core/networkpacket.cpp`).
//! Only the types below exist.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

/// Phone -> desktop: "take this file".
pub const SEND: &str = "blazer.fast.send";
/// Phone -> desktop: "give me this file".
pub const FETCH: &str = "blazer.fast.fetch";
/// Desktop -> phone: yes (with the desktop's certificate fingerprint).
pub const ACCEPT: &str = "blazer.fast.accept";
/// Desktop -> phone: no, with a reason; the phone then uses SFTP.
pub const REFUSE: &str = "blazer.fast.refuse";

/// Longest knock line accepted (KDE: 512 KiB for an identity packet; a knock
/// is a path and a few fields).
pub const MAX_LINE: usize = 64 * 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TransferInfo {
    pub port: u16,
    /// Direct (home network) addresses of the door; the Tailscale address is
    /// the one the knock already uses.
    #[serde(default)]
    pub addrs: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Body {
    #[serde(rename = "protocolVersion")]
    pub protocol_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    /// SHA-256 (hex) of the sender's one-transfer certificate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fp: Option<String>,
    /// The one-time secret (hex, 32 bytes) the connecting side proves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// "auto" (direct first, then Tailscale) or "tailscale" (Tailscale only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    /// The account the desktop side runs as.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Refusal reason: not_found, access_denied, exists, is_dir, not_dir,
    /// no_space, bad_request, busy, io.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Packet {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub body: Body,
    #[serde(rename = "payloadSize", default, skip_serializing_if = "Option::is_none")]
    pub payload_size: Option<u64>,
    #[serde(rename = "payloadTransferInfo", default, skip_serializing_if = "Option::is_none")]
    pub transfer: Option<TransferInfo>,
}

impl Packet {
    pub fn new(kind: &str, body: Body) -> Packet {
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        Packet { id, kind: kind.to_string(), body: Body { protocol_version: crate::PROTOCOL_VERSION, ..body }, payload_size: None, transfer: None }
    }

    pub fn refuse(error: &str, message: impl Into<String>) -> Packet {
        Packet::new(
            REFUSE,
            Body { error: Some(error.to_string()), message: Some(message.into()), ..Body::default() },
        )
    }

    /// Serialise as one line (KDE: `serialize()` ends with `\n`).
    pub fn write_to(&self, w: &mut dyn Write) -> io::Result<()> {
        let mut line = serde_json::to_vec(self).map_err(io::Error::other)?;
        line.push(b'\n');
        w.write_all(&line)?;
        w.flush()
    }

    /// Read one bounded line and parse it.
    pub fn read_from(r: &mut dyn Read) -> io::Result<Packet> {
        let line = read_line_bounded(r, MAX_LINE)?;
        serde_json::from_slice(&line).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }
}

/// kdeconnect-android `readLineBounded`: byte by byte up to `\n`, refusing a
/// line longer than `max`.  (Byte reads are fine for a knock: one line.)
pub fn read_line_bounded(r: &mut dyn Read, max: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(512);
    let mut b = [0u8; 1];
    loop {
        match r.read(&mut b) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "stream closed")),
            Ok(_) => {
                if b[0] == b'\n' {
                    return Ok(out);
                }
                out.push(b[0]);
                if out.len() > max {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packet_round_trips_as_one_line_in_kde_shape() {
        let mut p = Packet::new(SEND, Body { path: Some("/home/x/a b".into()), size: Some(7), ..Body::default() });
        p.payload_size = Some(7);
        p.transfer = Some(TransferInfo { port: 1739, addrs: vec!["192.168.0.2".into()] });
        let mut buf = Vec::new();
        p.write_to(&mut buf).unwrap();
        assert_eq!(buf.iter().filter(|b| **b == b'\n').count(), 1);
        let text = String::from_utf8(buf.clone()).unwrap();
        assert!(text.contains("\"type\":\"blazer.fast.send\""));
        assert!(text.contains("\"payloadTransferInfo\":{\"port\":1739"));
        assert!(text.contains("\"protocolVersion\":1"));
        let back = Packet::read_from(&mut &buf[..]).unwrap();
        assert_eq!(back, p);
    }

    #[test]
    fn an_endless_line_is_refused() {
        let junk = vec![b'x'; MAX_LINE + 10];
        let e = Packet::read_from(&mut &junk[..]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    }
}
