//! The encrypted data connection: TLS 1.3 (rustls + ring), both certificates
//! pinned.
//!
//! Like KDE Connect's `SslHelper` / `configureSslSocket` (kdeconnect-android
//! `helpers/security/SslHelper.kt`, kdeconnect-kde
//! `core/backends/lan/lanlinkprovider.cpp`): each side has a self-signed
//! certificate, the server requires a client certificate, and each side only
//! accepts the one certificate it expects.  KDE stores one certificate per
//! device and remembers the peer's at pairing; here both are made fresh for
//! one transfer and their SHA-256 travels in the knock (over Tailscale).
//!
//! [`Tls`] drives the rustls connection over a blocking socket with short
//! read / write timeouts so a cancel, the caller's deadline or a stall is
//! seen within ~250 ms even while the other side is silent.

use std::io::{self, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fs_backend::CancelToken;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};

/// The text a cancelled data-connection call returns (the same marker the
/// SFTP handles use, so `fs_backend`'s stream error mapping sees a cancel).
pub const CANCEL_MARKER: &str = "blazer-cancelled";

pub fn cancelled() -> io::Error {
    io::Error::other(CANCEL_MARKER)
}

pub fn is_cancelled(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::Other && e.to_string() == CANCEL_MARKER
}

/// One certificate + key, made for one transfer.
pub struct Identity {
    pub cert: CertificateDer<'static>,
    key: Vec<u8>,
    /// SHA-256 of the certificate DER, hex (KDE: `getCertificateHash`).
    pub fp: String,
}

impl Identity {
    pub fn fresh() -> io::Result<Identity> {
        let ck = rcgen::generate_simple_self_signed(vec!["blazer-fast".to_string()])
            .map_err(|e| io::Error::other(format!("certificate: {e}")))?;
        let cert = ck.cert.der().clone();
        let fp = fingerprint(&cert);
        Ok(Identity { cert, key: ck.signing_key.serialize_der(), fp })
    }

    fn key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone()))
    }
}

/// SHA-256 of a certificate, hex.
pub fn fingerprint(cert: &CertificateDer<'_>) -> String {
    crate::hex(ring::digest::digest(&ring::digest::SHA256, cert.as_ref()).as_ref())
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

#[derive(Debug)]
struct Pinned {
    fp: String,
    provider: Arc<CryptoProvider>,
}

impl Pinned {
    fn check(&self, end_entity: &CertificateDer<'_>, intermediates: &[CertificateDer<'_>]) -> Result<(), rustls::Error> {
        let got = fingerprint(end_entity);
        if intermediates.is_empty() && crate::constant_time_eq(got.as_bytes(), self.fp.as_bytes()) {
            Ok(())
        } else {
            Err(rustls::Error::InvalidCertificate(rustls::CertificateError::ApplicationVerificationFailure))
        }
    }

    fn tls13(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        self.check(end_entity, intermediates).map(|()| ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 is not used".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls13(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }
}

impl ClientCertVerifier for Pinned {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        self.check(end_entity, intermediates).map(|()| ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 is not used".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.tls13(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes()
    }
}

/// Client side (the connecting, receiving side) of one data connection.
pub fn client_config(me: &Identity, peer_fp: &str) -> io::Result<Arc<rustls::ClientConfig>> {
    let p = provider();
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::clone(&p))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned { fp: peer_fp.to_ascii_lowercase(), provider: p }))
        .with_client_auth_cert(vec![me.cert.clone()], me.key())
        .map_err(io::Error::other)?;
    Ok(Arc::new(cfg))
}

/// Server side (the door, the sending side) of one data connection.
pub fn server_config(me: &Identity, peer_fp: &str) -> io::Result<Arc<rustls::ServerConfig>> {
    let p = provider();
    let cfg = rustls::ServerConfig::builder_with_provider(Arc::clone(&p))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .with_client_cert_verifier(Arc::new(Pinned { fp: peer_fp.to_ascii_lowercase(), provider: p }))
        .with_single_cert(vec![me.cert.clone()], me.key())
        .map_err(io::Error::other)?;
    Ok(Arc::new(cfg))
}

/// What may end a blocked call: a cancel, a deadline, a stall.
#[derive(Clone)]
pub struct Ctl {
    pub cancel: Option<CancelToken>,
    pub deadline: Option<Instant>,
    pub stall: Duration,
}

