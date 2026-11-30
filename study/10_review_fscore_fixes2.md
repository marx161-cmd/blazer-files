# Review 10: fs-core step 2, after the second fix round

Date: 2026-11-27. Scope: the same crates as review 07 (`fs-net`, `fs-archive`, `fs-sort`, the
Pack/Extract/RunPlan jobs in `fs-jobs`, `write_beneath` in `fs-local`). This review checks the
findings of `07_review_fscore_step2_fixes.md` and looks for defects that the second fix round
introduced. `rust/crates/fs-root` (new, other session) was ignored. Nothing under `rust/` or
`android/` was changed.

**Proofs:** `/home/comrade/builds/android/blazer-documentsui/study/10_review_proofs/` is a copy of
`07_review_proofs`, with two additions:
- `tests/common/mod.rs` has a new `Faults::fail_write_prefix` field. Tempdirs now use the prefix
  `rv10-`.
- `tests/new10.rs` holds the local proofs. Each test name says what a pass means:
  - `fixed_*`: the test asserts the fixed behaviour, so a pass means the fix is verified.
  - `bug_*`: the test asserts the defect, so a pass means the defect was reproduced.
  - `measure_*`: the test prints a number to read.
- `tests/live10.rs` holds the live proofs: SFTP to the phone and the local Samba share. They run
  only with `BLAZER_NET_TESTS=1`.

To run: `cd study/10_review_proofs && CARGO_TARGET_DIR=$PWD/target nice -n 15 cargo test --release --test <name> -- --test-threads=1 --nocapture`.

Cleanup check (done after the last run):
- comrade: no `/home/comrade/tmp_blazer_nettest*` and no `/tmp/rv10-*` (TMPDIR is unset).
- Phone: no `~/tmp_blazer_nettest*` and no `~/.blazer-*`.
- Live data sent to the phone: about 10 MiB in total. The largest single file was 3 MiB.

**Counts.**
- Review 07 Highs and Mediums: **8 verified fixed, 2 partly fixed (M2, M6), 0 not fixed.**
  - H3 and M4 are fixed, but each has a new defect next to it.
  - M1 had to be re-proven, because 07's proof no longer exercised the code (see M1).
- New findings: **1 High, 4 Medium, 3 Low.**

---

## 1. Old proofs, re-run as they were

| suite | result | meaning |
|---|---|---|
| `regress` (14, assert fixed) | 14/14 pass | no regression of the review-06 fixes |
| `new` (14, assert buggy) | 0/14 reproduce | see the per-item notes below: **one is vacuous** |
| `live` (2, assert buggy, phone) | 0/2 reproduce | H1 and H3 no longer reproduce |

I read every failure message to make sure that each test failed because of the fix, and not
because of some other error. The outputs:
- **n1 / n1b**: undo restored `"NEW photo from Download"` and `"sorted report"`, which are the
  correct files. The journal intent now carries `IMG (1).jpg`.
- **n2**: SkipIfIdentical left `Pictures = ["IMG.jpg"]` (it skipped).
- **n3**: `journal lines 1604, unparsable 0`. Undo restored **400** of 400.
- **n4**: the archive reads back completely, with no checksum error. A remaining gap is described
  under M2.
- **n5**: `"first member\nsecond member\n"`.
- **n7**: `skipped: 1`. The chained link is not created.
- **n8a**: `Ok(written: 1)` on the remote-like backend. On SFTP it is broken: see NEW-4.
- **n8b**: **vacuous.** The fault is keyed on the final name `thesis.docx`, but the fixed code
  writes to `.blazer-tmp-*`, so the fault never fires. The result was `Ok` with no error injected.
  Re-proven as `new10::fixed_m1_*`.
- **n8c**: `Err(symlink in extraction path)`, and `outside/evil` does not exist.
- **n8d**: no leftover on the remote or the local path.
- **n9**: the second `report.pdf` was sorted.
- **n10**: `["mine.jpg", "photo.jpg"]`.
- **n11**: 1 question for 3 bad entries.
- **live l1**: `accept_host_key(changed) -> Err(host-key-changed: ... use replace_host_key)`.
- **live l2**: `copy finished = true, CPU seconds burnt = 0.0, result Err(interrupted)`, and nothing
  was left on the phone (the `.blazer-tmp-*` partial is now cleaned up too).

---

## 2. Status of the review-07 findings

