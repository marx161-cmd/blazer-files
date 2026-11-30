//! Duplicate naming ("paste here", "keep both").
//!
//! Rules from study 4.5:
//! - insert ` (N)` before the extension;
//! - a known compression suffix keeps a second extension (`a.tar.gz` →
//!   `a (1).tar.gz`);
//! - an existing ` (N)` is parsed and incremented;
//! - increment until the name does not exist (byte based).

/// Compression suffixes that keep a second extension.
fn keeps_second_extension(ext: &[u8]) -> bool {
    matches!(ext, b"bz" | b"bz2" | b"gz" | b"sit" | b"xz" | b"Z")
}

/// Split `name` into (base, extension including the dot).
fn split_name(name: &[u8]) -> (&[u8], &[u8]) {
    let mut dot = match name.iter().rposition(|b| *b == b'.') {
        Some(i) if i > 0 => Some(i),
        _ => None,
    };
    if let Some(i) = dot {
        if keeps_second_extension(&name[i + 1..]) {
            if let Some(prev) = name[..i].iter().rposition(|b| *b == b'.') {
                if prev > 0 {
                    dot = Some(prev);
                }
            }
        }
    }
    match dot {
        Some(i) => (&name[..i], &name[i..]),
        None => (name, &[]),
    }
}

/// Parse a trailing ` (N)` on `base`, returning the prefix and N.
fn strip_counter(base: &[u8]) -> (&[u8], Option<u32>) {
    if !base.ends_with(b")") {
        return (base, None);
    }
    let open = match base[..base.len() - 1].iter().rposition(|b| *b == b'(') {
        Some(i) => i,
        None => return (base, None),
    };
    let digits = &base[open + 1..base.len() - 1];
    if digits.is_empty() || !digits.iter().all(|b| b.is_ascii_digit()) {
        return (base, None);
    }
    // The space before '(' is part of the suffix.
    if open == 0 || base[open - 1] != b' ' {
        return (base, None);
    }
    let n = std::str::from_utf8(digits).ok().and_then(|s| s.parse::<u32>().ok());
    match n {
        Some(n) => (&base[..open - 1], Some(n)),
        None => (base, None),
    }
}

/// Build a name that does not exist according to `exists`.
pub fn duplicate_name<F>(name: &[u8], exists: F) -> Vec<u8>
where
    F: Fn(&[u8]) -> bool,
{
    let (base, ext) = split_name(name);
    let (stem, start) = strip_counter(base);
    let mut n = start.map(|v| v.saturating_add(1)).unwrap_or(1).max(1);
    let mut attempts = 0u32;
    loop {
        let candidate = build(stem, n, ext);
        if !exists(&candidate) {
            return candidate;
        }
        attempts += 1;
        if attempts > 100_000 {
            // Pathological directory: still terminate with a deterministic name.
            return build_with_suffix(stem, b" (copy)", ext);
        }
        if n == u32::MAX {
            // Cannot increment past u32::MAX: change the stem instead.
            return build_with_suffix(stem, b" (max)", ext);
        }
        n = n.saturating_add(1);
    }
}

/// NAME_MAX on Linux is 255 bytes; the suffix and extension are reserved and
/// the stem is truncated so a long name does not become ENAMETOOLONG.
const NAME_MAX: usize = 255;

fn build_with_suffix(stem: &[u8], suffix: &[u8], ext: &[u8]) -> Vec<u8> {
    let reserve = suffix.len() + ext.len();
    let allowed = NAME_MAX.saturating_sub(reserve).max(1);
    let mut out = Vec::with_capacity(allowed + reserve);
    out.extend_from_slice(&stem[..stem.len().min(allowed)]);
    out.extend_from_slice(suffix);
    out.extend_from_slice(ext);
    out
}

fn build(stem: &[u8], n: u32, ext: &[u8]) -> Vec<u8> {
    build_with_suffix(stem, format!(" ({n})").as_bytes(), ext)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &[u8]) -> bool {
        false
    }

    #[test]
    fn basic_increment() {
        assert_eq!(duplicate_name(b"a.txt", none), b"a (1).txt");
        assert_eq!(duplicate_name(b"a (1).txt", none), b"a (2).txt");
        assert_eq!(duplicate_name(b"a (41).txt", none), b"a (42).txt");
    }

    #[test]
    fn compression_suffix_keeps_second_extension() {
        assert_eq!(duplicate_name(b"a.tar.gz", none), b"a (1).tar.gz");
        assert_eq!(duplicate_name(b"a.tar.bz2", none), b"a (1).tar.bz2");
        assert_eq!(duplicate_name(b"a.gz", none), b"a (1).gz");
        // 'Z' is case sensitive in the rule; `.z` is just an extension.
        assert_eq!(duplicate_name(b"a.tar.Z", none), b"a (1).tar.Z");
    }

    #[test]
    fn dotfiles_and_no_extension() {
        assert_eq!(duplicate_name(b".bashrc", none), b".bashrc (1)");
        assert_eq!(duplicate_name(b".config.json", none), b".config (1).json");
        assert_eq!(duplicate_name(b"README", none), b"README (1)");
        assert_eq!(duplicate_name(b"dir.d", none), b"dir (1).d");
    }

    #[test]
    fn skips_existing_names() {
        let taken = [b"a (1).txt".to_vec(), b"a (2).txt".to_vec()];
        let exists = |n: &[u8]| taken.iter().any(|t| t == n);
        assert_eq!(duplicate_name(b"a.txt", exists), b"a (3).txt");
    }

    #[test]
    fn counter_near_u32_max_terminates() {
        let name = b"a (4294967294).txt";
        let r = duplicate_name(name, none);
        assert_eq!(r, b"a (4294967295).txt");
        // That one exists: the function must still terminate.
        let exists = |n: &[u8]| n == b"a (4294967295).txt";
        let r = duplicate_name(name, exists);
        assert_eq!(r, b"a (max).txt");
    }

    #[test]
    fn long_names_are_truncated_to_name_max() {
        let long = vec![b'x'; 255];
        let r = duplicate_name(&long, none);
        assert!(r.len() <= 255, "len {}", r.len());
        assert!(r.ends_with(b" (1)"));
        // With an extension the whole candidate still fits.
        let mut name = vec![b'y'; 250];
        name.extend_from_slice(b".tar.gz");
        let r = duplicate_name(&name, none);
        assert!(r.len() <= 255, "len {}", r.len());
        assert!(r.ends_with(b" (1).tar.gz"));
    }

    #[test]
    fn invalid_utf8_names_work() {
        let name = b"\xff\xfe.txt";
        let r = duplicate_name(name, none);
        assert_eq!(r, b"\xff\xfe (1).txt");
    }
}
