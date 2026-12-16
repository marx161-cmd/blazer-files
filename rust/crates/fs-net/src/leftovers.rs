//! The SFTP backend's book of files an interrupted multi-step operation left
//! on the server (round-3 item 5, review fixes): the `.blazer-bak-*` of a
//! fallback replace, and the `.blazer-case-*` temporary of a two-step case
//! rename.  [`LeftoverBook::settle`] resolves them after a later successful
//! call.
//!
//! Safety rules:
//! * Nothing is deleted unless this process saw the publish succeed **and**
//!   the target is there now (the backup is then provably the superseded old
//!   version).
//! * A superseded backup whose target is missing is **kept**, never restored:
//!   the target went away after the publish (the user deleted or renamed the
//!   new file, or a second replace of it is between its two renames), so
//!   putting the old version back would resurrect a stale file.  It stays a
//!   visible leftover and is listed in [`LeftoverBook::kept`].
//! * A record whose names have a replace (or case rename) in flight in this
//!   process is skipped; it is settled after that operation finished.  A
//!   replace that starts while a settle works on its target waits for it
//!   ([`LeftoverBook::busy`]), so a settle never acts on a stale check.

use std::collections::{HashMap, HashSet};
use std::sync::{Condvar, Mutex};

/// What kind of leftover, and what the settle must know about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LeftoverKind {
    /// A fallback replace's backup of the old `target`.  `superseded`: the
    /// publish (`from` -> `target`) returned success, so the backup is the old
    /// version the replace was asked to drop.
    Backup { superseded: bool },
    /// A two-step case rename's temporary name (`old` -> tmp -> `target`)
    /// that neither the second step nor the way back reached.
    CaseTemp { old: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Leftover {
    /// The file on the server (`.blazer-bak-*` / `.blazer-case-*`).
    pub file: String,
    /// The name the operation was publishing.
    pub target: String,
    pub kind: LeftoverKind,
}

impl Leftover {
    /// The names a concurrent operation could be changing.
    fn names(&self) -> Vec<&str> {
        let mut v = vec![self.file.as_str(), self.target.as_str()];
        if let LeftoverKind::CaseTemp { old } = &self.kind {
            v.push(old.as_str());
        }
        v
    }
}

/// What to do with one leftover, from what the server shows now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Settle {
    /// The leftover file is gone already: nothing to do.
    Forget,
    /// Put the file back under this name (it is the only copy).
    Restore(String),
    /// Provably the superseded old version: delete it.
    Delete,
    /// Not provable either way: keep the file on the server, stop tracking
    /// it, remember that it was left.
    Keep,
}

/// The decision table.  `exists` answers for the names of `rec`.
pub(crate) fn settle_action(rec: &Leftover, file: bool, target: bool, old: bool) -> Settle {
    if !file {
        return Settle::Forget;
    }
    match &rec.kind {
        // Target missing and the publish never succeeded: the backup is the
        // only copy.
        LeftoverKind::Backup { superseded: false } if !target => Settle::Restore(rec.target.clone()),
        // Target missing after a publish that succeeded: the target went away
        // later (or a second replace is in its gap).  Never restore an old
        // version, never delete it.
        LeftoverKind::Backup { superseded: true } if !target => Settle::Keep,
        LeftoverKind::Backup { superseded: true } => Settle::Delete,
        // Both there, the publish's outcome unknown.
        LeftoverKind::Backup { superseded: false } => Settle::Keep,
        // A stranded case rename: back under the original name, but only
        // when neither spelling is taken (case-insensitive storage answers
        // for both names alike; a case-sensitive one may have a new file).
        LeftoverKind::CaseTemp { old: old_name } if !target && !old => Settle::Restore(old_name.clone()),
        LeftoverKind::CaseTemp { .. } => Settle::Keep,
    }
}

/// The server operations a settle needs.  `None` / `false` = the step
/// failed (the record stays for the next call).
pub(crate) trait SettleIo {
    fn exists(&mut self, path: &str) -> Option<bool>;
    /// Rename that must not replace (the caller checked `to` is missing).
    fn rename(&mut self, from: &str, to: &str) -> bool;
    fn remove(&mut self, path: &str) -> bool;
}