### High
- **H1 FIXED** (live). A handle now returns `Other("blazer-cancelled")`. Both `io_to_fs` and
  `stream_error` map it back to `Interrupted`, and `abort_handle` drops the session whose acks will
  never resolve.
  - Upload: `live::l2` ended with 0.0 CPU seconds and left no partial.
  - Download on a silent link, which review 07 did not check: cancel returns in **40 ms**, with
    0.00 CPU seconds and no local partial (`live10::fixed_sftp_download_cancel_on_a_silent_link_ends`).
  - About the mechanism: matching on the exact text `blazer-cancelled` is brittle (three copies of
    the constant exist: `transfer.rs:502`, `sftp.rs:1206` and fs-archive's literals). It is safe in
    practice, because `stream_error` also treats *any* error seen after the token was set as a
    cancel. A typed error carried in `io::Error::other(CancelledError)` and checked with `downcast`
    would be cleaner. This is a nit.
- **H2 FIXED.**
  - The engine now writes **one** intent, after the runtime rename (`engine.rs:1592-1595`).
  - Undo prefers the done line's `dst`, and for a Move it requires the recorded size+key
    (`fs-sort/src/lib.rs:1290-1350`).
  - Proofs: `new::n1`, `n1b` (no longer reproduce), and `new10::fixed_h2_crash_branch_uses_the_resolved_target`
    (the intent-only branch, after deleting the done lines, restores the right file).
- **H3 FIXED** (live).
  - `accept_host_key` refuses a changed key.
  - `pending_host_offer()` exposes `changed`.
  - `replace_host_key` removes the old line, keeps comments and other hosts, and a reconnect works
    (`live10::bug_replace_host_key_*` part (a)).
  - The new flow has a hole for `@revoked` keys: see **NEW-5**.

### Medium
- **M1 FIXED** (re-proven). Remote extract writes a `.blazer-tmp-*` sibling and publishes with a
  rename.
  - `new10::fixed_m1_*`: the fault fires inside the temp write; the original is intact and no temp
    is left.
  - Live over SFTP, with both rename paths: posix-rename (the phone) and the backup-restore
    fallback forced with `sftp_posix_rename: Some(false)`. The fallback path had never been run
    before. Replace works, there is no `.blazer-tmp/.blazer-bak`, and a cancel in the middle of an
    entry leaves nothing behind (`live10::fixed_sftp_remote_extract_replace_both_rename_paths`).
  - Live over SMB: Replace works, and `pics/2024/a.jpg` gets its parents created
    (`live10::fixed_smb_remote_extract_replace`).
- **M2 PARTLY.** The tar data is now bounded to the header size by `ChunkReader.remaining`
  (`fs-archive/src/lib.rs:2215, 2240-2275`). A file that shrank fails with "file shrank while
  packing", and the archive is no longer corrupted.
  - A file that **grew** after its stat is silently cut to the stat size, and pack returns `Ok`.
  - Proof `new10::bug_m2_*`: `pack_to -> Ok(()); a_recording.m4a 9000` bytes in the archive, while
    the file on disk has 10000.
  - Review 07 asked for a re-stat and a warning (as GNU tar does with "file changed as we read it").
  - Severity is now Low: the archive is valid and the original still exists.
- **M3 FIXED.**
  - Each line is serialised, then written with a single `write_all` under a process-wide lock per
    path, onto an `O_APPEND` file. `new::n3`: 0 unparsable lines.
  - Two **processes** (`measure_m3_*`): 1204 lines, **0 unparsable**, and both undos restored 300 of
    300. The process lock does not cover a second process, but each line is one `O_APPEND`
    `write()`, which Linux does not interleave on a local filesystem. That is enough.
  - The lock is keyed on the un-normalised path. That is harmless for the same reason.
  - The new "fail closed on a corrupt line" rule in undo introduced **NEW-2**.
- **M4 FIXED.** SkipIfIdentical compares size, then BLAKE3 over both streams, and never the inode
  (`engine.rs:1535-1560`, `same_content` at `engine.rs:2148`). `new::n2` no longer reproduces. A new
  robustness gap is **NEW-3**.
- **M5 FIXED.** `MultiGzDecoder` is used for `.gz` and `.tar.gz` (`lib.rs:874, 899`), and the xz
  decoder uses flag `0x08` (`LZMA_CONCATENATED`, `lib.rs:887`).
- **M6 PARTLY.** Suppression was removed entirely, so a second `report.pdf` is sorted. Because
  nothing is suppressed any more, a **Copy** rule copies the file again after a plain `chmod`.
  Proof `new10::bug_watch_copy_rule_copies_again_after_a_chmod`:
  `Backup = ["report (1).pdf", "report.pdf"]`. See NEW-7 (Low).
- **M7 FIXED** (by reading). `list` collects inside the retrying call and calls `sink` once
  afterwards (`smb.rs:702-713`, `collect_dir`). It is not run live with an injected drop.

### Low / nit (from review 07)
| item | status |
|---|---|
| N7 symlink chain | FIXED: `link_passes_through` (`lib.rs:1331, 1868`); proof n7 |
| N8a remote parents | FIXED for SMB and the local-remote path; **broken on SFTP**, see NEW-4 |
| N8c remote mkdir through a symlink | FIXED: stat check before mkdir (`lib.rs:1507-1550`). Still racy, and blind on SMB (no symlink kind) |
| N8d remote partial | FIXED: temp removed with a fresh token |
| N10 Rename typed name, `dst` stat | FIXED: name honoured, `dst` stat sent; but the transport leaks, see NEW-1 |
| N11 Skip all for unsafe names | FIXED: `skip_all_errors` consulted (`engine.rs:2221`) |
| D5-orphan `.blazer-bak` | OPEN on purpose (see section 4). Fallback path now live-tested and working |
| L-smb1 `probe_gone` | FIXED (reading): a successful open is `Present`, and `remove` reports Busy |
| L-perf fsync per extracted file | OPEN on purpose |
| L-perf2 `entries()` clones the index | NOT FIXED (`lib.rs:417-426`) |
| L-bomb no size guard | OPEN on purpose |
| L-sftp-lock | FIXED (reading): `Arc<Conn>` is cloned and the mutex released before I/O |
| Nit: target dir not created | FIXED: `ensure_dir_chain` (`engine.rs:2189`) |
| Nit: plan `a(1)` vs engine `a (1)` | FIXED: the plan now uses `"{stem} ({n}){ext}"` (`fs-sort/src/lib.rs:585`) |
| Nit: zip link > 4096 bytes truncated | FIXED: entry marked bad |
| Nit: Registry lock leak / poison | FIXED: `CreateGuard`, poison-tolerant (`registry.rs:60-80`) |
| Leftover PARTLY items from 07 | B6 (any other per-entry error aborts the whole extract): NOT FIXED. SMB hidden flag (`StatFlags::empty()`): NOT FIXED. W11 SMB listing key: now `None`, which is consistent and safe. B1 `evict_idle` still has no caller. |

---

## 3. New findings

### HIGH

**NEW-4. Extracting to SFTP fails on the second file of any folder, or on the first file when the
folder already exists.** PROVEN live (`live10::bug_new4_sftp_extract_fails_on_the_second_file_of_a_folder`).
This is a regression introduced by the N8a fix.
- Code:
  - `fs-archive/src/lib.rs:1674` calls `ensure_parent(..., &mut Default::default(), ...)`, which is
    a *fresh* `dirs_made` set for every file entry, so it mkdirs every file's parent again.
  - `lib.rs:1542` treats only `is_exists()` as "already there".
  - OpenSSH's sftp-server answers mkdir of an existing directory with `SSH_FX_FAILURE` (SFTP v3 has
    no "already exists" code), and `sftp.rs:50` maps that to `Protocol("Failure")`.
