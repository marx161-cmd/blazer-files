//! The Immich REST calls this backend needs (server 2.x), over plain HTTP/1.1
//! (`ureq`, no TLS: the server lives inside the tailnet).
//!
//! The API key is sent as `x-api-key` and never appears in an error text: a
//! failed call reports the method, the endpoint path and the status only.

use std::io::Read;
use std::path::Path;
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
}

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
        Api { base: format!("http://{host}:{port}/api"), key, agent: config.into() }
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
        let r = self.agent.get(&self.url(path)).header("x-api-key", &self.key).header("accept", "application/json").call();
        self.finish_json(r, &format!("GET {}", strip_query(path)))
    }

    fn send_json(&self, method: &str, path: &str, body: &Value) -> Result<Value, FsError> {
        let text = body.to_string();
        let url = self.url(path);
        let r = match method {
            "POST" => self.agent.post(&url),
            "PUT" => self.agent.put(&url),
            _ => unreachable!("only POST and PUT are used"),
        }
        .header("x-api-key", &self.key)
        .header("content-type", "application/json")
        .header("accept", "application/json")
        .send(text.as_bytes());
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

    pub fn buckets(&self) -> Result<Value, FsError> {
        self.get_json("/timeline/buckets?visibility=timeline")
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

    pub fn asset(&self, id: &str) -> Result<Value, FsError> {
        self.get_json(&format!("/assets/{}", seg(id)))
    }

    /// `size`: `thumbnail` (small webp) or `preview` (large jpeg).
    pub fn thumbnail(&self, id: &str, size: &str) -> Result<Vec<u8>, FsError> {
        let what = "GET /assets/{id}/thumbnail";
        let mut resp = self
            .agent
            .get(&self.url(&format!("/assets/{}/thumbnail?size={}", seg(id), seg(size))))
            .header("x-api-key", &self.key)
            .call()
            .map_err(|e| map_ureq(e, what))?;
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
        let mut req = self.agent.get(&self.url(&format!("/assets/{}/original", seg(id)))).header("x-api-key", &self.key);
        if offset > 0 {
            req = req.header("range", &format!("bytes={offset}-"));
        }
        let mut resp = req.call().map_err(|e| map_ureq(e, what))?;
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
        let size = std::fs::metadata(file).map_err(|e| FsError::from_io(&e, None))?.len();
        let boundary = format!("----blazer{:016x}", rand_u64());
        let (head, tail) = multipart_frame(&boundary, name, mime, device_asset_id, created_iso, modified_iso);
        let total = head.len() as u64 + size + tail.len() as u64;
        let f = std::fs::File::open(file).map_err(|e| FsError::from_io(&e, None))?;
        let body = std::io::Cursor::new(head).chain(f.take(size)).chain(std::io::Cursor::new(tail));
        let r = self
            .agent
            .post(&self.url("/assets"))
            .header("x-api-key", &self.key)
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

    #[test]
    fn debug_never_shows_the_key() {
        let a = Api::new("h", 1, "SECRETKEY".into(), Duration::from_secs(1), Duration::from_secs(1));
        assert!(!format!("{a:?}").contains("SECRETKEY"));
    }
}
