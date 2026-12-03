# Review 19: network / archive / sorter core, before the step-4 UI

Date: 2026-12-03 (proofs run 19:30-19:41). Reviewer: Opus agent, independent of the implementer.

Scope: `rust/crates/fs-net`, `rust/crates/fs-archive`, `rust/crates/fs-sort`, and the Pack /
Extract / RunPlan paths in `rust/crates/fs-jobs/src/engine.rs`. Also the two fs-net commits since
the git import (`b7e050c` SFTP `none` auth + places, `b74da0f` probe invariant) and the
implementer's fs-archive fix `7638b4f` (one listing row per name). `rust-jni/src/net.rs` was read
only to see how fs-net is driven. Out of scope: fs-root, Kotlin, the rest of rust-jni.

Tree reviewed: branch `step4-ui` at `5b35bdf` (main `586a825` + `7638b4f` + `5b35bdf`, which only
touches rust-jni). No file under `rust/` or `android/` was changed by this review.

## How to run the proofs

`study/19_review_proofs/` is a separate cargo crate that depends on the workspace crates by path.

- `tests/rerun10.rs`: the review-10 local proofs, unchanged except the tempdir prefix `rv19-` and
  one new `WriteOpts` field. They all assert the BUGGY behaviour, so a failure now means "fixed"
  (I read each failure message to check it failed for the right reason).
- `tests/new19.rs`: new local proofs.
- `tests/live19.rs`: live SFTP + SMB, only with `BLAZER_NET_TESTS=1`.
- Names: `fixed_*` = fix verified, `bug_*` = defect reproduced, `measure_*` = read the number.

```
cd study/19_review_proofs
./run.sh                       # rerun10 + new19 against the working tree
./run.sh committed new19       # same against HEAD exported with git archive (no repo change)
# live (always niced and serialised, see run.sh header):
set -a; . ~/.config/blazer-files/smb.env; set +a      # never echo these
BLAZER_NET_TESTS=1 RV19_SFTP_PORT=2299 RV19_SFTP_KEY=<scratch>/clientkey ./run.sh live live19
```

SFTP target: comrade's own sshd does not accept a key from comrade itself (no
`authorized_keys`; Tailscale SSH refuses `none` from comrade), and I did not change that. Instead
a **throwaway user sshd** ran on `127.0.0.1:2299` with the stock `/usr/sbin/sshd` and
`/usr/libexec/openssh/sftp-server` (the same OpenSSH server code), a scratch host key and a
scratch client key, `UsePAM no`. Config and keys lived in the session scratchpad. SMB target: the
local Samba share `comrade` as user `blazer`; the password came from the environment only.

Cleanup check (2026-12-03 19:41): the throwaway sshd was stopped (port 2299 closed);
no `/home/comrade/tmp_blazer_rv19*`, no `/tmp/rv19-*`. Nothing touched the phone.

## Verdict per area

| area | ready for the UI? | what blocks it |
|---|---|---|
| Archives (browse, extract, pack) | **yes, with two fixes** | R19-1 (Skip in a solid 7z kills the job) and R19-3 (tar packs fail on long paths) before the extract/pack dialogs offer 7z-skip and tar formats. R19-4 (hidden temp archive left on cancel) should be fixed with them; it is small. Browse is ready (7638b4f verified). |
| SMB | **yes** | nothing blocking. Live round trip green: extract into the share (incl. nested folders, re-run with Skip), pack tar.zst + zip into the share, browse the packed archive on the share, extract it back. Encrypted zip to the share is refused with a typed error. |
| SFTP | **yes** (NEW-4 fixed) | nothing blocking. Same live round trip green against OpenSSH. Host-key flows (unknown / changed / revoked) verified live. `none` auth reviewed, fine. |
| Sorter (rules, plan, RunPlan, undo) | **yes for manual runs** | all review-10 sorter items are fixed. |
| Sort-on-arrival | **no, not yet** | R19-5: two arrival rules sharing one journal reuse run ids, so "Undo" of one rule's run also moves the other rule's files back. Fix before more than one arrival rule can exist. |

## Status of the review-10 items