- Output:
  ```
  SFTP extract of trip/{a,b,c}.jpg into an EMPTY folder: Err(protocol: Failure), asked 0; trip/ = ["a.jpg"]
  SftpBackend::mkdir of the existing trip/: Err("Protocol(\"Failure\") / is_exists()=false")
  ```
- Scenario: the user extracts a photo zip to the PC over SFTP. One file arrives and the job fails
  with "Failure". Nothing is lost, but the feature does not work for any archive with subfolders.
- SMB is not affected: it maps the name collision to `Exists`, and the live SMB proof passes.
- The in-tree tests do not catch it, because no test extracts more than one file into a subfolder
  on SFTP.
- Fix:
  - Thread one `dirs_made` set through `write_data_remote`.
  - In `ensure_parent`, skip the mkdir when the `stat` it already does shows a directory.
  - Optionally, in `SftpBackend::mkdir`, map a Failure on an existing path to `Exists` after a
    `symlink_metadata` check.

### MEDIUM

**NEW-1. The typed Rename name leaks across jobs through a thread-local.** PROVEN
(`new10::bug_new1_rename_override_leaks_into_the_next_job`).
- Code:
  - `fs-archive/src/lib.rs:1058-1076` holds a `thread_local! RENAME_OVERRIDE`.
  - The engine sets it on every `Answer::Rename` (`engine.rs:2303`).
  - Only `write_data` and `write_data_remote` consume it. The **symlink** conflict question
    (`lib.rs:1347-1366, 1377-1389`) offers Rename, but treats KeepBoth as "skip" and never takes
    the value.
