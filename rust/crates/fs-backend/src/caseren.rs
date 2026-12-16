//! Case-only rename (`a` -> `A`) on storage that may ignore it.
//!
//! On case-insensitive storage the old and the new name are the same entry, so
//! `rename(a, A)` is a rename of a file onto itself.  Linux casefold (ext4,
//! f2fs) and vfat change the stored name; a FUSE layer such as Android's
//! `/sdcard` can instead answer "success" and keep the old spelling, so the
//! user's rename silently does nothing (round-3 item 2).
//!
//! [`case_only_rename`] renames, then **reads the directory** to see which
//! spelling it really holds.  If the old one survived it takes a two-step path
//! through a unique hidden name in the same folder (`a` -> tmp -> `A`; after
//! the first step the old name is gone, so the second cannot meet it), and
//! moves the file back to its old name if the second step fails.  The file is
//! never removed: at every point it exists under the old, the temporary or the
//! new name, and an error names the temporary one if the way back failed too.
//!
//! ## The temporary name
//!
//! The temporary name carries the original name, so a crash between the two
//! steps leaves a file a human (and our code) can put back:
//!
//! ```text
//! .blazer-case-<pid>-<seq>-<original name>        the whole original name
//! .blazer-case-<pid>-<seq>~<head>~<tail>          shortened (see below)
//! ```
//!
//! `<pid>` is the creating process, `<seq>` a per-process counter (both
//! decimal).  A name longer than [`NAME_MAX`] (255 bytes, the limit of every
//! filesystem we write to) keeps the start of the original and its last
//! [`TAIL_KEEP`] bytes (the extension stays readable), joined by `~`, and the
//! separator after `<seq>` is `~` instead of `-`: such a file is never
//! restored automatically, because the original name is not known exactly.
//! Cuts respect UTF-8 character boundaries when the name is UTF-8.
//! [`parse_case_temp`] reads the format back; [`may_recover`] says whether
//! no case rename of this process (or a live other process) is still using
//! the file.  `fs-local` restores such a file under its original name when a
//! listing or a case rename in that folder sees it and the name is free; the
//! SFTP backend records it as a leftover of the failed call.
//!
//! The algorithm is written against [`CaseRenameOps`] so it is tested with a
//! simulated case-insensitive folder.  `fs-local` runs it with `renameat` in
//! one directory fd, `fs-net`'s SFTP backend with SFTP renames and a listing
//! (an SFTP server on case-insensitive storage refuses `rename(a, A)` outright:
//! OpenSSH's plain rename is `link` + `unlink`, and the link finds `a`).

/// Whether two names differ only by letter case.  Equal names are not a
/// case variant.
///
/// UTF-8 names compare by `to_uppercase().to_lowercase()`, which follows
/// Unicode's *full* case folding where `to_lowercase` alone does not: the
/// one-to-many folds (`ß` ~ `SS`, `ﬁ` ~ `FI`) and the final sigma (`ς` ~
/// `σ` ~ `Σ`).  No folding crate is in the dependency tree; this is close to
/// `CaseFolding.txt` C+F, and a false positive is harmless because every
/// caller then proves the two names are the same entry (same inode locally,
/// attributes + listing on SFTP).  Non-UTF-8 names: ASCII case only.
pub fn is_case_variant(a: &[u8], b: &[u8]) -> bool {
    if a == b {
        return false;
    }
    match (std::str::from_utf8(a), std::str::from_utf8(b)) {
        (Ok(x), Ok(y)) => fold(x) == fold(y),
        _ => a.eq_ignore_ascii_case(b),
    }
}

fn fold(s: &str) -> String {
    s.to_uppercase().to_lowercase()
}

/// The longest file name (bytes) the temporary name may have.
pub const NAME_MAX: usize = 255;
/// How many trailing bytes of a too-long original name are kept.
pub const TAIL_KEEP: usize = 64;
/// Prefix of every case-rename temporary name.
pub const CASE_TEMP_PREFIX: &[u8] = b".blazer-case-";

static CASE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static IN_FLIGHT: std::sync::Mutex<Vec<Vec<u8>>> = std::sync::Mutex::new(Vec::new());