| item | status | proof / note |
|---|---|---|
| NEW-1 rename name leaks into the next job | **FIXED** | rerun10 `bug_new1` no longer reproduces: job 2 wrote `photo (1).jpg`. Slot is now per-thread + per-extraction id with an RAII scope (`fs-archive/src/lib.rs:1058-1113`). |
| NEW-2 torn journal line blocks undo | **FIXED** | rerun10 `bug_new2`: journal 17 lines, line 9 unparsable, undo run 1 -> 3 restored, run 3 -> 3 restored. `ensure_newline` before the first append (`fs-sort/src/lib.rs:1073`), undo skips and counts bad lines (`UndoReport.unparsable`). |
| NEW-3 SkipIfIdentical read error aborts the run | **FIXED** | rerun10 `bug_new3`: state DONE, `b`/`c` sorted, `a` stays. Per-item Failed done line (`engine.rs:1556-1585`). |
| NEW-4 SFTP extract fails on the 2nd file of a folder | **FIXED** (live) | `live19::fixed_sftp_archive_round_trip_incl_new4`: `trip/{a,b,c}` + `pics/2024/x.jpg` -> Ok(4); second run into existing folders with Skip -> Ok(0 written, 4 skipped). One `dirs_made` set is threaded through, and an existing directory found by `stat` is success. |
| NEW-5 replace un-revokes a revoked key | **FIXED** (live) | `live19::fixed_new5_new6_host_key_flows` (a): offer `revoked=true`; accept and replace both refused; `@revoked` line kept; reconnect still refused. `remove_host` never drops `@revoked`/`@cert-authority` lines. |
| NEW-6 known_hosts rewritten in place | **FIXED** (partly) | (b): changed key replaced, comment and other host kept, no temp left. Temp + fsync + rename + dir fsync (`sftp.rs:929-966`). Rest: the read-modify-write is outside the lock, see R19-8 (Low). |
| NEW-7 Copy rule copies again after chmod | **FIXED** | rerun10 `bug_watch_copy_rule_*`: `Backup = ["report.pdf"]` only. |
| M2 rest: growing file cut silently in tar | **FIXED** | `new19::fixed_m2_growing_file_is_reported_by_pack_to_report`: warning `album/a_recording.m4a: changed while reading`; the engine copies it into the job warnings (`engine.rs:1361`). Note: the plain `pack_to` still drops the report; only the engine path warns. |
| Nit: `pending_host_key()` should be deprecated | OPEN | `sftp.rs:329`, only a doc comment. Harmless now that accept refuses changed/revoked keys. |
| Nit: cancel marker matched by text | OPEN | `sftp.rs:1339` and fs-archive literals. Works. |
| B6 any per-entry error aborts the whole extract | OPEN | e.g. a non-UTF-8 name extracted to SFTP ends the job. Acceptable for now. |
| SMB hidden flag (`StatFlags::empty()`) | OPEN | `smb.rs:542, 600`. Hidden SMB files show. Cosmetic. |
| B1 `Registry::evict_idle` has no caller | OPEN | `registry.rs:132`; idle network sessions live until the process dies. |
| L-perf2 `entries()` clones the index | FIXED for browse | `with_entries` (`lib.rs:435`); `extract` still clones once per job, fine. |
| L-bomb no size guard | **FIXED** | free-space floor max(256 MiB, 2 % of the volume), checked at start and every 8 MiB (`lib.rs:1168-1213`). Read only, not stress-tested. |
| L-perf fsync per extracted file | OPEN on purpose | unchanged. |
| D5 `.blazer-bak-*` orphan | OPEN on purpose | unchanged; fallback path still only for servers without posix-rename. |

Counts: **9 fixed** (NEW-1..NEW-5, NEW-7, M2 rest, L-bomb, L-perf2), **1 partly** (NEW-6),
**5 open** (2 nits, B6, SMB hidden flag, B1) plus 2 open on purpose.

The new SFTP code since the import (`b7e050c`, `b74da0f`): `none` is tried first, then the
configured secret, only after a plain `AuthFailed`; a host-key refusal surfaces as itself; a
timeout or a dropped link does not retry with the secret. The secret never reaches a `Debug` or an
error text (checked by reading: `AuthAttempt`'s `Debug` redacts, key-load errors carry russh's
message, not the passphrase). Host-key state is reset per connect. No finding.

