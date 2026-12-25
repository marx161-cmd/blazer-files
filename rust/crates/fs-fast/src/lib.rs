//! `fs-fast`: file content between Blazer Files on the phone and a desktop,
//! fast and encrypted.  The SAME code runs on both ends: inside the app's Rust
//! core (the knocking side, [`client`]) and as `blazer-fastd` on the desktop
//! (the listening side, [`server`]).
//!
//! The sequence for one file (owner's design, 2026-12-25; plumbing after KDE
//! Connect's LAN backend):
//!
//! 1. **Knock** over Tailscale: a small control connection to the peer's
//!    Tailscale address ([`KNOCK_PORT`]).  The listener answers knocks only on
//!    its Tailscale interface and only from Tailscale addresses, which is what
//!    proves who asks.  The knock says what is wanted (send / fetch, absolute
//!    path, size, offset), carries a fresh one-time secret and the SHA-256 of a
//!    certificate made for this one transfer, and (for a send) where the data
//!    door is.  The answer carries the other side's certificate SHA-256 (and,
//!    for a fetch, its door).
//! 2. **The sending side opens a door**: a listening socket on a free port, open
//!    for [`DOOR_OPEN_FOR`], for one authenticated connection (KDE's
//!    `sendPayload`: `ServerSocket` + `setSoTimeout(10 * 1000)` + one `accept`).
//! 3. **The receiving side connects straight to it** on the home network; if
//!    no direct address answers within [`DIRECT_CONNECT_TIMEOUT`] (away from
//!    home) it connects to the same door over the Tailscale address instead.
//! 4. **The data connection is TLS 1.3**, both certificates pinned to the
//!    fingerprints from the knock (KDE's `SslHelper` pins a stored device
//!    certificate; here each certificate lives for one transfer), and the
//!    receiving side then proves the one-time secret.  Wrong or missing =
//!    refused and logged; the door stays open for the right peer until it
//!    times out.
//! 5. **Bytes streamed straight through** in 1 MiB writes, no per-chunk
//!    request / answer, then a BLAKE3 of the content; the receiver checks
//!    length and BLAKE3, publishes (temp file + rename on the desktop) and
//!    answers `OK`.  Then the door is gone.
//!
//! What is taken from KDE Connect (GPL-2.0-only OR GPL-3.0-only, used here
//! under GPL-3.0; Blazer Files is GPL-3.0-only):
//! - the packet shape (`id` / `type` / `body` / `payloadSize` /
//!   `payloadTransferInfo.port`, one JSON object per line, bounded line read):
//!   kdeconnect-android `NetworkPacket.kt`, `helpers/BoundedLineReader.kt`;
//!   kdeconnect-kde `core/networkpacket.cpp`;
//! - the payload door (free port, 10 s accept window, one connection, the
//!   sender is the TLS server and the receiver the TLS client): kdeconnect-
//!   android `backends/lan/LanLink.java` (`sendPacket`, `sendPayload`,
//!   `receivedNetworkPacket`), `LanLinkProvider.java`
//!   (`openServerSocketOnFreePort`); kdeconnect-kde `core/backends/lan/
//!   compositeuploadjob.cpp` (`startListening`, `newConnection`),
//!   `uploadjob.cpp`, `landevicelink.cpp`;
//! - pinned certificates on both ends, client certificate required:
//!   kdeconnect-android `helpers/security/SslHelper.kt`
//!   (`configureSslSocket`, `getCertificateHash`); kdeconnect-kde
//!   `core/backends/lan/lanlinkprovider.cpp` (`configureSslSocket`);
//! - the TCP keepalive numbers (30 s idle, 10 s interval, 3 probes, 60 s user
//!   timeout): kdeconnect-kde `lanlinkprovider.cpp` (`enableKeepAlive`);
//! - the constant-time secret comparison: kdeconnect-android
//!   `helpers/security/ConstantTimeCompare.kt`.
//!
//! Copyright of the KDE parts: Albert Vaca Cintora, Vineet Garg, Erik Duisters
//! and the KDE Connect contributors (SPDX headers of the files named above).
//!
//! Only as much of KDE's greeting as is implemented here is spoken; this does
//! not talk to real KDE Connect devices (no identity packet, no pairing, no
//! UDP discovery).

pub mod client;
pub mod data;
pub mod log;
pub mod net;
pub mod proto;
pub mod server;
pub mod tls;

use std::time::Duration;

