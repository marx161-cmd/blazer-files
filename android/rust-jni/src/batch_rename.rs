//! RegEx find -> replace for the batch rename dialog (round 4 fix).
//!
//! The dialog used to run `java.util.regex` with a CharSequence watchdog.  On
//! Android that engine matches in native ICU on a copy of the string, so the
//! watchdog was never read and a catastrophic pattern (`(a|aa)+$` on thirty
//! `a`s) pinned the thread for good.  This file runs the `regex` crate instead
//! (the one fs-sort uses): no backtracking, time linear in pattern x name, so
//! there is nothing to time out.  Size limits bound the rest: the pattern's
//! text, the compiled program, the input list and the output.
//!
//! Input: the names (UTF-8, joined by NUL — a name never contains one) and
//! their count, the pattern, the replacement.  Output, one buffer:
//! `status u8` then
//! - status [`OK`]: the new names, joined by NUL, in input order;
//! - any other status: the UTF-8 message for the dialog's status line.
//!
//! Replacement syntax (the `regex` crate's): `$1` / `${1}` a numbered group,
//! `$name` / `${name}` a named group (`(?P<name>…)`), `$0` the whole match,
//! `$$` a literal `$`.  A `$` that starts no reference (`$`, `$-`, a lone
//! `${`) stays literal.  A reference to a group the pattern does not have is
//! an error (the crate would silently put nothing there): `$1a` means the
//! group named `1a`, so the message points at `${1}a`.

use std::panic::{catch_unwind, AssertUnwindSafe};

use jni::objects::{JByteArray, JObject};
use jni::sys::{jbyteArray, jint};
use jni::JNIEnv;

use crate::abi::{set_glue_error, Blob};

/// Status bytes (the Kotlin side mirrors these in `logic/RegexRename.kt`).
pub const OK: u8 = 0;
/// The pattern does not parse.
pub const ERR_PATTERN: u8 = 1;
/// The pattern, its compiled program or the result is over a size limit.
pub const ERR_TOO_BIG: u8 = 2;
/// The replacement names a group the pattern does not have.
pub const ERR_REPLACEMENT: u8 = 3;
/// The input itself is unusable (not UTF-8, count mismatch, too many names).
pub const ERR_INPUT: u8 = 4;

/// Longest pattern text accepted, in bytes.
pub const MAX_PATTERN_BYTES: usize = 1024;
/// Longest replacement text accepted, in bytes.
pub const MAX_REPLACEMENT_BYTES: usize = 1024;
/// Compiled program limit (the crate's `size_limit`).
pub const MAX_PROGRAM_BYTES: usize = 1 << 20;
/// Lazy DFA cache limit (the crate's `dfa_size_limit`).
pub const MAX_DFA_BYTES: usize = 2 << 20;
/// Deepest nesting of groups / repetitions accepted.
pub const MAX_NEST: u32 = 64;
/// Most names in one call (a batch is the ticked items of one folder).
pub const MAX_NAMES: usize = 100_000;
/// Most bytes in all new names together.
pub const MAX_OUTPUT_BYTES: usize = 16 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameError {
    pub status: u8,
    pub message: String,
}

fn err(status: u8, message: impl Into<String>) -> RenameError {
    RenameError { status, message: message.into() }
}

/// Compile [pattern] within the limits.
pub fn compile(pattern: &str) -> Result<regex::Regex, RenameError> {
    if pattern.len() > MAX_PATTERN_BYTES {
        return Err(err(ERR_TOO_BIG, format!("RegEx longer than {MAX_PATTERN_BYTES} bytes")));
    }
    regex::RegexBuilder::new(pattern)
        .size_limit(MAX_PROGRAM_BYTES)
        .dfa_size_limit(MAX_DFA_BYTES)
        .nest_limit(MAX_NEST)
        .build()
        .map_err(|e| match e {
            regex::Error::CompiledTooBig(_) => err(ERR_TOO_BIG, "RegEx too large — simplify the pattern"),
            regex::Error::Syntax(text) => err(ERR_PATTERN, format!("RegEx: {}", last_line(&text))),
            other => err(ERR_PATTERN, format!("RegEx: {other}")),
        })
}

/// The crate's syntax error is a multi-line picture; its last line says what.
fn last_line(text: &str) -> &str {
    text.lines().rev().find(|l| !l.trim().is_empty()).map(str::trim).unwrap_or(text)
}

/// One `$` reference of a replacement, as the `regex` crate reads it.
#[derive(Debug, PartialEq, Eq)]
pub enum GroupRef<'a> {
    Number(usize),
    Name(&'a str),
}

/// Every group reference in [replacement], with the crate's own rules
/// (`$$` literal; `${…}` up to `}`; `$` + the longest run of `[_0-9A-Za-z]`).
pub fn references(replacement: &str) -> Vec<GroupRef<'_>> {
    let b = replacement.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'$' {
            i += 1;
            continue;
        }
        let rest = &replacement[i + 1..];
        if rest.starts_with('$') {
            i += 2;
            continue;
        }
        let (name, used) = if let Some(braced) = rest.strip_prefix('{') {
            match braced.find('}') {
                Some(end) => (&braced[..end], end + 2),
                // `${` without a `}`: the crate writes it as it is.
                None => ("", 0),
            }
        } else {
            let end = rest
                .bytes()
                .position(|c| !(c == b'_' || c.is_ascii_alphanumeric()))
                .unwrap_or(rest.len());
            (&rest[..end], end)
        };
        if name.is_empty() {
            i += 1;
            continue;
        }
        out.push(match name.parse::<usize>() {
            Ok(n) => GroupRef::Number(n),
            Err(_) => GroupRef::Name(name),
        });
        i += 1 + used;
    }
    out
}

