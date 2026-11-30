//! A `known_hosts` matcher written for this crate.
//!
//! `russh`'s own `check_known_hosts_path` only reports `KeyChanged` when the
//! recorded *algorithm* matches the offered key, so a known ed25519 host key
//! and a MITM offering `rsa-sha2-512` would come back as "unknown".  It also
//! splits lines on spaces only (tabs are ignored), has no `@revoked` support
//! and compares host names case-sensitively.
//!
//! This matcher follows OpenSSH's rules instead:
//!
//! - whitespace-separated fields (spaces **or** tabs);
//! - comma-separated host patterns, with `!negation`, `*` and `?` globs;
//! - hashed `|1|salt|hash` entries (HMAC-SHA1 of the host name);
//! - `[host]:port` for non-default ports;
//! - `@revoked` always denies (`Verdict::Revoked`);
//! - `@cert-authority` lines are CA keys, not host keys: they never match a
//!   host key, so they are skipped (certificate verification is not
//!   implemented);
//! - **any** host entry whose key does not equal the offered key is
//!   `Verdict::Changed`, whatever its algorithm;
//! - host names are compared case-insensitively.

use data_encoding::BASE64;
use hmac::{Hmac, Mac};
use russh::keys::{parse_public_key_base64, PublicKey};
use sha1::Sha1;

/// What a known_hosts file says about an offered host key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// A recorded key equals the offered key.
    Known,
    /// The host has no entry at all.
    Unknown,
    /// The host has at least one entry and none equals the offered key.
    Changed,
    /// The host (or one of its patterns) is marked `@revoked`.
    Revoked,
}

/// One parsed known_hosts line, enough for host-key checking.
struct Line<'a> {
    hosts: &'a str,
    key_b64: &'a str,
    revoked: bool,
    cert_authority: bool,
}

fn parse_line(line: &str) -> Option<Line<'_>> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let mut fields = line.split_whitespace();
    let mut revoked = false;
    let mut cert_authority = false;
    let mut hosts = None;
    for field in fields.by_ref() {
        match field.strip_prefix('@') {
            Some("revoked") => revoked = true,
            Some("cert-authority") => cert_authority = true,
            // An unknown marker makes the entry mean something this matcher
            // does not implement; never treat it as a plain host key.
            Some(_) => cert_authority = true,
            None => {
                hosts = Some(field);
                break;
            }
        }
    }
    let hosts = hosts?;
    let _kind = fields.next()?;
    let key_b64 = fields.next()?;
    Some(Line { hosts, key_b64, revoked, cert_authority })
}

/// Check one host key against the text of a known_hosts file.
pub fn check_text(text: &str, host: &str, port: u16, offered: &PublicKey) -> Verdict {
    let target = host_port(host, port);
    let mut host_matched = false;
    let mut key_matched = false;
    let mut revoked = false;
    for line in text.lines() {
        let Some(entry) = parse_line(line) else { continue };
        if entry.cert_authority || !hosts_match(&target, entry.hosts) {
            continue;
        }
        if entry.revoked {
            revoked = true;
            continue;
        }
        host_matched = true;
        // An unparsable recorded key stays a host match with a different key,
        // so the caller sees `Changed` rather than being invited to trust it.
        if parse_public_key_base64(entry.key_b64)
            .map(|recorded| recorded == *offered)
            .unwrap_or(false)
        {
            key_matched = true;
        }
    }
    if revoked {
        Verdict::Revoked
    } else if key_matched {
        Verdict::Known
    } else if host_matched {
        Verdict::Changed
    } else {
        Verdict::Unknown
    }
}