impl Ctl {
    pub fn new(stall: Duration) -> Ctl {
        Ctl { cancel: None, deadline: None, stall }
    }

    pub fn check(&self, last_progress: Instant) -> io::Result<()> {
        if self.cancel.as_ref().is_some_and(|c| c.is_cancelled()) {
            return Err(cancelled());
        }
        if self.deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "deadline passed"));
        }
        if last_progress.elapsed() >= self.stall {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "no data moved: stalled"));
        }
        Ok(())
    }
}

fn would_block(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted)
}

/// Socket poll step: blocked calls wake up this often to look at [`Ctl`].
pub const POLL: Duration = Duration::from_millis(250);

/// One TLS connection over a blocking socket with short timeouts.
pub struct Tls {
    rd: BufReader<TcpStream>,
    conn: rustls::Connection,
    eof: bool,
}

impl Tls {
    fn new(sock: TcpStream, conn: rustls::Connection) -> io::Result<Tls> {
        sock.set_read_timeout(Some(POLL))?;
        sock.set_write_timeout(Some(POLL))?;
        let mut conn = conn;
        // Room for a few 1 MiB plaintext writes in flight.
        conn.set_buffer_limit(Some(4 * crate::CHUNK));
        Ok(Tls { rd: BufReader::with_capacity(256 * 1024, sock), conn, eof: false })
    }

    pub fn server(sock: TcpStream, cfg: Arc<rustls::ServerConfig>) -> io::Result<Tls> {
        let conn = rustls::ServerConnection::new(cfg).map_err(io::Error::other)?;
        Tls::new(sock, rustls::Connection::Server(conn))
    }

    pub fn client(sock: TcpStream, cfg: Arc<rustls::ClientConfig>) -> io::Result<Tls> {
        let name = ServerName::try_from("blazer-fast").map_err(io::Error::other)?;
        let conn = rustls::ClientConnection::new(cfg, name).map_err(io::Error::other)?;
        Tls::new(sock, rustls::Connection::Client(conn))
    }

    pub fn socket(&self) -> &TcpStream {
        self.rd.get_ref()
    }

