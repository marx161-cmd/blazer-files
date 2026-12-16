//! The Immich REST calls this backend needs (server 2.x), over plain HTTP/1.1
//! (`ureq`, no TLS: the server lives inside the tailnet).
//!
//! The place secret is either an **API key** (sent as `x-api-key`) or a
//! **session token** of a logged-in Immich app (sent as
//! `x-immich-user-token`; it stops working when that app logs out).  Which one
//! it is gets settled by the first authenticated call: a 401 with the key
//! header is retried once with the session header, and the answer is kept
//! for this client.  The secret never appears in an error text: a failed call
//! reports the method, the endpoint path and the status only.

use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use fs_types::{FsError, FsErrorKind};
use serde_json::{json, Value};

/// Largest JSON reply read into memory (one page of 1000 assets is ~1 MB).
const JSON_LIMIT: u64 = 64 * 1024 * 1024;
/// Largest thumbnail read into memory.
const THUMB_LIMIT: u64 = 16 * 1024 * 1024;
/// Assets per search page.
pub const PAGE: u32 = 1000;

pub struct Api {
    base: String,
    key: String,
    agent: ureq::Agent,
    /// [`AUTH_UNKNOWN`], [`AUTH_KEY`] or [`AUTH_SESSION`].
    auth: AtomicU8,
}

/// Not settled yet: the key header is tried first.
pub const AUTH_UNKNOWN: u8 = 0;
/// The secret is an API key (`x-api-key`).
pub const AUTH_KEY: u8 = 1;
/// The secret is a session token (`x-immich-user-token`).
pub const AUTH_SESSION: u8 = 2;

type Reply = Result<ureq::http::Response<ureq::Body>, ureq::Error>;

impl std::fmt::Debug for Api {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Api").field("base", &self.base).field("key", &"<redacted>").finish()
    }
}

/// What the server answered for one upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uploaded {
    pub id: String,
    /// The server already had these bytes (by checksum); nothing was stored.
    pub duplicate: bool,
}

fn map_ureq(e: ureq::Error, what: &str) -> FsError {
    let kind = match &e {
        ureq::Error::Timeout(_) => FsErrorKind::Timeout,
        ureq::Error::Io(io) => match io.kind() {
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => FsErrorKind::Timeout,
            _ => FsErrorKind::Disconnected,
        },
        ureq::Error::ConnectionFailed | ureq::Error::HostNotFound => FsErrorKind::Disconnected,
        _ => FsErrorKind::Protocol("http".into()),
    };
    FsError::with_message(kind, format!("Immich {what}: {e}"))
}

/// A status the server sent, as a typed error.
pub fn status_error(status: u16, what: &str, body: &str) -> FsError {
    let kind = match status {
        401 => FsErrorKind::AuthFailed,
        403 => FsErrorKind::AccessDenied,
        404 => FsErrorKind::NotFound,
        400 | 409 | 422 => FsErrorKind::Protocol(format!("http {status}")),
        _ => FsErrorKind::Protocol(format!("http {status}")),
    };
    // The server's own message is short and never echoes the key.
    let detail = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("message").map(|m| m.to_string()))
        .unwrap_or_default();
    let detail = detail.trim_matches('"');
    let msg = if detail.is_empty() {
        format!("Immich {what}: HTTP {status}")
    } else {
        format!("Immich {what}: HTTP {status} ({detail})")
    };
    FsError::with_message(kind, msg)
}