/// The listener's knock port (Tailscale interface only).  KDE Connect uses
/// 1714-1764; this is the next one, so it never collides with a running KDE
/// Connect daemon.
pub const KNOCK_PORT: u16 = 1765;
/// How long a door stays open for its one connection (KDE: 10 s).
pub const DOOR_OPEN_FOR: Duration = Duration::from_secs(10);
/// How long the receiving side tries the direct (home network) addresses
/// before it uses the Tailscale address.
pub const DIRECT_CONNECT_TIMEOUT: Duration = Duration::from_millis(1500);
/// TCP connect timeout for the Tailscale route of the data connection.
pub const TAILSCALE_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// TCP connect timeout for the knock.  A peer without a listener answers at
/// once (refused); one that is off-line does not answer at all.
pub const KNOCK_CONNECT_TIMEOUT: Duration = Duration::from_millis(1500);
/// The answer to a knock must arrive within this.
pub const KNOCK_REPLY_TIMEOUT: Duration = Duration::from_secs(8);
/// TLS handshake + secret on one door connection.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// No byte moved for this long = the transfer failed (`Timeout`).
pub const STALL_TIMEOUT: Duration = Duration::from_secs(30);
/// The receiver's final `OK` (after fsync + rename of a big file) may take
/// this long.
pub const FINAL_ANSWER_TIMEOUT: Duration = Duration::from_secs(120);
/// One write / read on the data connection.
pub const CHUNK: usize = 1 << 20;
/// Version of this protocol, in every knock and answer.
pub const PROTOCOL_VERSION: u32 = 1;

/// Is `ip` a Tailscale address (100.64.0.0/10 or fd7a:115c:a1e0::/48)?
pub fn is_tailscale(ip: &std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 100 && (o[1] & 0xc0) == 64
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_tailscale(&std::net::IpAddr::V4(v4));
            }
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

/// "tailscale" or "direct", for the log line.
pub fn route_of(ip: &std::net::IpAddr) -> &'static str {
    if is_tailscale(ip) {
        "tailscale"
    } else {
        "direct"
    }
}

/// Constant-time comparison (kdeconnect-android
/// `helpers/security/ConstantTimeCompare.kt`, `constantTimeCompare`).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut r = 0u8;
    for (x, y) in a.iter().zip(b) {
        r |= x ^ y;
    }
    r == 0
}

/// Hex of bytes (lower case).
pub fn hex(b: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push(D[(x >> 4) as usize] as char);
        s.push(D[(x & 15) as usize] as char);
    }
    s
}

/// Bytes of a hex string; `None` on anything that is not exactly hex.
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    let v = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    s.as_bytes().chunks(2).map(|p| Some(v(p[0])? << 4 | v(p[1])?)).collect()
}

/// `n` random bytes from the system's generator.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    use ring::rand::SecureRandom;
    let mut b = [0u8; N];
    ring::rand::SystemRandom::new().fill(&mut b).expect("system random generator");
    b
}

/// The line logged once per transfer, on both ends.
pub fn transfer_line(
    role: &str,
    path: &str,
    route: &str,
    bytes: u64,
    secs: f64,
    result: &str,
) -> String {
    let rate = if secs > 0.0 { bytes as f64 / secs / 1e6 } else { 0.0 };
    format!("{role} path={path} route={route} bytes={bytes} secs={secs:.2} MB/s={rate:.1} result={result}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tailscale_ranges() {
        for a in ["100.64.0.1", "100.108.8.60", "100.127.255.255", "fd7a:115c:a1e0::9301:83c", "::ffff:100.69.13.12"] {
            assert!(is_tailscale(&a.parse().unwrap()), "{a}");
        }
        for a in ["100.63.255.255", "100.128.0.0", "192.168.0.209", "127.0.0.1", "fd7a:115c:a1e1::1", "::1"] {
            assert!(!is_tailscale(&a.parse().unwrap()), "{a}");
        }
    }

    #[test]
    fn hex_round_trip_and_compare() {
        let b = random_bytes::<32>();
        assert_eq!(unhex(&hex(&b)).unwrap(), b);
        assert!(unhex("abc").is_none());
        assert!(unhex("zz").is_none());
        assert!(constant_time_eq(&b, &b));
        let mut c = b;
        c[31] ^= 1;
        assert!(!constant_time_eq(&b, &c));
        assert!(!constant_time_eq(&b, &b[..31]));
    }
}
