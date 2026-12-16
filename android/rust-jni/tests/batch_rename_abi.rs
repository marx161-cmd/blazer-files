//! Host tests for `batch_rename.rs`: RegEx find -> replace for the batch
//! rename dialog, through the exported C ABI exactly as the JNI layer calls it.

use std::time::{Duration, Instant};

use blazer_fs_core::abi::{blazer_blob_code, blazer_blob_free, blazer_blob_len, blazer_blob_ptr};
use blazer_fs_core::batch_rename::{
    self, blazer_regex_rename, references, GroupRef, ERR_INPUT, ERR_PATTERN, ERR_REPLACEMENT, ERR_TOO_BIG,
    MAX_PATTERN_BYTES, OK,
};

/// Calls the C ABI and returns (status, payload).
fn call(names: &[&str], pattern: &str, replacement: &str) -> (u8, Vec<u8>) {
    let joined = names.join("\0");
    let blob = blazer_regex_rename(
        joined.as_ptr(),
        joined.len(),
        names.len(),
        pattern.as_ptr(),
        pattern.len(),
        replacement.as_ptr(),
        replacement.len(),
    );
    assert_eq!(blazer_blob_code(blob), 0);
    let len = blazer_blob_len(blob);
    let data = unsafe { std::slice::from_raw_parts(blazer_blob_ptr(blob), len).to_vec() };
    blazer_blob_free(blob);
    (data[0], data[1..].to_vec())
}

fn ok(names: &[&str], pattern: &str, replacement: &str) -> Vec<String> {
    let (status, body) = call(names, pattern, replacement);
    assert_eq!(status, OK, "{}", String::from_utf8_lossy(&body));
    if names.is_empty() {
        assert!(body.is_empty());
        return Vec::new();
    }
    String::from_utf8(body).unwrap().split('\0').map(str::to_string).collect()
}

fn fails(names: &[&str], pattern: &str, replacement: &str) -> (u8, String) {
    let (status, body) = call(names, pattern, replacement);
    assert_ne!(status, OK);
    (status, String::from_utf8(body).unwrap())
}

#[test]
fn groups_numbered_named_whole_match_and_literal_dollar() {
    assert_eq!(ok(&["2024-05 beach.jpg"], r"^(\d{4})-(\d\d)", "$2.$1"), vec!["05.2024 beach.jpg"]);
    assert_eq!(ok(&["2024-05 x"], r"^(?P<y>\d{4})-(?P<m>\d\d)", "${m}_${y}"), vec!["05_2024 x"]);
    assert_eq!(ok(&["IMG_1.jpg"], "IMG", "[$0]"), vec!["[IMG]_1.jpg"]);
    // `$$` is a literal dollar; a `$` that starts no reference stays as it is.
    assert_eq!(ok(&["price 5"], r"(\d)", "$$$1"), vec!["price $5"]);
    assert_eq!(ok(&["a"], "a", "$-x$"), vec!["$-x$"]);
    // `${1}` separates a group from following text.
    assert_eq!(ok(&["ab"], "(a)", "${1}x"), vec!["axb"]);
    // Every match is replaced; names come back in order, empties included.
    assert_eq!(ok(&["a.a.a", "b", "aa"], "a", "x"), vec!["x.x.x", "b", "xx"]);
    assert_eq!(ok(&[], "a", "x"), Vec::<String>::new());
    // UTF-8 names stay intact.
    assert_eq!(ok(&["Grüße.txt"], "ü", "ue"), vec!["Grueße.txt"]);
}

#[test]
fn bad_patterns_and_replacements_are_typed_errors() {
    let (s, msg) = fails(&["a"], "(", "");
    assert_eq!(s, ERR_PATTERN);
    assert!(msg.starts_with("RegEx"), "{msg}");
    let (s, msg) = fails(&["a"], "a", "$3");
    assert_eq!(s, ERR_REPLACEMENT);
    assert!(msg.contains("$3"), "{msg}");
    let (s, msg) = fails(&["ab"], "(a)", "$1x");
    assert_eq!(s, ERR_REPLACEMENT);
    assert!(msg.contains("${1}x"), "the message points at the braced form: {msg}");
    let (s, _) = fails(&["a"], "(?P<y>a)", "${z}");
    assert_eq!(s, ERR_REPLACEMENT);
    // Backreferences and look-around are not in the linear-time engine.
    let (s, _) = fails(&["aa"], r"(a)\1", "");
    assert_eq!(s, ERR_PATTERN);
}

#[test]
fn size_limits_on_pattern_program_input_and_output() {
    let long = "a".repeat(MAX_PATTERN_BYTES + 1);
    assert_eq!(fails(&["a"], &long, "").0, ERR_TOO_BIG);
    // Short text, huge program: counted repetition of a Unicode class.
    assert_eq!(fails(&["a"], r"(?:\w{500}){500}", "").0, ERR_TOO_BIG);
    // Deep nesting.
    let deep = format!("{}a{}", "(".repeat(200), ")".repeat(200));
    assert_ne!(call(&["a"], &deep, "").0, OK);
    // Output blow-up: every position matches, each gets a long replacement.
    let names: Vec<String> = (0..2000).map(|i| format!("{i:0>200}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let rep = "x".repeat(1000);
    assert_eq!(fails(&refs, "", &rep).0, ERR_TOO_BIG);
    // Count mismatch and non-UTF-8 input.
    let blob = blazer_regex_rename(b"a\0b".as_ptr(), 3, 3, b"a".as_ptr(), 1, std::ptr::null(), 0);
    let data = unsafe { std::slice::from_raw_parts(blazer_blob_ptr(blob), blazer_blob_len(blob)).to_vec() };
    blazer_blob_free(blob);
    assert_eq!(data[0], ERR_INPUT);
    let bad = batch_rename::rename_buffer(&[0xff, 0xfe], 1, b"a", b"");
    assert_eq!(bad[0], ERR_INPUT);
}

#[test]
fn catastrophic_patterns_run_in_linear_time() {
    // The pattern that pinned java.util.regex (ICU) for good on the phone.
    let thirty = format!("{}!", "a".repeat(30));
    let t0 = Instant::now();
    assert_eq!(ok(&[thirty.as_str()], "(a|aa)+$", "x"), vec![thirty.clone()]);
    // Much longer names and more of them: still immediate.
    let long = format!("{}!", "a".repeat(4000));
    let names: Vec<&str> = std::iter::repeat(long.as_str()).take(200).collect();
    let out = ok(&names, "(a|aa)+$", "x");
    assert_eq!(out.len(), 200);
    let out = ok(&names, "(a*)*b", "x");
    assert_eq!(out[0], long);
    assert!(t0.elapsed() < Duration::from_secs(5), "took {:?}", t0.elapsed());
}

#[test]
fn reference_parser_follows_the_crate() {
    assert_eq!(references("$1"), vec![GroupRef::Number(1)]);
    assert_eq!(references("${10}x$name-"), vec![GroupRef::Number(10), GroupRef::Name("name")]);
    assert_eq!(references("$$1"), vec![]);
    assert_eq!(references("$"), vec![]);
    assert_eq!(references("${"), vec![]);
    assert_eq!(references("${}"), vec![]);
    assert_eq!(references("$1a"), vec![GroupRef::Name("1a")]);
    assert_eq!(references("ä$1ö"), vec![GroupRef::Number(1)]);
}