    /// Push every pending TLS byte to the socket.
    fn flush_tls(&mut self, ctl: &Ctl) -> io::Result<()> {
        let mut last = Instant::now();
        while self.conn.wants_write() {
            let mut w: &TcpStream = self.rd.get_ref();
            match self.conn.write_tls(&mut w) {
                Ok(0) => return Err(io::Error::new(io::ErrorKind::WriteZero, "connection closed")),
                Ok(_) => last = Instant::now(),
                Err(e) if would_block(&e) => ctl.check(last)?,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Read more TLS bytes and process them.  `Ok(false)` = the socket is at EOF.
    fn pull(&mut self, ctl: &Ctl, last: &mut Instant) -> io::Result<bool> {
        if self.eof {
            return Ok(false);
        }
        match self.conn.read_tls(&mut self.rd) {
            Ok(0) => {
                self.eof = true;
                self.process()?;
                Ok(false)
            }
            Ok(_) => {
                *last = Instant::now();
                self.process()?;
                Ok(true)
            }
            Err(e) if would_block(&e) => {
                ctl.check(*last)?;
                Ok(true)
            }
            Err(e) => Err(e),
        }
    }

    fn process(&mut self) -> io::Result<()> {
        if let Err(e) = self.conn.process_new_packets() {
            // Send the alert, if we can, then fail.
            let mut w: &TcpStream = self.rd.get_ref();
            let _ = self.conn.write_tls(&mut w);
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("TLS: {e}")));
        }
        Ok(())
    }

    /// Complete the handshake (both certificates checked by then).
    pub fn handshake(&mut self, ctl: &Ctl) -> io::Result<()> {
        let mut last = Instant::now();
        while self.conn.is_handshaking() {
            self.flush_tls(ctl)?;
            if !self.conn.is_handshaking() {
                break;
            }
            if self.conn.wants_read() && !self.pull(ctl, &mut last)? {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "closed during the TLS handshake"));
            }
        }
        self.flush_tls(ctl)
    }

    /// Encrypt and send all of `data`.
    pub fn write_all(&mut self, mut data: &[u8], ctl: &Ctl) -> io::Result<()> {
        while !data.is_empty() {
            let n = self.conn.writer().write(data)?;
            data = &data[n..];
            if n == 0 || self.conn.wants_write() {
                self.flush_tls(ctl)?;
            }
        }
        self.flush_tls(ctl)
    }

    /// Up to `buf.len()` plaintext bytes; `Ok(0)` = the peer closed cleanly.
    pub fn read_some(&mut self, buf: &mut [u8], ctl: &Ctl) -> io::Result<usize> {
        let mut last = Instant::now();
        loop {
            match self.conn.reader().read(buf) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
            if !self.pull(ctl, &mut last)? {
                // EOF: the reader now says clean close (0) or UnexpectedEof.
                return match self.conn.reader().read(buf) {
                    Ok(n) => Ok(n),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed"))
                    }
                    Err(e) => Err(e),
                };
            }
            if self.conn.wants_write() {
                self.flush_tls(ctl)?;
            }
        }
    }

    pub fn read_exact(&mut self, mut buf: &mut [u8], ctl: &Ctl) -> io::Result<()> {
        while !buf.is_empty() {
            let n = self.read_some(buf, ctl)?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed early"));
            }
            buf = &mut buf[n..];
        }
        Ok(())
    }

    /// One bounded `\n` line.
    pub fn read_line(&mut self, max: usize, ctl: &Ctl) -> io::Result<String> {
        let mut out = Vec::new();
        let mut b = [0u8; 1];
        loop {
            self.read_exact(&mut b, ctl)?;
            if b[0] == b'\n' {
                return String::from_utf8(out).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e));
            }
            out.push(b[0]);
            if out.len() > max {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
            }
        }
    }

    /// Clean end: close_notify, then the socket's write half.
    pub fn close(mut self, ctl: &Ctl) {
        self.conn.send_close_notify();
        let _ = self.flush_tls(ctl);
        let _ = self.rd.get_ref().shutdown(Shutdown::Write);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn pair(server_fp_seen_by_client: Option<String>, client_fp_seen_by_server: Option<String>) -> (io::Result<()>, io::Result<()>) {
        let a = Identity::fresh().unwrap();
        let b = Identity::fresh().unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let scfg = server_config(&a, &client_fp_seen_by_server.unwrap_or(b.fp.clone())).unwrap();
        let ccfg = client_config(&b, &server_fp_seen_by_client.unwrap_or(a.fp.clone())).unwrap();
        let t = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            let mut tls = Tls::server(s, scfg)?;
            let ctl = Ctl::new(Duration::from_secs(5));
            tls.handshake(&ctl)?;
            let mut buf = [0u8; 5];
            tls.read_exact(&mut buf, &ctl)?;
            assert_eq!(&buf, b"hello");
            tls.write_all(b"world", &ctl)?;
            tls.close(&ctl);
            Ok(())
        });
        let c = (|| {
            let s = TcpStream::connect(addr)?;
            let mut tls = Tls::client(s, ccfg)?;
            let ctl = Ctl::new(Duration::from_secs(5));
            tls.handshake(&ctl)?;
            tls.write_all(b"hello", &ctl)?;
            let mut buf = [0u8; 5];
            tls.read_exact(&mut buf, &ctl)?;
            assert_eq!(&buf, b"world");
            let mut rest = [0u8; 1];
            assert_eq!(tls.read_some(&mut rest, &ctl)?, 0, "clean close");
            Ok(())
        })();
        (c, t.join().unwrap())
    }

    #[test]
    fn pinned_both_ways_talks() {
        let (c, s) = pair(None, None);
        c.unwrap();
        s.unwrap();
    }

    #[test]
    fn a_wrong_server_certificate_is_refused_by_the_client() {
        let other = Identity::fresh().unwrap();
        let (c, s) = pair(Some(other.fp), None);
        assert!(c.is_err());
        assert!(s.is_err());
    }

    #[test]
    fn a_wrong_client_certificate_is_refused_by_the_server() {
        let other = Identity::fresh().unwrap();
        let (c, s) = pair(None, Some(other.fp));
        assert!(s.is_err());
        assert!(c.is_err());
    }
}