Commit `7638b4f` (implementer, folder listed twice): verified fixed by
`new19::fixed_7638b4f_archive_listing_shows_a_folder_once` (`["photos", "readme.txt"]`) and by the
live browse of packed zips (`/ = ["album"]`). Not counted as a new finding.

## New findings

Counts: **0 High, 4 Medium, 4 Low.** (R19-2 was the duplicate folder row; the implementer fixed
it in `7638b4f` before this report, see above.)

### MEDIUM

**R19-1. Skipping one file of a solid 7z fails the whole extraction.** PROVEN
(`new19::bug_r19_1_7z_skip_desyncs_the_next_entry`).
- Where: `fs-archive/src/lib.rs:1342-1375`. When an entry is skipped (conflict answered Skip, an
  unsafe name, an entry below a symlink entry) its data reader is not read to the end.
  `sevenz-rust` 0.6.1 `BlockDecoder::for_each_entries` gives every file of a folder a bounded
  window on ONE shared decoder stream and does not drain it, so the next file reads the skipped
  file's bytes.
- Output:
  ```
  solid 7z {a,b,c}.txt, a.txt exists, answer Skip:
    result Err("io: .../out: ChecksumVerificationFailed"), asked 1, out = ["a.txt"], b.txt = None
  control (no conflict): Ok(2); b.txt ok = true
  ```
- Scenario: the user extracts a 7z of documents into a folder that already holds one of them and
  taps "Skip". The job fails with a checksum error and none of the other files arrive. With an
  archive that has no CRCs (rare) the wrong bytes would be written under the next name.
- Fix: after any 7z skip, drain the reader: `std::io::copy(data, &mut std::io::sink())` in every
  skip branch inside the closure (or once, at the end of the closure, whatever happened).

**R19-3. Packing tar / tar.gz / tar.zst fails on any path longer than 100 bytes.** PROVEN
(`new19::bug_r19_3_tar_pack_fails_on_a_path_over_100_bytes`).
- Where: `fs-archive/src/lib.rs:2374-2410`. `Header::set_path` / `set_link_name` on a GNU header
  only fit 100 bytes; the GNU long-name extension is written only by `Builder::append_data` /
  `append_link`.
- Output:
  ```
  Tar:    path of 104 bytes -> Err("invalid-name: provided value is too long when setting path for Camera/2024-07-14 Summer holiday ...")
  TarZst: same
  control: zip pack of the same tree -> DONE
  ```
- Scenario: "Create archive -> tar.zst" of a camera or music folder (deep names are normal there)
  fails with "invalid name". Nothing is lost (the temp is removed), but zstd, which the user asked
  for, is unusable for real folders.
- Fix: build the header without the path and call `builder.append_data(&mut header, path, reader)`
  for files and dirs, and `builder.append_link(&mut header, path, target)` for symlinks.

**R19-4. Pack leaves the finished archive behind as a hidden `.blazer-pack-*` file.** PROVEN
(`new19::bug_r19_4_pack_cancel_at_the_exists_question_leaves_the_temp_archive`).
- Where: `fs-jobs/src/engine.rs:1366-1421`, the publish loop. Only the Skip and Cancel *answers*
  remove the temp. Every `?` and `Err(e) => return Err(e)` there returns without removing it:
  cancelling while the "already exists" question is open, an invalid typed name
  (`validate_rename(&name)?`, line 1391), a stat error (line 1370), a rename error other than
  Exists (line 1419, e.g. the name is a folder, or the network dropped).
- Output:
  ```
  cancel:             state 6 (CANCELLED); out/ = [".blazer-pack-4032746-0", "album.tar"]
  rename-to-bad-name: state 5 (FAILED);    out/ = [".blazer-pack-4032746-0", ".blazer-pack-4032746-1", "album.tar"]
  ```
- Scenario: the user packs a 4 GB folder to `backup.zip`, the file exists, they cancel the
  dialog. 4 GB stay hidden in the folder (or on the SMB/SFTP place). Each retry adds another one.