#[derive(Default)]
struct State {
    pending: Vec<Leftover>,
    /// Names with an operation in flight (count per name).
    busy: HashMap<String, usize>,
    /// Names a settle is working on right now.
    settling: HashSet<String>,
    /// Leftover files kept on the server on purpose.
    kept: Vec<String>,
}

#[derive(Default)]
pub(crate) struct LeftoverBook {
    st: Mutex<State>,
    cv: Condvar,
}

/// Marks names busy for as long as it lives.
pub(crate) struct BusyGuard<'a> {
    book: &'a LeftoverBook,
    names: Vec<String>,
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        let mut st = self.book.lock();
        for n in &self.names {
            if let Some(c) = st.busy.get_mut(n) {
                *c -= 1;
                if *c == 0 {
                    st.busy.remove(n);
                }
            }
        }
        drop(st);
        self.book.cv.notify_all();
    }
}

impl LeftoverBook {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn note(&self, rec: Leftover) {
        self.lock().pending.push(rec);
    }

    /// Mark `names` as changing.  Waits while a settle works on one of them
    /// (bounded by that settle's own request timeouts).
    pub fn busy(&self, names: &[&str]) -> BusyGuard<'_> {
        let mut st = self.lock();
        while names.iter().any(|n| st.settling.contains(*n)) {
            st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        for n in names {
            *st.busy.entry((*n).to_string()).or_insert(0) += 1;
        }
        BusyGuard { book: self, names: names.iter().map(|n| (*n).to_string()).collect() }
    }

    pub fn pending(&self) -> Vec<String> {
        self.lock().pending.iter().map(|l| l.file.clone()).collect()
    }

    pub fn kept(&self) -> Vec<String> {
        self.lock().kept.clone()
    }

    pub fn is_empty(&self) -> bool {
        self.lock().pending.is_empty()
    }

    /// Resolve every pending record whose names are not busy.  A record whose
    /// check or step fails stays for the next call.
    pub fn settle(&self, io: &mut dyn SettleIo) {
        let claimed: Vec<Leftover> = {
            let mut st = self.lock();
            if st.pending.is_empty() {
                return;
            }
            let all = std::mem::take(&mut st.pending);
            let mut claimed = Vec::new();
            for rec in all {
                let free = rec
                    .names()
                    .iter()
                    .all(|n| !st.busy.contains_key(*n) && !st.settling.contains(*n));
                if free {
                    for n in rec.names() {
                        st.settling.insert(n.to_string());
                    }
                    claimed.push(rec);
                } else {
                    st.pending.push(rec);
                }
            }
            claimed
        };
        for rec in claimed {
            let outcome = Self::settle_one(&rec, io);
            let mut st = self.lock();
            for n in rec.names() {
                st.settling.remove(n);
            }
            match outcome {
                Some(Settle::Keep) => st.kept.push(rec.file.clone()),
                Some(_) => {}
                None => st.pending.push(rec),
            }
            drop(st);
            self.cv.notify_all();
        }
    }