/// Refuses a replacement that names a group [re] does not have.
pub fn check_replacement(re: &regex::Regex, replacement: &str) -> Result<(), RenameError> {
    if replacement.len() > MAX_REPLACEMENT_BYTES {
        return Err(err(ERR_TOO_BIG, format!("Replace longer than {MAX_REPLACEMENT_BYTES} bytes")));
    }
    for r in references(replacement) {
        match r {
            GroupRef::Number(n) if n >= re.captures_len() => {
                return Err(err(ERR_REPLACEMENT, format!("Replace: no group ${n} in the RegEx")));
            }
            GroupRef::Name(name) if !re.capture_names().flatten().any(|g| g == name) => {
                let hint = match name.find(|c: char| !c.is_ascii_digit()) {
                    Some(cut) if cut > 0 => format!(" (write ${{{}}}{} for group {} then text)", &name[..cut], &name[cut..], &name[..cut]),
                    _ => String::new(),
                };
                return Err(err(ERR_REPLACEMENT, format!("Replace: no group “{name}” in the RegEx{hint}")));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Every match of [pattern] in each name replaced by [replacement].
pub fn rename(names: &[&str], pattern: &str, replacement: &str) -> Result<Vec<String>, RenameError> {
    if names.len() > MAX_NAMES {
        return Err(err(ERR_INPUT, format!("more than {MAX_NAMES} names")));
    }
    let re = compile(pattern)?;
    check_replacement(&re, replacement)?;
    let mut total = 0usize;
    let mut out = Vec::with_capacity(names.len());
    for name in names {
        let new = re.replace_all(name, replacement).into_owned();
        total += new.len() + 1;
        if total > MAX_OUTPUT_BYTES {
            return Err(err(ERR_TOO_BIG, "the new names are too long — simplify the replacement"));
        }
        out.push(new);
    }
    Ok(out)
}

/// The whole call on raw bytes: never fails, the status byte says how it went.
pub fn rename_buffer(names: &[u8], count: usize, pattern: &[u8], replacement: &[u8]) -> Vec<u8> {
    let result = (|| {
        let names = std::str::from_utf8(names).map_err(|_| err(ERR_INPUT, "a name is not UTF-8 text"))?;
        let pattern = std::str::from_utf8(pattern).map_err(|_| err(ERR_INPUT, "the RegEx is not UTF-8 text"))?;
        let replacement =
            std::str::from_utf8(replacement).map_err(|_| err(ERR_INPUT, "the replacement is not UTF-8 text"))?;
        let list: Vec<&str> = if count == 0 { Vec::new() } else { names.split('\0').collect() };
        if list.len() != count {
            return Err(err(ERR_INPUT, format!("expected {count} names, got {}", list.len())));
        }
        rename(&list, pattern, replacement)
    })();
    match result {
        Ok(new) => {
            let mut out = Vec::with_capacity(1 + new.iter().map(|n| n.len() + 1).sum::<usize>());
            out.push(OK);
            for (i, n) in new.iter().enumerate() {
                if i > 0 {
                    out.push(0);
                }
                out.extend_from_slice(n.as_bytes());
            }
            out
        }
        Err(e) => {
            let mut out = Vec::with_capacity(1 + e.message.len());
            out.push(e.status);
            out.extend_from_slice(e.message.as_bytes());
            out
        }
    }
}

fn slice<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if ptr.is_null() || len == 0 {
        return &[];
    }
    unsafe { std::slice::from_raw_parts(ptr, len) }
}

/// C ABI: a blob (free with `blazer_blob_free`) whose data is the
/// [`rename_buffer`] answer; code 0 unless the call panicked (then the
/// data is a one-byte-status [`ERR_INPUT`] answer and the last error is set).
#[no_mangle]
pub extern "C" fn blazer_regex_rename(
    names: *const u8,
    names_len: usize,
    count: usize,
    pattern: *const u8,
    pattern_len: usize,
    replacement: *const u8,
    replacement_len: usize,
) -> *mut Blob {
    let data = catch_unwind(AssertUnwindSafe(|| {
        rename_buffer(slice(names, names_len), count, slice(pattern, pattern_len), slice(replacement, replacement_len))
    }))
    .unwrap_or_else(|_| {
        set_glue_error(22, "regex rename panicked");
        let mut out = vec![ERR_INPUT];
        out.extend_from_slice(b"RegEx failed");
        out
    });
    Box::into_raw(Box::new(Blob { code: 0, data }))
}

// ---------------------------------------------------------------------------
// JNI

/// The [`rename_buffer`] answer, or null when the arrays cannot be read.
#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeRegexRename(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    names: jbyteArray,
    count: jint,
    pattern: jbyteArray,
    replacement: jbyteArray,
) -> jbyteArray {
    catch_unwind(AssertUnwindSafe(|| {
        let read = |arr: jbyteArray| -> Option<Vec<u8>> {
            if arr.is_null() {
                return Some(Vec::new());
            }
            env.convert_byte_array(unsafe { JByteArray::from_raw(arr) }).ok()
        };
        let (Some(n), Some(p), Some(r)) = (read(names), read(pattern), read(replacement)) else {
            set_glue_error(22, "could not read the regex rename input");
            return std::ptr::null_mut();
        };
        let out = rename_buffer(&n, count.max(0) as usize, &p, &r);
        env.byte_array_from_slice(&out).map(|a| a.into_raw()).unwrap_or(std::ptr::null_mut())
    }))
    .unwrap_or_else(|_| {
        set_glue_error(22, "regex rename panicked");
        std::ptr::null_mut()
    })
}