/// A fresh temporary name for a case rename of `original` (format in the
/// module doc).
pub fn case_temp_name(original: &[u8]) -> Vec<u8> {
    let seq = CASE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    case_temp_name_with(std::process::id(), seq, original)
}

fn case_temp_name_with(pid: u32, seq: u64, original: &[u8]) -> Vec<u8> {
    let mut out = CASE_TEMP_PREFIX.to_vec();
    out.extend_from_slice(format!("{pid}-{seq}").as_bytes());
    if out.len() + 1 + original.len() <= NAME_MAX {
        out.push(b'-');
        out.extend_from_slice(original);
        return out;
    }
    // Shortened: <head>~<tail>, the tail keeps the extension.
    out.push(b'~');
    let utf8 = std::str::from_utf8(original).ok();
    let mut tail_at = original.len().saturating_sub(TAIL_KEEP);
    if let Some(s) = utf8 {
        while !s.is_char_boundary(tail_at) {
            tail_at += 1;
        }
    }
    let tail = &original[tail_at..];
    let room = NAME_MAX - out.len() - 1 - tail.len();
    let mut head_end = room.min(tail_at);
    if let Some(s) = utf8 {
        while !s.is_char_boundary(head_end) {
            head_end -= 1;
        }
    }
    out.extend_from_slice(&original[..head_end]);
    out.push(b'~');
    out.extend_from_slice(tail);
    out
}

/// A case-rename temporary name, read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseTemp {
    pub pid: u32,
    /// The exact original name; `None` when the name had to be shortened.
    pub original: Option<Vec<u8>>,
}

/// Parse a name of exactly the format [`case_temp_name`] makes; anything
/// else (another tool's file, a user's file that merely starts with the
/// prefix) is `None` and must never be touched.
pub fn parse_case_temp(name: &[u8]) -> Option<CaseTemp> {
    let rest = name.strip_prefix(CASE_TEMP_PREFIX)?;
    let digits = |s: &[u8]| -> Option<(u64, usize)> {
        let n = s.iter().take_while(|c| c.is_ascii_digit()).count();
        if n == 0 || n > 20 {
            return None;
        }
        Some((std::str::from_utf8(&s[..n]).ok()?.parse().ok()?, n))
    };
    let (pid, n) = digits(rest)?;
    let pid = u32::try_from(pid).ok()?;
    let rest = rest.get(n..)?.strip_prefix(b"-")?;
    let (_seq, n) = digits(rest)?;
    let (sep, original) = rest.get(n..)?.split_first()?;
    if original.is_empty() || original.contains(&b'/') || original.contains(&0) {
        return None;
    }
    match sep {
        b'-' if original != b"." && original != b".." => {
            Some(CaseTemp { pid, original: Some(original.to_vec()) })
        }
        b'~' if original.contains(&b'~') => Some(CaseTemp { pid, original: None }),
        _ => None,
    }
}

/// Whether nothing still uses the temporary `name`: not a case rename of
/// this process in flight, and (made by another process) that process is
/// gone.  Another process whose `/proc` entry this one cannot see (Android
/// hides other apps' processes) counts as gone; the worst case is a restore
/// in the middle of its two microsecond steps, after which that rename
/// reports an error while the file sits under its original name.
pub fn may_recover(name: &[u8], t: &CaseTemp) -> bool {
    if t.pid == std::process::id() {
        let set = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        return !set.iter().any(|n| n == name);
    }
    !std::path::Path::new(&format!("/proc/{}", t.pid)).exists()
}

/// Marks a temporary name as used by a case rename of this process.
struct InFlight(Vec<u8>);

impl InFlight {
    fn new(name: &[u8]) -> Self {
        IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner()).push(name.to_vec());
        InFlight(name.to_vec())
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        let mut set = IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = set.iter().position(|n| *n == self.0) {
            set.swap_remove(i);
        }
    }
}

/// The directory operations the algorithm needs, all inside one folder.
pub trait CaseRenameOps {
    type Error;
    /// Plain `rename(from, to)` (may replace; here `to` is the same entry).
    fn rename(&mut self, from: &[u8], to: &[u8]) -> Result<(), Self::Error>;
    /// Rename that never replaces an existing `to`.
    fn rename_noreplace(&mut self, from: &[u8], to: &[u8]) -> Result<(), Self::Error>;
    /// Whether the folder holds an entry spelled exactly `name` (byte equal,
    /// as a directory read returns it).
    fn has_exact(&mut self, name: &[u8]) -> Result<bool, Self::Error>;
}

