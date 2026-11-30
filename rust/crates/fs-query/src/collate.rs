//! Natural sort keys (a port of the behaviour of GLib's
//! `g_utf8_collate_key_for_filename`), behind a trait so a real locale
//! collator (ICU4X) can replace [`SimpleCollator`] later.

/// Pluggable name collation.
pub trait Collator: Send + Sync {
    /// A byte string whose lexicographic order is the desired name order.
    fn key(&self, name: &[u8]) -> Vec<u8>;
}

/// Unicode simple case folding + GLib digit sentinels.  Locale-independent.
#[derive(Debug, Default, Clone, Copy)]
pub struct SimpleCollator;

impl Collator for SimpleCollator {
    fn key(&self, name: &[u8]) -> Vec<u8> {
        natural_key(name)
    }
}

/// Sentinel bytes that sort before every text byte.
const DIGIT_SENTINEL: [u8; 4] = [0x01, 0x01, 0x01, 0x02];

/// Build the natural-order key for a file name.
///
/// - digit runs are encoded as a sentinel, one `:` per digit, then the digits
///   with leading zeros removed; each run's leading-zero count is appended at
///   the end so `1 < 01 < 001` deterministically;
/// - text is lowercased with Unicode simple case folding;
/// - invalid UTF-8 falls back to per-byte ASCII folding, so such names still
///   sort deterministically.
pub fn natural_key(name: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(name.len() + 8);
    let mut zero_counts: Vec<u8> = Vec::new();

    if let Ok(s) = std::str::from_utf8(name) {
        let chars: Vec<char> = s.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c.is_ascii_digit() {
                let start = i;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                let run: Vec<u8> = chars[start..i].iter().map(|c| *c as u8).collect();
                push_digit_run(&mut out, &run, &mut zero_counts);
            } else {
                for lc in c.to_lowercase() {
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(lc.encode_utf8(&mut buf).as_bytes());
                }
                i += 1;
            }
        }
    } else {
        let mut i = 0;
        while i < name.len() {
            let b = name[i];
            if b.is_ascii_digit() {
                let start = i;
                while i < name.len() && name[i].is_ascii_digit() {
                    i += 1;
                }
                push_digit_run(&mut out, &name[start..i], &mut zero_counts);
            } else {
                out.push(b.to_ascii_lowercase());
                i += 1;
            }
        }
    }

    out.extend_from_slice(&zero_counts);
    out
}

fn push_digit_run(out: &mut Vec<u8>, run: &[u8], zero_counts: &mut Vec<u8>) {
    out.extend_from_slice(&DIGIT_SENTINEL);
    // One ':' for every digit after the first: a longer number compares after
    // a shorter one with the same prefix ('9' < '10', '99' < '100').
    out.extend(std::iter::repeat_n(b':', run.len().saturating_sub(1)));
    let mut zeros = 0usize;
    let mut idx = 0;
    while idx < run.len() && run[idx] == b'0' {
        zeros += 1;
        idx += 1;
    }
    out.extend_from_slice(&run[idx..]);
    zero_counts.push(zeros.min(255) as u8);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn less(a: &str, b: &str) -> bool {
        natural_key(a.as_bytes()) < natural_key(b.as_bytes())
    }

    #[test]
    fn numbers_sort_naturally() {
        assert!(less("file2", "file10"));
        assert!(less("file9", "file10"));
        assert!(less("file99", "file100"));
        assert!(less("a1b", "a2b"));
        assert!(less("a1b", "a1b2"));
        assert!(less("2", "10"));
        assert!(less("9", "10"));
        assert!(!less("file10", "file2"));
    }

    #[test]
    fn leading_zeros_are_deterministic() {
        assert!(less("1", "01"));
        assert!(less("01", "001"));
        assert!(less("1", "001"));
        // Same zero count compares by the digits.
        assert!(less("01", "02"));
        assert!(!less("01", "1"));
    }

    #[test]
    fn case_folding() {
        assert_eq!(natural_key(b"ABC"), natural_key(b"abc"));
        assert!(less("Apple", "banana"));
        // Non-ASCII simple folding makes Ä sort with ä.
        assert_eq!(natural_key("Ä".as_bytes()), natural_key("ä".as_bytes()));
        assert_eq!(natural_key("É".as_bytes()), natural_key("é".as_bytes()));
    }

    #[test]
    fn invalid_utf8_is_deterministic() {
        let a = natural_key(b"\xff\xfe2");
        let b = natural_key(b"\xff\xfe10");
        assert!(a < b);
        assert_eq!(a, natural_key(b"\xff\xfe2"));
        assert_ne!(natural_key(b"\xff"), natural_key(b"\xfe"));
    }

    #[test]
    fn digit_run_boundaries() {
        // A name that is only digits.
        assert!(less("0", "1"));
        assert!(less("0", "00"));
        assert!(less("00", "000"));
        assert!(less("a1", "a1a"));
        // Equal numeric value, different zero padding: the appended zero count
        // breaks the tie deterministically.
        assert!(less("a1", "a01"));
        assert!(less("a01", "a001"));
    }
}