- Job workers are pooled, so the armed name survives into the next job on that thread.
- Output:
  ```
  job 1 (symlink conflict, answered Rename{my-renamed-link}): state 4, dir = ["shortcut"]
  job 2 (photo conflict, answered KeepBoth): state 4, dir = ["my-renamed-link", "photo.jpg"]
  ```
- Scenario: a week later the user extracts unrelated photos and picks "Keep both". The photo is
  saved as `my-renamed-link` and has no `.jpg` extension, so the gallery and the file manager no
  longer recognise it.
- Nothing is overwritten: the name still goes through `O_EXCL` and a conflict.
- Thread-safety as such is fine: the value never crosses threads. The problem is its lifetime.
- Fix:
  - Clear the override at the start of `extract()` and after every `ask` that is not a KeepBoth.
  - Better: add `ExtractConflict::Rename(Vec<u8>)`. The source-compatibility argument is weak
    inside one workspace.

**NEW-2. One torn journal line blocks undo of every run in that journal, permanently.** PROVEN
(`new10::bug_new2_one_torn_journal_line_blocks_undo_of_every_run`).
- Code:
  - `fs-sort/src/lib.rs:1205-1217`: undo now returns `corrupt journal` when any line other than the
    last fails to parse.
  - `execute` (`lib.rs:925-929`) appends without checking that the file ends in `\n`.
- How the tear happens: a short write tears a line, for example on a full disk. `write_all` writes
  a part and then fails, and the run aborts. The next run's first line is then glued onto the torn
  one, which becomes a middle line.
- In the proof, `RLIMIT_FSIZE` produces a real short write through the production `write_line`.
- Output:
  ```
  run 2 with a full disk: Err("io: File too large (os error 27)")
  journal: 16 lines, unparsable line numbers [9]
  undo run 1 -> Err("protocol: journal line 9 is corrupt ... (corrupt journal)")
  undo run 3 -> Err(... same ...)
  Sorted1 still = ["doc1_0.pdf", "doc1_1.pdf", "doc1_2.pdf"], Download1 = []
  ```
- Scenario: the phone runs full once while sorting. From then on "Undo" fails for every past and
  future run of that rule, including runs that have nothing to do with the tear.
- Fix:
  - Before the first append, add `\n` if the file does not end with one (or truncate to the last
    `\n`).
  - Have undo skip the unparsable lines *of other runs*, and report them, instead of refusing the
    whole file.

**NEW-3. SkipIfIdentical: a read error on the existing destination fails the whole run.** PROVEN
(`new10::bug_new3_*`).
- `engine.rs:1538-1545`: `same_content(...)?` returns from `run_plan`, so every later item is
  dropped. The planned items behind it are never attempted, and no done line or skip is recorded
  for them.
- Output: `run state 5 (FAILED); Download = ["a.jpg", "b.jpg", "c.jpg"]`. `b` and `c` had no
  conflict and were not moved.