    /// `None` = a check or step failed.
    fn settle_one(rec: &Leftover, io: &mut dyn SettleIo) -> Option<Settle> {
        let file = io.exists(&rec.file)?;
        let target = if file { io.exists(&rec.target)? } else { false };
        let old = match &rec.kind {
            LeftoverKind::CaseTemp { old } if file && !target => io.exists(old)?,
            _ => false,
        };
        let action = settle_action(rec, file, target, old);
        let ok = match &action {
            Settle::Forget | Settle::Keep => true,
            Settle::Restore(to) => io.rename(&rec.file, to),
            Settle::Delete => io.remove(&rec.file),
        };
        ok.then_some(action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bak(file: &str, target: &str, superseded: bool) -> Leftover {
        Leftover { file: file.into(), target: target.into(), kind: LeftoverKind::Backup { superseded } }
    }

    /// A fake server: a set of names with contents.
    #[derive(Default)]
    struct Server {
        files: HashMap<String, String>,
        ops: Vec<String>,
    }

    impl SettleIo for Server {
        fn exists(&mut self, p: &str) -> Option<bool> {
            Some(self.files.contains_key(p))
        }
        fn rename(&mut self, a: &str, b: &str) -> bool {
            self.ops.push(format!("rename {a} {b}"));
            if self.files.contains_key(b) {
                return false;
            }
            match self.files.remove(a) {
                Some(v) => {
                    self.files.insert(b.into(), v);
                    true
                }
                None => false,
            }
        }
        fn remove(&mut self, p: &str) -> bool {
            self.ops.push(format!("remove {p}"));
            self.files.remove(p).is_some()
        }
    }

    fn server(files: &[(&str, &str)]) -> Server {
        Server { files: files.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(), ..Default::default() }
    }

    #[test]
    fn the_decision_table_never_restores_a_superseded_version() {
        let sup = bak("/.b", "/t", true);
        let unsure = bak("/.b", "/t", false);
        assert_eq!(settle_action(&sup, false, true, false), Settle::Forget);
        assert_eq!(settle_action(&unsure, false, false, false), Settle::Forget);
        // Target missing, publish never seen: the backup is the only copy.
        assert_eq!(settle_action(&unsure, true, false, false), Settle::Restore("/t".into()));
        // Target missing after a seen publish: the old version stays a
        // visible leftover, neither restored nor deleted (review fix).
        assert_eq!(settle_action(&sup, true, false, false), Settle::Keep);
        // Publish seen and target there: provably superseded.
        assert_eq!(settle_action(&sup, true, true, false), Settle::Delete);
        // Both there, outcome unknown: keep.
        assert_eq!(settle_action(&unsure, true, true, false), Settle::Keep);
    }

    #[test]
    fn scenario_a_a_deleted_new_file_does_not_bring_back_the_old_one() {
        // Fallback replace published "new"; the backup drop was lost.  Later
        // the user deleted /t.  The settle must not rename the old version
        // back under /t.
        let book = LeftoverBook::default();
        book.note(bak("/.blazer-bak-1", "/t", true));
        let mut s = server(&[("/.blazer-bak-1", "old")]);
        book.settle(&mut s);
        assert!(!s.files.contains_key("/t"), "the old version came back: {:?}", s.ops);
        assert_eq!(s.files.get("/.blazer-bak-1").map(String::as_str), Some("old"), "kept, not deleted");
        assert!(s.ops.is_empty(), "{:?}", s.ops);
        assert!(book.is_empty(), "no longer tracked");
        assert_eq!(book.kept(), ["/.blazer-bak-1"]);
    }

    #[test]
    fn scenario_b_a_settle_skips_a_target_with_a_replace_in_flight() {
        // Replace #1 left bak1 (superseded).  Replace #2 of the same target
        // is between rename(T, bak2) and rename(F, T): T is missing.
        let book = LeftoverBook::default();
        book.note(bak("/.bak1", "/t", true));
        let mut s = server(&[("/.bak1", "v1"), ("/.bak2", "v2"), ("/f", "v3")]);
        {
            let _replace2 = book.busy(&["/t"]);
            book.settle(&mut s);
            assert!(s.ops.is_empty(), "the settle touched a target in flight: {:?}", s.ops);
            assert_eq!(book.pending(), ["/.bak1"], "still tracked");
            // Replace #2 publishes and drops its backup.
            assert!(s.rename("/f", "/t"));
            assert!(s.remove("/.bak2"));
            s.ops.clear();
        }
        // After it finished, bak1 is provably superseded.
        book.settle(&mut s);
        assert_eq!(s.ops, ["remove /.bak1"]);
        assert_eq!(s.files.get("/t").map(String::as_str), Some("v3"), "the newest version stays visible");
        assert!(book.is_empty());
    }

    #[test]
    fn a_replace_waits_while_a_settle_works_on_its_target() {
        // The other half of the in-flight rule: a settle that already checked
        // T must not race a replace that starts now.
        struct Blocking<'a> {
            inner: Server,
            entered: std::sync::mpsc::Sender<()>,
            release: &'a std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
        }
        impl SettleIo for Blocking<'_> {
            fn exists(&mut self, p: &str) -> Option<bool> {
                let _ = self.entered.send(());
                let _ = self.release.lock().unwrap().recv();
                self.inner.exists(p)
            }
            fn rename(&mut self, a: &str, b: &str) -> bool {
                self.inner.rename(a, b)
            }
            fn remove(&mut self, p: &str) -> bool {
                self.inner.remove(p)
            }
        }
        let book = LeftoverBook::default();
        book.note(bak("/.bak1", "/t", true));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = std::sync::Mutex::new(release_rx);
        let order = std::sync::Mutex::new(Vec::new());
        std::thread::scope(|sc| {
            let (book, order, release_rx) = (&book, &order, &release_rx);
            sc.spawn(move || {
                let mut io = Blocking {
                    inner: server(&[("/.bak1", "v1"), ("/t", "v2")]),
                    entered: entered_tx,
                    release: release_rx,
                };
                book.settle(&mut io);
                order.lock().unwrap().push("settled");
            });
            entered_rx.recv().unwrap();
            let replace = sc.spawn(move || {
                let _g = book.busy(&["/t"]);
                order.lock().unwrap().push("replace started");
            });
            std::thread::sleep(std::time::Duration::from_millis(100));
            assert!(order.lock().unwrap().is_empty(), "the replace did not wait");
            for _ in 0..4 {
                let _ = release_tx.send(());
            }
            replace.join().unwrap();
        });
        assert_eq!(*order.lock().unwrap(), ["settled", "replace started"]);
    }