/// Why a case-only rename did not end under the new spelling.
#[derive(Debug, PartialEq, Eq)]
pub enum CaseRenameError<E> {
    /// A step failed; the file is back under (or still under) its old name.
    Failed(E),
    /// The second step and the way back both failed: the file is intact under
    /// the temporary name.
    StrandedAs { tmp: Vec<u8>, error: E },
    /// Every step succeeded and the storage still shows the old spelling.
    StorageKeptOldName,
}

/// Rename `from` to its case variant `to` in one folder, verified (see the
/// module doc).  `tmp` is a unique name in the same folder.
///
/// A refused first rename also takes the two-step path (the refusal changed
/// nothing); if the first step of that is refused too, the original error is
/// returned.
pub fn case_only_rename<O: CaseRenameOps + ?Sized>(
    ops: &mut O,
    from: &[u8],
    to: &[u8],
    tmp: &[u8],
) -> Result<(), CaseRenameError<O::Error>> {
    let first = ops.rename(from, to);
    if first.is_ok() {
        // A folder that cannot be read (write + search only) cannot be
        // checked; the rename itself reported success, so that stands.
        match (ops.has_exact(to), ops.has_exact(from)) {
            (Ok(false), Ok(true)) => {}
            // The new spelling is there; or neither is listed (a folder that
            // normalises names some other way): nothing is safe to repair.
            _ => return Ok(()),
        }
    }
    // The storage kept (or refused to change) the old spelling: go through a
    // name that cannot be mistaken for either.  While this runs, no recovery
    // of this process restores `tmp` behind its back.
    let _in_flight = InFlight::new(tmp);
    if let Err(e) = ops.rename_noreplace(from, tmp) {
        return Err(CaseRenameError::Failed(match first {
            Err(orig) => orig,
            Ok(()) => e,
        }));
    }
    if let Err(e) = ops.rename_noreplace(tmp, to) {
        return match ops.rename_noreplace(tmp, from) {
            Ok(()) => Err(CaseRenameError::Failed(e)),
            Err(_) => Err(CaseRenameError::StrandedAs { tmp: tmp.to_vec(), error: e }),
        };
    }
    if ops.has_exact(to).map_err(CaseRenameError::Failed)? {
        Ok(())
    } else {
        Err(CaseRenameError::StorageKeptOldName)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Errno {
        NOENT,
        EXIST,
        IO,
    }

    /// A folder with case-insensitive lookup.  `sticky` models a FUSE layer
    /// that answers a rename of an entry onto itself with success and keeps
    /// the stored spelling; `fail_into` makes a no-replace rename into that
    /// exact name fail; `fail_back` makes the way back fail.
    #[derive(Default)]
    struct Folder {
        names: Vec<Vec<u8>>,
        sticky: bool,
        fail_into: Option<Vec<u8>>,
        fail_back: bool,
        /// Plain rename of an entry onto its own case variant is refused
        /// (OpenSSH's link-based SFTP rename on case-insensitive storage).
        refuse_self: bool,
        calls: Vec<String>,
    }

    impl Folder {
        fn find(&self, n: &[u8]) -> Option<usize> {
            self.names.iter().position(|x| x == n || is_case_variant(x, n))
        }
    }

    impl CaseRenameOps for Folder {
        type Error = Errno;

        fn rename(&mut self, from: &[u8], to: &[u8]) -> Result<(), Errno> {
            self.calls.push(format!("rename {} {}", show(from), show(to)));
            let i = self.find(from).ok_or(Errno::NOENT)?;
            if let Some(j) = self.find(to) {
                if i == j {
                    if self.refuse_self {
                        return Err(Errno::EXIST);
                    }
                    if !self.sticky {
                        self.names[i] = to.to_vec();
                    }
                    return Ok(());
                }
                self.names.remove(j);
            }
            let i = self.find(from).unwrap();
            self.names[i] = to.to_vec();
            Ok(())
        }

        fn rename_noreplace(&mut self, from: &[u8], to: &[u8]) -> Result<(), Errno> {
            self.calls.push(format!("noreplace {} {}", show(from), show(to)));
            if self.fail_into.as_deref() == Some(to) {
                // After the first refusal the way back is the next call.
                self.fail_into = None;
                if self.fail_back {
                    self.fail_into = Some(b"a".to_vec());
                }
                return Err(Errno::IO);
            }
            let i = self.find(from).ok_or(Errno::NOENT)?;
            if self.find(to).is_some() {
                return Err(Errno::EXIST);
            }
            self.names[i] = to.to_vec();
            Ok(())
        }

        fn has_exact(&mut self, name: &[u8]) -> Result<bool, Errno> {
            Ok(self.names.iter().any(|n| n == name))
        }
    }

    fn show(b: &[u8]) -> String {
        String::from_utf8_lossy(b).into_owned()
    }

    fn folder(sticky: bool) -> Folder {
        Folder { names: vec![b"a".to_vec(), b"other".to_vec()], sticky, ..Default::default() }
    }

    #[test]
    fn case_variants() {
        assert!(is_case_variant(b"a.txt", b"A.TXT"));
        assert!(is_case_variant("straße".as_bytes(), "STRAßE".as_bytes()));
        // Full case folding (review nit): one-to-many folds and final sigma
        // took the old silent path with `to_lowercase` alone.
        assert!(is_case_variant("straße".as_bytes(), "STRASSE".as_bytes()));
        assert!(is_case_variant("ﬁle".as_bytes(), "FILE".as_bytes()));
        assert!(is_case_variant("ΟΔΟΣ".as_bytes(), "οδος".as_bytes()));
        assert!(is_case_variant("οδοσ".as_bytes(), "ΟΔΟΣ".as_bytes()));
        assert!(!is_case_variant("straße".as_bytes(), "strase".as_bytes()));
        assert!(is_case_variant("Ärger".as_bytes(), "ärger".as_bytes()));
        assert!(!is_case_variant(b"a", b"a"));
        assert!(!is_case_variant(b"a", b"b"));
        assert!(is_case_variant(b"\xffA", b"\xffa"));
    }

    #[test]
    fn storage_that_honours_the_rename_takes_one_step() {
        let mut f = folder(false);
        case_only_rename(&mut f, b"a", b"A", b".tmp").unwrap();
        assert_eq!(f.names, [b"A".to_vec(), b"other".to_vec()]);
        assert_eq!(f.calls, ["rename a A"]);
    }

    #[test]
    fn storage_that_keeps_the_old_name_gets_the_two_step_rename() {
        // The defect: rename() said success and the folder still said `a`.
        let mut f = folder(true);
        case_only_rename(&mut f, b"a", b"A", b".tmp").unwrap();
        assert_eq!(f.names, [b"A".to_vec(), b"other".to_vec()]);
        assert_eq!(f.calls, ["rename a A", "noreplace a .tmp", "noreplace .tmp A"]);
    }

    #[test]
    fn a_failed_second_step_puts_the_file_back_under_its_old_name() {
        let mut f = folder(true);
        f.fail_into = Some(b"A".to_vec());
        let e = case_only_rename(&mut f, b"a", b"A", b".tmp").unwrap_err();
        assert_eq!(e, CaseRenameError::Failed(Errno::IO));
        assert_eq!(f.names, [b"a".to_vec(), b"other".to_vec()]);
    }

    #[test]
    fn a_failed_way_back_reports_where_the_file_is() {
        let mut f = folder(true);
        f.fail_into = Some(b"A".to_vec());
        f.fail_back = true;
        let e = case_only_rename(&mut f, b"a", b"A", b".tmp").unwrap_err();
        assert_eq!(e, CaseRenameError::StrandedAs { tmp: b".tmp".to_vec(), error: Errno::IO });
        // Nothing was deleted: the data is under the temporary name.
        assert_eq!(f.names, [b".tmp".to_vec(), b"other".to_vec()]);
    }

    #[test]
    fn a_refused_self_rename_goes_through_the_temp_name() {
        // An SFTP server on case-insensitive storage answers rename(a, A)
        // with "exists"; the two-step path still gets the new spelling.
        let mut f = folder(false);
        f.refuse_self = true;
        case_only_rename(&mut f, b"a", b"A", b".tmp").unwrap();
        assert_eq!(f.names, [b"A".to_vec(), b"other".to_vec()]);
        assert_eq!(f.calls, ["rename a A", "noreplace a .tmp", "noreplace .tmp A"]);
    }

    #[test]
    fn a_refusal_everywhere_reports_the_first_error_and_changes_nothing() {
        let mut f = folder(false);
        f.refuse_self = true;
        f.fail_into = Some(b".tmp".to_vec());
        let e = case_only_rename(&mut f, b"a", b"A", b".tmp").unwrap_err();
        assert_eq!(e, CaseRenameError::Failed(Errno::EXIST));
        assert_eq!(f.names, [b"a".to_vec(), b"other".to_vec()]);
    }

    #[test]
    fn the_temporary_name_carries_the_original_name() {
        let t = case_temp_name_with(4242, 7, b"Report 2026.pdf");
        assert_eq!(t, b".blazer-case-4242-7-Report 2026.pdf");
        assert_eq!(
            parse_case_temp(&t),
            Some(CaseTemp { pid: 4242, original: Some(b"Report 2026.pdf".to_vec()) })
        );
        // A name that starts with dashes or digits survives the round trip.
        let t = case_temp_name_with(1, 2, b"-3-x");
        assert_eq!(parse_case_temp(&t).unwrap().original.as_deref(), Some(&b"-3-x"[..]));
        // Fresh names differ.
        assert_ne!(case_temp_name(b"a"), case_temp_name(b"a"));
    }

    #[test]
    fn a_long_name_is_shortened_within_the_limit_and_never_auto_restored() {
        let long = format!("{}{}.jpeg", "ä".repeat(150), "x".repeat(20));
        assert!(long.len() > NAME_MAX);
        let t = case_temp_name_with(u32::MAX, u64::MAX, long.as_bytes());
        assert!(t.len() <= NAME_MAX, "{}", t.len());
        let s = std::str::from_utf8(&t).expect("cut on character boundaries");
        assert!(s.ends_with("xxxxxxxxxxxxxxxxxxxx.jpeg"), "{s}");
        assert!(s.starts_with(".blazer-case-4294967295-18446744073709551615~ää"), "{s}");
        assert_eq!(parse_case_temp(&t), Some(CaseTemp { pid: u32::MAX, original: None }));
        // Exactly at the limit: not shortened.
        let prefix = case_temp_name_with(1, 1, b"").len();
        let fits = vec![b'a'; NAME_MAX - prefix];
        let t = case_temp_name_with(1, 1, &fits);
        assert_eq!(t.len(), NAME_MAX);
        assert_eq!(parse_case_temp(&t).unwrap().original, Some(fits));
    }

    #[test]
    fn only_our_exact_format_parses() {
        for n in [
            &b".blazer-case-"[..],
            b".blazer-case-1-2",
            b".blazer-case-1-2-",
            b".blazer-case-x-2-a",
            b".blazer-case-1-2-.",
            b".blazer-case-1-2-..",
            b".blazer-case-1-2~nohead",
            b".blazer-case-1--a",
            b".blazer-tmp-1-2-3",
            b"blazer-case-1-2-a",
            b".blazer-case-99999999999-2-a",
        ] {
            assert_eq!(parse_case_temp(n), None, "{}", show(n));
        }
    }

    #[test]
    fn a_rename_in_flight_is_not_recoverable() {
        let tmp = case_temp_name(b"a");
        let t = parse_case_temp(&tmp).unwrap();
        assert!(may_recover(&tmp, &t));
        {
            let _g = InFlight::new(&tmp);
            assert!(!may_recover(&tmp, &t));
        }
        assert!(may_recover(&tmp, &t));
        // Another live process (pid 1 always exists): not ours to touch.
        assert!(!may_recover(b"x", &CaseTemp { pid: 1, original: Some(b"a".to_vec()) }));
    }

    #[test]
    fn the_other_entry_is_never_touched() {
        for sticky in [false, true] {
            let mut f = folder(sticky);
            case_only_rename(&mut f, b"a", b"A", b".tmp").unwrap();
            assert!(f.names.contains(&b"other".to_vec()));
            assert_eq!(f.names.len(), 2);
        }
    }
}