/// Remove every entry that names `host` on `port`, whatever the algorithm.
///
/// A line whose host pattern list matches the target is dropped as a whole.
/// That is what `ssh-keygen -R` does, and it is the safe direction: a wildcard
/// line such as `*.example.com` would otherwise keep the old key trusted for
/// this host after a replacement.  Comments and unrelated lines are kept
/// verbatim; the result always ends with a newline.
pub fn remove_host(text: &str, host: &str, port: u16) -> String {
    let target = host_port(host, port);
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let drop = match parse_line(line) {
            // NEW-5: @revoked and @cert-authority lines are never removed by a
            // replace; a revoked key must stay revoked.
            Some(entry) => {
                !entry.revoked && !entry.cert_authority && hosts_match(&target, entry.hosts)
            }
            // Blank lines and comments are not entries; keep them as they are.
            None => false,
        };
        if !drop {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// The `host` / `[host]:port` form known_hosts writes.
pub fn host_port(host: &str, port: u16) -> String {
    if port == 22 {
        host.to_string()
    } else {
        format!("[{host}]:{port}")
    }
}

/// Does one comma-separated host pattern list match `target`?
pub fn hosts_match(target: &str, patterns: &str) -> bool {
    let mut positive = false;
    for pattern in patterns.split(',') {
        let (negated, pattern) = match pattern.strip_prefix('!') {
            Some(p) => (true, p),
            None => (false, pattern),
        };
        if pattern_matches(target, pattern) {
            if negated {
                return false;
            }
            positive = true;
        }
    }
    positive
}

fn pattern_matches(target: &str, pattern: &str) -> bool {
    if let Some(rest) = pattern.strip_prefix("|1|") {
        return hashed_matches(target, rest);
    }
    let text = target.to_ascii_lowercase();
    let pattern = pattern.to_ascii_lowercase();
    glob(pattern.as_bytes(), text.as_bytes())
}

/// `|1|base64(salt)|base64(hmac-sha1(salt, host))`
fn hashed_matches(target: &str, rest: &str) -> bool {
    let mut parts = rest.split('|');
    let (Some(salt), Some(hash)) = (parts.next(), parts.next()) else {
        return false;
    };
    let (Ok(salt), Ok(hash)) = (BASE64.decode(salt.as_bytes()), BASE64.decode(hash.as_bytes()))
    else {
        return false;
    };
    // OpenSSH hashes the host name as typed, usually lower-case; try both.
    for candidate in [target.to_string(), target.to_ascii_lowercase()] {
        let Ok(mut mac) = Hmac::<Sha1>::new_from_slice(&salt) else {
            return false;
        };
        mac.update(candidate.as_bytes());
        if mac.verify_slice(&hash).is_ok() {
            return true;
        }
    }
    false
}

/// Minimal glob with `*` and `?`, used by non-hashed host patterns.
fn glob(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == b'?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == b'*' {
            star = Some(p);
            p += 1;
            mark = t;
        } else if let Some(s) = star {
            p = s + 1;
            mark += 1;
            t = mark;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    p == pattern.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Fixtures from russh's own known_hosts tests.
    const ED_B64: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
    const ED_OTHER_B64: &str =
        "AAAAC3NzaC1lZDI1NTE5AAAAIA6rWI3G2sz07DnfFlrouTcysQlj2P+jpNSOEWD9OJ3X";
    // A real ssh-rsa public key, so "a different algorithm for the same host"
    // is tested with an actual RSA host key (1024-bit, test-only).
    const RSA_B64: &str = "AAAAB3NzaC1yc2EAAAADAQABAAAAgQDHCyLj6ofVwvGRahz3N0gLxGmqZS5k0vTw/6b7FPtK5sE+K5un3oqhwkGzCegX/7+utvLpOZ/CmKciBGcey0p2xVzAv4SD5kIOXHK8l+UQeT49JyIG0P2gq8ft/EhOP3qhvXkYaPoscS17zC2T5ext0SNw6Ohct2/nV06rRSfNBw==";

    fn key(b64: &str) -> PublicKey {
        parse_public_key_base64(b64).unwrap()
    }

    #[test]
    fn plain_and_tab_separated_entries_match() {
        let offered = key(ED_B64);
        let text = format!("example.com ssh-ed25519 {ED_B64}\n");
        assert_eq!(check_text(&text, "example.com", 22, &offered), Verdict::Known);
        let text = format!("example.com\tssh-ed25519\t{ED_B64}\tcomment\n");
        assert_eq!(check_text(&text, "example.com", 22, &offered), Verdict::Known);
        // Host names are case-insensitive.
        assert_eq!(check_text(&text, "Example.COM", 22, &offered), Verdict::Known);
        assert_eq!(check_text(&text, "other.example", 22, &offered), Verdict::Unknown);
    }

    #[test]
    fn port_entries_need_the_bracket_form() {
        let offered = key(ED_B64);
        let text = format!("[example.com]:2222 ssh-ed25519 {ED_B64}\n");
        assert_eq!(check_text(&text, "example.com", 2222, &offered), Verdict::Known);
        // The same host on port 22 does not match the [host]:port entry.
        assert_eq!(check_text(&text, "example.com", 22, &offered), Verdict::Unknown);
    }

    #[test]
    fn a_different_algorithm_for_the_same_host_is_changed() {
        // known_hosts has the ed25519 key; the server offers RSA.
        let text = format!("example.com ssh-ed25519 {ED_B64}\n");
        assert_eq!(check_text(&text, "example.com", 22, &key(RSA_B64)), Verdict::Changed);
    }

    #[test]
    fn a_different_key_of_the_same_algorithm_is_changed() {
        let text = format!("example.com ssh-ed25519 {ED_B64}\n");
        assert_eq!(check_text(&text, "example.com", 22, &key(ED_OTHER_B64)), Verdict::Changed);
    }

    #[test]
    fn revoked_always_denies() {
        let offered = key(ED_B64);
        let text = format!("@revoked * ssh-ed25519 {ED_B64}\n");
        assert_eq!(check_text(&text, "example.com", 22, &offered), Verdict::Revoked);
        let text = format!(
            "example.com ssh-ed25519 {ED_B64}\n@revoked example.com ssh-ed25519 {ED_OTHER_B64}\n"
        );
        assert_eq!(check_text(&text, "example.com", 22, &offered), Verdict::Revoked);
    }

    #[test]
    fn cert_authority_lines_are_not_host_keys() {
        let text = format!("@cert-authority *.example.com ssh-ed25519 {ED_B64}\n");
        assert_eq!(check_text(&text, "a.example.com", 22, &key(ED_OTHER_B64)), Verdict::Unknown);
    }

    #[test]
    fn glob_and_negation_patterns() {
        let offered = key(ED_B64);
        let text = format!("*.example.com,!bad.example.com ssh-ed25519 {ED_B64}\n");
        assert_eq!(check_text(&text, "a.example.com", 22, &offered), Verdict::Known);
        assert_eq!(check_text(&text, "bad.example.com", 22, &offered), Verdict::Unknown);
        assert!(hosts_match("h?", "h?"));
        assert!(hosts_match("hh", "h?"));
        assert!(!hosts_match("hhh", "h?"));
    }

    #[test]
    fn hashed_entries_match() {
        // Fixtures generated independently:
        //   python3 -c "import hmac,hashlib,base64; s=b'0123456789abcdef';
        //     print(base64.b64encode(s), base64.b64encode(
        //       hmac.new(s, b'example.com', hashlib.sha1).digest()))"
        let offered = key(ED_B64);
        let text = format!(
            "|1|MDEyMzQ1Njc4OWFiY2RlZg==|SRLY8gP13Q2WpJBR1mnYWd8QETQ= ssh-ed25519 {ED_B64}\n"
        );
        assert_eq!(check_text(&text, "example.com", 22, &offered), Verdict::Known);
        assert_eq!(check_text(&text, "Example.com", 22, &offered), Verdict::Known);
        assert_eq!(check_text(&text, "other.example", 22, &offered), Verdict::Unknown);
        // The same salt with a different key is still a host match.
        assert_eq!(check_text(&text, "example.com", 22, &key(ED_OTHER_B64)), Verdict::Changed);
    }

    #[test]
    fn remove_host_drops_every_algorithm_and_keeps_other_hosts() {
        let text = format!(
            "# a comment\n\
             example.com ssh-ed25519 {ED_B64}\n\
             example.com ssh-rsa {RSA_B64}\n\
             [example.com]:2222 ssh-ed25519 {ED_B64}\n\
             other.example ssh-ed25519 {ED_B64}\n\
             [example.com]:2222\tssh-rsa\t{RSA_B64}\tkeep-me\n"
        );
        let out = remove_host(&text, "example.com", 2222);
        // Both port entries are gone, whatever the algorithm and separator.
        assert!(!out.contains("[example.com]:2222"), "{out:?}");
        // The port-22 entries and the other host are untouched.
        assert_eq!(out.matches("example.com ssh-ed25519").count(), 1, "{out:?}");
        assert!(out.contains(&format!("example.com ssh-rsa {RSA_B64}")), "{out:?}");
        assert!(out.contains("other.example"), "{out:?}");
        assert!(out.starts_with("# a comment\n"), "{out:?}");

        // A hashed entry for the target is dropped too.
        let hashed =
            "|1|MDEyMzQ1Njc4OWFiY2RlZg==|SRLY8gP13Q2WpJBR1mnYWd8QETQ= ssh-ed25519 AAAA\n";
        assert_eq!(remove_host(hashed, "example.com", 22), "");
        assert_eq!(remove_host(hashed, "example.com", 2222), hashed);

        // A wildcard that covers the host is dropped as a whole: keeping it
        // would leave the replaced key trusted.
        let wildcard = format!("*.example.com ssh-ed25519 {ED_B64}\n");
        assert_eq!(remove_host(&wildcard, "a.example.com", 22), "");
    }

    #[test]
    fn revoked_is_its_own_verdict_and_survives_remove_host() {
        let text = format!(
            "@revoked example.com ssh-ed25519 {ED_B64}\n\
             example.com ssh-ed25519 {ED_B64}\n"
        );
        // Revoked wins even though the recorded key equals the offered key.
        assert_eq!(check_text(&text, "example.com", 22, &key(ED_B64)), Verdict::Revoked);
        let out = remove_host(&text, "example.com", 22);
        assert!(out.contains("@revoked"), "a replace must not un-revoke: {out:?}");
        assert_eq!(check_text(&out, "example.com", 22, &key(ED_OTHER_B64)), Verdict::Revoked);
    }
}