    fn case_temp(tmp: &str, old: &str, new: &str) -> Leftover {
        Leftover { file: tmp.into(), target: new.into(), kind: LeftoverKind::CaseTemp { old: old.into() } }
    }

    #[test]
    fn a_stranded_case_rename_goes_back_under_its_original_name() {
        // Review fix (round-3 item 1): `a` -> temp worked, then the link
        // dropped before `temp -> A` and the way back.  Step one only:
        let book = LeftoverBook::default();
        book.note(case_temp("/d/.blazer-case-1-0-a", "/d/a", "/d/A"));
        let mut s = server(&[("/d/.blazer-case-1-0-a", "data")]);
        book.settle(&mut s);
        assert_eq!(s.ops, ["rename /d/.blazer-case-1-0-a /d/a"]);
        assert_eq!(s.files.get("/d/a").map(String::as_str), Some("data"));
        assert!(book.is_empty());
    }

    #[test]
    fn a_case_temp_is_kept_when_either_spelling_is_taken_and_forgotten_when_gone() {
        for taken in ["/d/a", "/d/A"] {
            let book = LeftoverBook::default();
            book.note(case_temp("/d/.t", "/d/a", "/d/A"));
            let mut s = server(&[("/d/.t", "data"), (taken, "someone else")]);
            book.settle(&mut s);
            assert!(s.ops.is_empty(), "{:?}", s.ops);
            assert_eq!(s.files.get(taken).map(String::as_str), Some("someone else"));
            assert_eq!(book.kept(), ["/d/.t"]);
        }
        // The rename failed cleanly (the temp was never made): nothing to do.
        let book = LeftoverBook::default();
        book.note(case_temp("/d/.t", "/d/a", "/d/A"));
        let mut s = server(&[("/d/a", "data")]);
        book.settle(&mut s);
        assert!(s.ops.is_empty());
        assert!(book.is_empty() && book.kept().is_empty());
    }

    #[test]
    fn a_failed_step_keeps_the_record() {
        struct Down;
        impl SettleIo for Down {
            fn exists(&mut self, _: &str) -> Option<bool> {
                None
            }
            fn rename(&mut self, _: &str, _: &str) -> bool {
                false
            }
            fn remove(&mut self, _: &str) -> bool {
                false
            }
        }
        let book = LeftoverBook::default();
        book.note(bak("/.b", "/t", false));
        book.settle(&mut Down);
        assert_eq!(book.pending(), ["/.b"]);
        // An unproven backup whose target is missing is restored once the
        // link is back.
        let mut s = server(&[("/.b", "only copy")]);
        book.settle(&mut s);
        assert_eq!(s.files.get("/t").map(String::as_str), Some("only copy"));
        assert!(book.is_empty());
    }
}