impl Api {
    pub fn new(host: &str, port: u16, key: String, connect_timeout: Duration, op_timeout: Duration) -> Api {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(connect_timeout))
            .timeout_send_request(Some(op_timeout))
            .timeout_recv_response(Some(op_timeout))
            // Streams (originals, uploads) have no total limit, but a stalled
            // link fails after one op timeout without progress.
            .timeout_per_read(Some(op_timeout))
            .timeout_per_write(Some(op_timeout))
            .max_idle_connections_per_host(4)
            .max_idle_age(Duration::from_secs(4))
            .user_agent("blazer-files")
            .build();
        Api { base: format!("http://{host}:{port}/api"), key, agent: config.into(), auth: AtomicU8::new(AUTH_UNKNOWN) }
    }

    /// How the secret is sent, as far as it is known.
    pub fn auth_mode(&self) -> u8 {
        self.auth.load(Ordering::Relaxed)
    }

    /// The header the secret goes in for `mode`.
    fn header_for(mode: u8) -> &'static str {
        if mode == AUTH_SESSION { "x-immich-user-token" } else { "x-api-key" }
    }

    /// Send one request (built by `make` with the auth header name) and settle
    /// the auth mode on the way: while it is unknown, a 401 with the key
    /// header is retried once with the session header.  Only for requests
    /// that can be sent twice (no streamed body).
    fn authed(&self, make: impl Fn(&'static str) -> Reply) -> Reply {
        let mode = self.auth.load(Ordering::Relaxed);
        let first = make(Self::header_for(mode));
        if mode != AUTH_UNKNOWN {
            return first;
        }
        match &first {
            Ok(r) if r.status().as_u16() == 401 => {
                let second = make(Self::header_for(AUTH_SESSION));
                if matches!(&second, Ok(r) if (200..300).contains(&r.status().as_u16())) {
                    self.auth.store(AUTH_SESSION, Ordering::Relaxed);
                }
                second
            }
            // A success with the key header settles nothing: the endpoint
            // may not need a secret at all (`/server/version`).
            _ => first,
        }
    }

    /// Settle the auth mode before a request that cannot be repeated (an
    /// upload): one cheap authenticated read.
    fn settle_auth(&self) -> Result<(), FsError> {
        if self.auth.load(Ordering::Relaxed) == AUTH_UNKNOWN {
            // `/users/me` needs a secret: a success here without the retry
            // means the key header is right.
            self.get_json("/users/me")?;
            let _ = self.auth.compare_exchange(AUTH_UNKNOWN, AUTH_KEY, Ordering::Relaxed, Ordering::Relaxed);
        }
        Ok(())
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    fn finish_json(&self, resp: Result<ureq::http::Response<ureq::Body>, ureq::Error>, what: &str) -> Result<Value, FsError> {
        let mut resp = resp.map_err(|e| map_ureq(e, what))?;
        let status = resp.status().as_u16();
        let body = resp
            .body_mut()
            .with_config()
            .limit(JSON_LIMIT)
            .read_to_string()
            .map_err(|e| map_ureq(e, what))?;
        if !(200..300).contains(&status) {
            return Err(status_error(status, what, &body));
        }
        if body.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&body).map_err(|e| {
            FsError::with_message(FsErrorKind::Protocol("json".into()), format!("Immich {what}: bad JSON ({e})"))
        })
    }

    pub fn get_json(&self, path: &str) -> Result<Value, FsError> {
        let url = self.url(path);
        let r = self.authed(|h| self.agent.get(&url).header(h, &self.key).header("accept", "application/json").call());
        self.finish_json(r, &format!("GET {}", strip_query(path)))
    }

    fn send_json(&self, method: &str, path: &str, body: &Value) -> Result<Value, FsError> {
        let text = body.to_string();
        let url = self.url(path);
        let r = self.authed(|h| {
            match method {
                "POST" => self.agent.post(&url),
                "PUT" => self.agent.put(&url),
                _ => unreachable!("only POST and PUT are used"),
            }
            .header(h, &self.key)
            .header("content-type", "application/json")
            .header("accept", "application/json")
            .send(text.as_bytes())
        });
        self.finish_json(r, &format!("{method} {path}"))
    }

    pub fn post_json(&self, path: &str, body: &Value) -> Result<Value, FsError> {
        self.send_json("POST", path, body)
    }

    pub fn put_json(&self, path: &str, body: &Value) -> Result<Value, FsError> {
        self.send_json("PUT", path, body)
    }

    // -- reads ---------------------------------------------------------------

    pub fn version(&self) -> Result<Value, FsError> {
        self.get_json("/server/version")
    }

    /// Month buckets of one visibility (`timeline` or `archive`).
    pub fn buckets(&self, visibility: &str) -> Result<Value, FsError> {
        self.get_json(&format!("/timeline/buckets?visibility={}", seg(visibility)))
    }

    pub fn albums(&self) -> Result<Value, FsError> {
        self.get_json("/albums")
    }

    pub fn people_page(&self, page: u32) -> Result<Value, FsError> {
        self.get_json(&format!("/people?withHidden=false&size=500&page={page}"))
    }

    /// One page of `POST /search/metadata` (`filter` plus paging, with EXIF so
    /// every row has its byte size).
    pub fn metadata_page(&self, filter: &Value, page: &str) -> Result<Value, FsError> {
        let mut body = filter.clone();
        if let Some(o) = body.as_object_mut() {
            o.insert("size".into(), json!(PAGE));
            o.insert("page".into(), json!(page.parse::<u64>().unwrap_or(1)));
            o.insert("withExif".into(), json!(true));
        }
        self.post_json("/search/metadata", &body)
    }

    /// One page of smart (CLIP) search.
    pub fn smart_page(&self, query: &str, page: &str, size: u32) -> Result<Value, FsError> {
        self.post_json(
            "/search/smart",
            &json!({"query": query, "page": page.parse::<u64>().unwrap_or(1), "size": size, "withExif": true}),
        )
    }

    /// The first `size` assets whose original file name contains `query`.
    pub fn name_page(&self, query: &str, size: u32) -> Result<Value, FsError> {
        self.post_json(
            "/search/metadata",
            &json!({"originalFileName": query, "page": 1, "size": size, "withExif": true, "order": "desc"}),
        )
    }

    pub fn asset(&self, id: &str) -> Result<Value, FsError> {
        self.get_json(&format!("/assets/{}", seg(id)))
    }

    /// `size`: `thumbnail` (small webp) or `preview` (large jpeg).
    pub fn thumbnail(&self, id: &str, size: &str) -> Result<Vec<u8>, FsError> {
        let what = "GET /assets/{id}/thumbnail";
        let url = self.url(&format!("/assets/{}/thumbnail?size={}", seg(id), seg(size)));
        let mut resp = self.authed(|h| self.agent.get(&url).header(h, &self.key).call()).map_err(|e| map_ureq(e, what))?;
        let status = resp.status().as_u16();
        let body = resp.body_mut().with_config().limit(THUMB_LIMIT).read_to_vec().map_err(|e| map_ureq(e, what))?;
        if status != 200 {
            return Err(status_error(status, what, &String::from_utf8_lossy(&body)));
        }
        Ok(body)
    }

    /// The original's bytes from `offset` on.  Returns the reader and whether
    /// the server honoured the range (`false` = the body starts at byte 0).
    pub fn original(&self, id: &str, offset: u64) -> Result<(Box<dyn Read + Send>, bool), FsError> {
        let what = "GET /assets/{id}/original";
        let url = self.url(&format!("/assets/{}/original", seg(id)));
        let mut resp = self
            .authed(|h| {
                let mut req = self.agent.get(&url).header(h, &self.key);
                if offset > 0 {
                    req = req.header("range", &format!("bytes={offset}-"));
                }
                req.call()
            })
            .map_err(|e| map_ureq(e, what))?;
        let status = resp.status().as_u16();
        match status {
            200 => Ok((Box::new(resp.into_body().into_reader()), offset == 0)),
            206 => Ok((Box::new(resp.into_body().into_reader()), true)),
            // Asking at or past the end: nothing more to read.
            416 => Ok((Box::new(std::io::empty()), true)),
            _ => {
                let body = resp.body_mut().with_config().limit(64 * 1024).read_to_string().unwrap_or_default();
                Err(status_error(status, what, &body))
            }
        }
    }

    // -- writes --------------------------------------------------------------

    /// `POST /assets/bulk-upload-check`: `Some((asset id, trashed))` when the
    /// server already holds bytes with this SHA-1.
    pub fn check_duplicate(&self, sha1_b64: &str) -> Result<Option<(String, bool)>, FsError> {
        let v = self.post_json(
            "/assets/bulk-upload-check",
            &json!({"assets": [{"id": "1", "checksum": sha1_b64}]}),
        )?;
        let r = v.get("results").and_then(Value::as_array).and_then(|a| a.first()).cloned().unwrap_or(Value::Null);
        if r.get("action").and_then(Value::as_str) == Some("reject")
            && r.get("reason").and_then(Value::as_str) == Some("duplicate")
        {
            if let Some(id) = r.get("assetId").and_then(Value::as_str) {
                let trashed = r.get("isTrashed").and_then(Value::as_bool).unwrap_or(false);
                return Ok(Some((id.to_string(), trashed)));
            }
        }
        Ok(None)
    }

    /// Upload one file (multipart `POST /assets`).
    #[allow(clippy::too_many_arguments)]
    pub fn upload(
        &self,
        file: &Path,
        name: &str,
        mime: &str,
        device_asset_id: &str,
        created_iso: &str,
        modified_iso: &str,
        sha1_b64: &str,
    ) -> Result<Uploaded, FsError> {
        let what = "POST /assets";
        self.settle_auth()?;
        let size = std::fs::metadata(file).map_err(|e| FsError::from_io(&e, None))?.len();
        let boundary = format!("----blazer{:016x}", rand_u64());
        let (head, tail) = multipart_frame(&boundary, name, mime, device_asset_id, created_iso, modified_iso);
        let total = head.len() as u64 + size + tail.len() as u64;
        let f = std::fs::File::open(file).map_err(|e| FsError::from_io(&e, None))?;
        let body = std::io::Cursor::new(head).chain(f.take(size)).chain(std::io::Cursor::new(tail));
        let r = self
            .agent
            .post(&self.url("/assets"))
            .header(Self::header_for(self.auth.load(Ordering::Relaxed)), &self.key)
            .header("x-immich-checksum", sha1_b64)
            .header("content-type", &format!("multipart/form-data; boundary={boundary}"))
            .header("content-length", &total.to_string())
            .header("accept", "application/json")
            .send(ureq::SendBody::from_owned_reader(body));
        let v = self.finish_json(r, what)?;
        let id = v
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| FsError::with_message(FsErrorKind::Protocol("json".into()), "Immich upload: no id in the reply"))?
            .to_string();
        let duplicate = v.get("status").and_then(Value::as_str) == Some("duplicate");
        Ok(Uploaded { id, duplicate })
    }

    pub fn create_album(&self, name: &str) -> Result<String, FsError> {
        let v = self.post_json("/albums", &json!({"albumName": name}))?;
        v.get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| FsError::with_message(FsErrorKind::Protocol("json".into()), "Immich album: no id in the reply"))
    }

    /// Add assets to an album.  An asset that is already in it is not an
    /// error (the server answers `duplicate` for it).
    pub fn add_to_album(&self, album: &str, ids: &[String]) -> Result<(), FsError> {
        let v = self.put_json(&format!("/albums/{}/assets", seg(album)), &json!({"ids": ids}))?;
        if let Some(rows) = v.as_array() {
            for r in rows {
                let ok = r.get("success").and_then(Value::as_bool).unwrap_or(false);
                let err = r.get("error").and_then(Value::as_str).unwrap_or("");
                if !ok && err != "duplicate" {
                    return Err(FsError::with_message(
                        FsErrorKind::Protocol("album".into()),
                        format!("Immich album add refused: {err}"),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Drop a query string from an endpoint for error texts.
fn strip_query(path: &str) -> &str {
    path.split('?').next().unwrap_or(path)
}

/// One URL path segment: ids and size words are `[A-Za-z0-9-]`; anything
/// else is percent-encoded so it can never change the path.
pub fn seg(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn rand_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    h.finish()
}

/// A form field value or file name inside a quoted header: no quotes, no
/// line breaks.
fn header_safe(s: &str) -> String {
    s.chars().map(|c| if c == '"' || c == '\r' || c == '\n' { '_' } else { c }).collect()
}

/// The multipart text before and after the file bytes.
pub fn multipart_frame(
    boundary: &str,
    name: &str,
    mime: &str,
    device_asset_id: &str,
    created_iso: &str,
    modified_iso: &str,
) -> (Vec<u8>, Vec<u8>) {
    let mut head = String::new();
    for (k, v) in [
        ("deviceAssetId", device_asset_id),
        ("deviceId", "blazer-files"),
        ("fileCreatedAt", created_iso),
        ("fileModifiedAt", modified_iso),
        ("filename", name),
    ] {
        head.push_str(&format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{}\r\n",
            header_safe(v)
        ));
    }
    head.push_str(&format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"assetData\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
        header_safe(name),
        header_safe(mime)
    ));
    let tail = format!("\r\n--{boundary}--\r\n").into_bytes();
    (head.into_bytes(), tail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_cannot_escape_the_path() {
        assert_eq!(seg("de2ce4ac-8480"), "de2ce4ac-8480");
        assert_eq!(seg("../x?y"), "%2E%2E%2Fx%3Fy");
    }

    #[test]
    fn multipart_frame_shape() {
        let (head, tail) = multipart_frame("B", "a\"b.jpg", "image/jpeg", "dev-1", "2026-01-01T00:00:00.000Z", "2026-01-01T00:00:00.000Z");
        let head = String::from_utf8(head).unwrap();
        assert!(head.starts_with("--B\r\nContent-Disposition: form-data; name=\"deviceAssetId\"\r\n\r\ndev-1\r\n"));
        assert!(head.contains("name=\"deviceId\"\r\n\r\nblazer-files\r\n"));
        assert!(head.ends_with("name=\"assetData\"; filename=\"a_b.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n"));
        assert_eq!(tail, b"\r\n--B--\r\n");
    }

    #[test]
    fn status_errors_are_typed_and_carry_the_server_message() {
        let e = status_error(401, "GET /albums", r#"{"message":"Invalid API key"}"#);
        assert_eq!(e.kind, FsErrorKind::AuthFailed);
        assert!(e.to_string().contains("Invalid API key"));
        assert_eq!(status_error(404, "x", "").kind, FsErrorKind::NotFound);
        assert_eq!(status_error(403, "x", "nope").kind, FsErrorKind::AccessDenied);
    }

    /// A one-thread HTTP server: answers 200 `{}` only when the secret comes in
    /// `want_header`, else 401; records which header each request used.
    fn fake_server(want_header: &'static str, requests: usize) -> (u16, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{BufRead, BufReader, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..requests {
                let (mut s, _) = l.accept().unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut used = String::from("none");
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    for name in ["x-api-key", "x-immich-user-token"] {
                        if lower.starts_with(&format!("{name}:")) {
                            used = name.to_string();
                        }
                    }
                }
                let (status, body) = if used == want_header { ("200 OK", "{}") } else { ("401 Unauthorized", "{\"message\":\"Invalid\"}") };
                write!(s, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).unwrap();
                seen.push(used);
            }
            seen
        });
        (port, h)
    }

    #[test]
    fn a_session_token_is_found_after_one_401_and_kept() {
        let (port, h) = fake_server("x-immich-user-token", 3);
        let a = Api::new("127.0.0.1", port, "TOKEN".into(), Duration::from_secs(2), Duration::from_secs(2));
        assert_eq!(a.auth_mode(), AUTH_UNKNOWN);
        a.get_json("/albums").unwrap();
        assert_eq!(a.auth_mode(), AUTH_SESSION);
        a.get_json("/albums").unwrap();
        assert_eq!(h.join().unwrap(), ["x-api-key", "x-immich-user-token", "x-immich-user-token"]);
    }

    #[test]
    fn an_api_key_is_sent_once_per_call_and_settles_before_an_upload() {
        let (port, h) = fake_server("x-api-key", 3);
        let a = Api::new("127.0.0.1", port, "KEY".into(), Duration::from_secs(2), Duration::from_secs(2));
        a.get_json("/albums").unwrap();
        a.get_json("/albums").unwrap();
        // An open endpoint answering 200 must not settle the mode, so a plain
        // success leaves it open; the upload's own check settles it.
        assert_eq!(a.auth_mode(), AUTH_UNKNOWN);
        a.settle_auth().unwrap();
        assert_eq!(a.auth_mode(), AUTH_KEY);
        assert_eq!(h.join().unwrap(), ["x-api-key", "x-api-key", "x-api-key"]);
    }

    #[test]
    fn a_wrong_secret_stays_unsettled_and_fails_as_auth() {
        let (port, h) = fake_server("nothing-matches", 2);
        let a = Api::new("127.0.0.1", port, "BAD".into(), Duration::from_secs(2), Duration::from_secs(2));
        let e = a.get_json("/albums").unwrap_err();
        assert_eq!(e.kind, FsErrorKind::AuthFailed);
        assert!(!e.to_string().contains("BAD"));
        assert_eq!(a.auth_mode(), AUTH_UNKNOWN);
        assert_eq!(h.join().unwrap(), ["x-api-key", "x-immich-user-token"]);
    }

    #[test]
    fn a_dropped_or_silent_connection_never_sticks() {
        // 2026-12-16 (the SMB phone regression, checked for Immich): a pooled
        // keep-alive connection the server closed, and a server that went
        // silent until the op timeout, must not leave the client stuck: the
        // next request opens a new connection and is quick.
        use std::io::{BufRead, BufReader, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let h = std::thread::spawn(move || {
            let read_request = |s: &std::net::TcpStream| {
                let mut r = BufReader::new(s.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
            };
            let answer = |s: &mut std::net::TcpStream| {
                // Keep-alive: the client pools this connection.
                write!(s, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 2\r\n\r\n{{}}").unwrap();
            };
            // 1: answered, then dropped by the server while pooled.
            let (mut s, _) = l.accept().unwrap();
            read_request(&s);
            answer(&mut s);
            std::thread::sleep(Duration::from_millis(100));
            drop(s);
            // 2: the next request must come on a new connection.
            let (mut s, _) = l.accept().unwrap();
            read_request(&s);
            answer(&mut s);
            drop(s);
            // 3: silent: the request is read and never answered.
            let (s, _) = l.accept().unwrap();
            read_request(&s);
            let _ = release_rx.recv();
            drop(s);
            // 4: answered again.
            let (mut s, _) = l.accept().unwrap();
            read_request(&s);
            answer(&mut s);
        });
        let a = Api::new("127.0.0.1", port, "KEY".into(), Duration::from_secs(2), Duration::from_secs(1));
        a.get_json("/albums").unwrap();
        std::thread::sleep(Duration::from_millis(400));
        let t = std::time::Instant::now();
        a.get_json("/albums").expect("a new connection after the server dropped the pooled one");
        assert!(t.elapsed() < Duration::from_secs(1), "took {:?}", t.elapsed());
        let t = std::time::Instant::now();
        let e = a.get_json("/albums").unwrap_err();
        assert!(t.elapsed() < Duration::from_secs(3), "the silent server held the call {:?}", t.elapsed());
        assert_eq!(e.kind, FsErrorKind::Timeout, "{e:?}");
        release_tx.send(()).unwrap();
        let t = std::time::Instant::now();
        a.get_json("/albums").expect("the call after a timeout reconnects");
        assert!(t.elapsed() < Duration::from_secs(1), "took {:?}", t.elapsed());
        h.join().unwrap();
    }

    #[test]
    fn debug_never_shows_the_key() {
        let a = Api::new("h", 1, "SECRETKEY".into(), Duration::from_secs(1), Duration::from_secs(1));
        assert!(!format!("{a:?}").contains("SECRETKEY"));
    }
}