- Triggers: an unreadable file (another app's file, EACCES on FUSE), a destination that is a
  directory or a FIFO of the same size, or an I/O error.
- Fix: treat an error as "not identical" (then rename with a suffix), or as a per-item `Failed`
  done line, and continue with the next item.

**NEW-5. `replace_host_key` un-revokes a key that known_hosts marks `@revoked`.** PROVEN live
(`live10::bug_replace_host_key_unrevokes_a_revoked_key`, part (b)).
- Code:
  - `sftp.rs:143` folds `Verdict::Revoked` into `changed = true`.
  - `HostKeyOffer` has no `revoked` flag.
  - `known_hosts::remove_host` (`known_hosts.rs:120`) drops the `@revoked` line along with the
    rest.
- Output:
  ```
  offer HostKeyOffer { fingerprint: "SHA256:nPao…", algorithm: "ssh-ed25519", changed: true }
  replace -> Ok(()); reconnect Ok(Dir); known_hosts now ["[100.69.13.12]:8022 ssh-ed25519"]
  ```
- Scenario: the UI cannot tell "the key changed" from "this key is revoked". The user confirms
  "replace", and the key they explicitly revoked becomes trusted again.
- Risk is limited, because the app's own known_hosts only contains `@revoked` lines when the user
  imports them.
- Fix: add `revoked: bool` to `HostKeyOffer`, refuse both accept and replace for a revoked key, and
  never drop `@revoked` lines in `remove_host`.

### LOW
- **NEW-6. `replace_known_hosts` truncates and rewrites in place** (`sftp.rs:847-880`).
  - A crash or a full disk in the middle of the write leaves a short or empty known_hosts, so every
    other host falls back to "unknown" (trust on first use again).
  - Also, a concurrent `append_known_hosts` from another backend can be lost.
  - Fix: temp file + fsync + rename. (Found by reading.)
- **NEW-7. A sort-on-arrival Copy rule copies again on any mode or mtime change.** PROVEN
  (`bug_watch_copy_rule_*`). The fs-local watcher fingerprint includes the mode
  (`watcher.rs:116`). Fix: for a Copy rule, suppress by (path, ino, size, mtime) until the content
  changes.
- **M2 rest.** A file that grows during a tar pack is truncated silently (see above).
- **Nit.** `pending_host_key()` (the compatibility API) still returns `Some` for a changed key. That
  is safe now that accept refuses, but it invites the old one-dialog UI. Mark it deprecated.
- **Nit.** The cancel marker is matched by its text in three places (see H1).

---

## 4. The three items left open on purpose

1. **fsync per extracted file.** Acceptable for a personal phone; not a blocker.
   - Cost: about 4 ms per entry on comrade's btrfs (review 07), and likely 1-5 ms on f2fs. For
     extracting a 20k-photo archive that means tens of seconds up to a couple of minutes.
   - It is the safe direction: a crash never leaves a published-but-empty file.
   - A later improvement: fsync the files and then each directory once at the end, or skip the
     per-file fsync below a size threshold.
2. **No decompression size cap.** Acceptable for archives you made yourself; **should-fix** before
   opening archives from other people.
   - A bomb fills `/data` until ENOSPC. The partial file is removed afterwards, but while Android
     has 0 bytes free, other apps' SQLite writes can fail. That damage reaches outside this app.
   - A cheap guard is enough; no ratio heuristics are needed. Stop when `statfs.available` drops
     below a reserve (for example 1 GiB or 5 %) and report it.
3. **`.blazer-bak-*` orphan between the two fallback renames.** Acceptable.
   - It happens only on servers without `posix-rename@openssh.com`. The phone's OpenSSH has it,
     and SMB never uses this path.
   - It needs a connection loss inside a two-request window.
   - The data is not lost; it is hidden under a predictable name.
   - Nice to have: on the next connect, list the directory for `.blazer-bak-*` without a
     matching target and offer to restore.

---

## 5. Verdict per area (wired into a file manager on a personal phone with real files)

| area | ready? | what blocks it |
|---|---|---|
| Local (copy/move, local extract/pack) | **yes** | nothing blocking. NEW-1 (stale rename name) should be fixed first; it is a tiny change |
| Archives | **yes for local destinations** | Should-fix: NEW-1, plus the free-space guard (section 4.2) before untrusted archives. M2 rest is Low |
| SMB | **yes** | nothing blocking found. Live: list, extract Replace, parents. M7 only by reading. Reconnect is untested live |
| SFTP | **no, for extract to SFTP** (NEW-4). Copy, move and browse are fine | NEW-4 breaks extracting any archive that has subfolders. NEW-5 (revoked key) before enabling key replacement in the UI |
| Sorter | **no, not yet** | NEW-2 (one full-disk event disables undo for good) and NEW-3 (one unreadable file aborts the run). NEW-7 if sort-on-arrival with Copy rules is offered |

---

## 6. What I did not check
- I ran no in-tree test suites (the user had run them: 290 pass) and did not run clippy.
- SMB with live faults: reconnect after a drop, the M7 duplicate under a real transport error, and
  DELETE_PENDING with a foreign handle open.
- SFTP writes on a really full server disk (D4 is still checked only by reading).
- Anything on the Pixel itself: Android FUSE/SELinux, the casefolded `/storage/emulated/0`, and
  battery cost.
- The JNI layer, and `fs-root` (out of scope).
- Pack to SFTP or SMB live (only extract was run live), and 7z remote extract.
- Hardlink entries extracted to remote destinations, and SMB symlink and reparse points.
- Memory: no new `mem07` run. The changes this round add no buffering beyond `same_content` (2 × 64
  KiB) and the SMB listing collected in memory (the whole directory, proportional to the entry
  count).
- Runtime log output for credential leaks. I checked by reading only: the new error texts carry
  fingerprints, never secrets.