- Fix: wrap the publish loop in a closure and remove the temp (fresh token) on every error exit,
  like `write_data_remote` does; validate a typed name before leaving the loop.

**R19-5. Sort-on-arrival: two rules sharing a journal reuse run ids; undo crosses rules.** PROVEN
(`new19::bug_r19_5_two_arrival_rules_share_run_ids_and_undo_crosses_rules`).
- Where: `fs-sort/src/lib.rs:1800-1803, 1886`. Each `watch_rule` starts its run ids at
  "now in ms" and adds 1 per run. Two watchers started together overlap after a few runs.
- Output:
  ```
  runs: 30, run ids used by more than one run: [(1796323274055, [2, 1])]
  undo(rule B's run) -> restored: 2 ...; A-in now ["a25.pdf"]
  ```
  Undoing rule B's single run also moved one of rule A's files back into A's source folder.
- Scenario: two arrival rules ("Screenshots -> Pictures/Screens", "PDFs -> Documents"), one
  journal. The user undoes the last PDF sort, and a screenshot jumps back too. The next run of the
  screenshot rule then re-sorts it. Nothing is lost, but undo is not trustworthy.
- Fix: one process-wide run-id allocator for a journal: an `AtomicU64` seeded with
  `max(now_ms, highest run_id in the journal + 1)`, used by `watch_rule` and by the manual-run
  path. Optionally put `rule_id` into `undo`'s key.

### LOW

**R19-6. Zip pack stores folders with mode 0644.** PROVEN (`new19::bug_r19_6_*`).
`fs-archive/src/lib.rs:2297, 2305`: `.unix_permissions(0o644)` is also passed to
`add_directory`, which only ORs `S_IFDIR`, so folders are `40644`. Our own extractor forces
`u+rwx` on folders, but Info-ZIP `unzip` (and other tools) create folders nobody can enter:
`can list album/sub afterwards: false`. Fix: pass `0o755` for directories.

**R19-7. RunPlan: a destination folder that cannot be created aborts the whole run.** By reading.
`fs-jobs/src/engine.rs:1626-1628`: `mkdir` / `stat` errors return from `run_plan` (the NEW-3
class). Items behind it get no done line. Fix: emit a per-item Failed done line and continue.

**R19-8. known_hosts read-modify-write is outside the write lock.** By reading.
`fs-net/src/sftp.rs:977` (read) vs `:935` (lock). Two places accepting keys at the same moment can
lose one line; that host then asks again (trust on first use again), nothing is trusted wrongly.
Fix: take `WRITE_LOCK` before the read in `append_known_hosts` / `replace_known_hosts`.

**R19-9. Zip pack mangles non-UTF-8 names.** By reading. `fs-archive/src/lib.rs` zip branch uses
`String::from_utf8_lossy` for entry names; two different names can become the same `U+FFFD` name.
Rare on Android (FUSE names are UTF-8). Fix: refuse such names with a warning, or store raw bytes.

## Must-fix before each UI

- **Archives UI:** R19-1 (or hide "Skip" for 7z until fixed), R19-3 (or offer only zip until
  fixed), R19-4. R19-6 is a one-liner, do it in the same commit.
- **SMB places UI:** nothing blocking. R19-8 only matters for SFTP places.
- **Sorter UI:** nothing blocking for manual runs and undo. R19-5 before sort-on-arrival with more
  than one rule (or give each rule its own journal). R19-7 in the same round.

## What I did not check

- Anything on the phone (FUSE, SELinux, casefolded storage), the JNI layer beyond `net.rs`, fs-root.
- SFTP against a server without `posix-rename` (OpenSSH has it; the fallback was live-tested in
  review 10), SMB reconnect after a dropped link, DELETE_PENDING with a foreign handle open.
- Bomb / free-space floor under a real near-full disk; large-archive browse performance
  (`stat`/`list` scan the whole index, `open_read` of a tar.gz member decompresses from the start:
  fine for browsing, slow for thumbnails of a big tar.gz).
- Clippy and the in-tree suites (the implementer runs them).
