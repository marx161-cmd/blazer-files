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
//! The algorithm is written against [`CaseRenameOps`] so it is tested with a
//! simulated case-insensitive folder; the real operations are `renameat` in
//! one directory fd.

use rustix::io::Errno;

/// Whether two names differ only by letter case: Unicode lowercase when both
/// are UTF-8, ASCII otherwise.  Equal names are not a case variant.
pub fn is_case_variant(a: &[u8], b: &[u8]) -> bool {
    if a == b {
        return false;
    }
    match (std::str::from_utf8(a), std::str::from_utf8(b)) {
        (Ok(x), Ok(y)) => x.to_lowercase() == y.to_lowercase(),
        _ => a.eq_ignore_ascii_case(b),
    }
}

/// The directory operations the algorithm needs, all inside one folder.
pub trait CaseRenameOps {
    /// Plain `rename(from, to)` (may replace; here `to` is the same entry).
    fn rename(&mut self, from: &[u8], to: &[u8]) -> Result<(), Errno>;
    /// Rename that never replaces an existing `to`.
    fn rename_noreplace(&mut self, from: &[u8], to: &[u8]) -> Result<(), Errno>;
    /// Whether the folder holds an entry spelled exactly `name` (byte equal,
    /// as a directory read returns it).
    fn has_exact(&mut self, name: &[u8]) -> Result<bool, Errno>;
}

/// Why a case-only rename did not end under the new spelling.
#[derive(Debug, PartialEq, Eq)]
pub enum CaseRenameError {
    /// A step failed; the file is back under (or still under) its old name.
    Failed(Errno),
    /// The second step and the way back both failed: the file is intact under
    /// the temporary name.
    StrandedAs { tmp: Vec<u8>, errno: Errno },
    /// Every step succeeded and the storage still shows the old spelling.
    StorageKeptOldName,
}

/// Rename `from` to its case variant `to` in one folder, verified (see the
/// module doc).  `tmp` is a unique name in the same folder.
pub fn case_only_rename(
    ops: &mut dyn CaseRenameOps,
    from: &[u8],
    to: &[u8],
    tmp: &[u8],
) -> Result<(), CaseRenameError> {
    ops.rename(from, to).map_err(CaseRenameError::Failed)?;
    // A folder that cannot be read (write + search only) cannot be checked;
    // the rename itself reported success, so that stands.
    match (ops.has_exact(to), ops.has_exact(from)) {
        (Ok(false), Ok(true)) => {}
        // The new spelling is there; or neither is listed (a folder that
        // normalises names some other way), where nothing is safe to repair.
        _ => return Ok(()),
    }
    // The storage kept the old spelling: go through a name that cannot be
    // mistaken for either.
    ops.rename_noreplace(from, tmp).map_err(CaseRenameError::Failed)?;
    if let Err(e) = ops.rename_noreplace(tmp, to) {
        return match ops.rename_noreplace(tmp, from) {
            Ok(()) => Err(CaseRenameError::Failed(e)),
            Err(_) => Err(CaseRenameError::StrandedAs { tmp: tmp.to_vec(), errno: e }),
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
        calls: Vec<String>,
    }

    impl Folder {
        fn find(&self, n: &[u8]) -> Option<usize> {
            self.names.iter().position(|x| x == n || is_case_variant(x, n))
        }
    }

    impl CaseRenameOps for Folder {
        fn rename(&mut self, from: &[u8], to: &[u8]) -> Result<(), Errno> {
            self.calls.push(format!("rename {} {}", show(from), show(to)));
            let i = self.find(from).ok_or(Errno::NOENT)?;
            if let Some(j) = self.find(to) {
                if i == j {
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
        assert_eq!(e, CaseRenameError::StrandedAs { tmp: b".tmp".to_vec(), errno: Errno::IO });
        // Nothing was deleted: the data is under the temporary name.
        assert_eq!(f.names, [b".tmp".to_vec(), b"other".to_vec()]);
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
