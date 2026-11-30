# 13 — Fix round: review 12 findings (N1–N14) and the leftovers of R4/R5/R6/R9/R10/R23

Date: 2026-11-28. Tree: `/home/comrade/builds/android/blazer-documentsui/`.
Author: this session (DeepSeek on opencode), not the reviewer.
Nothing was installed on the phone, no `adb`, no `git commit`.

Scope: every finding of `study/12_review_root_fixes.md` — N1, N2 (including the
SELinux-label variant), N3, N4, N5, N6, N7, N9, then N10, N11, N14 and the
leftovers named in the review (R4 orphan, R5 residuals / the three "still not
acceptable" points under P3b, R6 gaps, R9 residual, R10, R23).

Status counts: **11 fixed** (N1, N2, N3, N4, N5, N6, N7, N9, N10, N11, N14),
**R4/R5/R6/R9/R10/R23 closed or reduced as listed**, **2 not fixed / not
verifiable off-device** (N12, N13 — see §4).

---

## 0. What runs where

- `rust/` (core workspace) — all changes to the daemon and the client.
- `android/rust-jni/src/bin/blazer_rootd.rs` — host copy of the daemon, kept in
  step (it must be; Gradle ships *this* binary).
- `android/app/src/main/java/.../logic/PathDanger.kt` — the one confirmation
  decision (N4/N5/N6).
- `android/app/src/main/java/.../ui/PaneActivity.kt` — three small, local edits
  (delete/rename use the new decision; Move confirms its sources).
- `android/app/src/test/.../PathDangerGradeTest.kt` — new JVM test.
- `rust/crates/fs-root/tests/review12.rs` — 11 new regression tests.
- `rust/crates/fs-root/src/bin/fake_rootd.rs` — one new fake mode
  (`cancel_aware`) for the "abandon by id" test.

The other DeepSeek session (`blazer-files-restyle`) was editing
`PaneActivity.kt`/`PaneFragment.kt`/resources while this ran. Every edit in
`android/` was made after re-reading the exact region, was local, and no file
was rewritten wholesale except `PathDanger.kt` (which that session does not
touch). No change of theirs was reverted.

---

## 1. Findings, one by one

### N1 — Cancel did not stop a root delete (data loss)

**Fixed: cancel is a protocol message now, and the daemon stops on stdin EOF.**

- `proto.rs:45` — new `OP_CANCEL` (0x04), body = the request id to abort. Not
  answered; it is consumed before the worker sees it.
- `server.rs:49-76` — `Control`: `cancel_id` (`u32::MAX` = none, so the
  fire-and-forget id 0 can never match) and `hard_stop`.
- `server.rs:81-130` — `serve` now *moves* stdin into a reader thread
  (`server.rs:132-154`) that drains frames into a channel, consumes
  `OP_CANCEL`, and sets `hard_stop` when stdin reaches EOF (or breaks). The
  worker loop only handles frames.
- `strict.rs:621-700` — `remove_tree_strict` takes `should_stop` and asks it
  before every entry and before every recursion; an interrupted walk returns
  `Interrupted` *where it stands*.
- `server.rs:449` and `server.rs:243-262` — the `OP_REMOVE_TREE` walk and
  `OP_LIST` check `control.stop_requested(id)` per entry, so a cancel also stops
  a huge listing.
- `client.rs:689-700` (`abandon_locked`) — a cancelled or timed-out request is
  abandoned **by id**: the client marks the id, sends `OP_CANCEL`, and the
  daemon stops working on it. No process kill is involved (a uid-0 child cannot
  be killed from uid 1000 anyway).
- `blazer_rootd.rs` (both copies) — `serve(io::stdin(), …)`.

Tests: `review12.rs::cancel_stops_a_root_delete_and_the_session_survives`
(cancel at the 20th removed node: the job returns `interrupted`, the tree stops
shrinking within 600 ms, and the same session still answers `stat`/`list`) and
`review12.rs::a_closed_stdin_stops_a_root_delete` (raw protocol: close stdin
after three progress frames; the daemon exits within 10 s and the tree is not
deleted). Proof `Q3f` now prints "the delete stopped".

### N2 — root chmod/chown/relabel followed a symlink swapped in at the final name

**Fixed: every attribute change goes through one `O_PATH|O_NOFOLLOW` fd.**

- `strict.rs:151-171` — `open_node_nofollow` + `fchown_fd`
  (`fchownat(fd, "", …, AT_EMPTY_PATH)`).
- `strict.rs:520-596` — `set_attrs_strict` opens the node **once**
  (`O_PATH|O_NOFOLLOW`), `fstat`s it, and then:
  - owner/group by `fchownat(fd, "", …, AT_EMPTY_PATH)`;
  - SELinux label by `setxattr("/proc/self/fd/N")`;
  - mode by `chmodat(CWD, "/proc/self/fd/N")` (there is no
    `fchmodat(AT_EMPTY_PATH)`, and fchmod does not accept an O_PATH fd);
  - times by `utimensat(CWD, "/proc/self/fd/N")`.
  The final component is never named a second time, so a swap cannot redirect
  anything.
  `follow = true` on a node that *is* a symlink is refused (`NotSupported`)
  instead of resolving the target — inside the strict walk the target is not
  addressable, so this is fail-closed.
- `strict.rs:402-441` — the label copy for new nodes (`apply_inherit`) opens
  with `O_NOFOLLOW` (and `O_DIRECTORY` for a new directory) and applies through
  the fd; a swapped-in symlink or file is opened as itself or refused, never
  followed.  A node that *is* a symlink gets its owner only and **no label**:
  `/proc/self/fd/N` for a symlink fd resolves the link, so a label through it
  would relabel the target.
- `strict.rs:402-415` (`apply_inherit_fd`) — for the file case the daemon uses
  the fd returned by `openat`, so there is no second name lookup at all (N9).

Tests: `review12.rs::set_attrs_never_follows_a_final_symlink` — the Q2c
scenario (attacker swaps `.blazer-tmp-x` between a file and `symlink → victim`
for 3 s; 0644 is requested thousands of times; the victim's mode stays 0600),
plus the explicit refusal of `follow = true` on a real symlink. Proof `Q2c`
prints "not reproduced".

The SELinux-relabel variant was **not run** (the host has no SELinux labels);
it is closed by the same fd-open code path that the chmod/chown variant proves.

### N3 — read/write handles leaked until every root open failed

**Fixed: a close is never skipped, it is queued; the handle count is in the
tests.**

- `client.rs:254-284` (`Pending`, `flush_pending`) — closes and the aborted-write
  cleanup are queued per generation and flushed before the next request on that
  connection, addressed with id 0 (their replies are dropped by the router).
- `client.rs:1372-1392` (`Drop for RootRead`) and `client.rs:1547-1585`
  (`Drop for RootWrite`) — always push the close first, then *try* to flush. A
  busy connection no longer loses the close.
- `client.rs:364-371` (`handle_count`) — new `OP_PING` reply carries the number
  of open handles (`server.rs:220-226`), so a test (or the app) can prove the
  closes arrived.
- `client.rs:621` + `client.rs:406-455` — `last_used` is written on every
  request (R23), and an idle daemon is stopped by a reaper thread
  (`client.rs:346`, `client.rs:621-660`).

Test: `review12.rs::closes_are_queued_and_never_leak_handles` — 3,000
open/read/drop cycles while a UI listing hammers the same backend: no `busy`
error, `handle_count() == 0` afterwards, fewer than 40 fds in the daemon, and
the session is still alive. `review12.rs::an_idle_daemon_is_stopped` covers
R23.

### N4 — Move took a source out of a system path with only the ordinary dialog

**Fixed: one decision function, used by delete *and* by move sources.**

- `PathDanger.kt` — `Grade` (`NONE`/`STRONG`/`DOUBLE`), one decision
  `grade(path, appDataDir)`, and `gradeOf(paths, …)` for a selection.
- `PaneActivity.kt` `confirmDestructive` — takes the grade from
  `PathDanger.gradeOf(…)`, never from a local `any { … }` rule; a root-kind
  target is floored at `STRONG`; the second dialog's positive label is now the
  verb (`positiveRes`), so a Move says "Move", not "Delete".
- `PaneActivity.kt` `confirmTransfer` — when `move` is true the sources go
  through `confirmDestructive(R.string.action_move, targets, R.string.action_move)`
  before the destination check and `startTransfer`.

Test: `PathDangerGradeTest.aSelectionTakesTheStrongestGrade` (the decision), and
the delete/move paths share that one function, so a move of
`/data/system/packages.xml` now gets the strong dialog and then the second one.
The proof `Q7` table shows `second = true` for every listed path (§3).

### N5 — the second "system path" dialog missed ancestors, trees and aliases

**Fixed in `PathDanger.kt`:**

- ancestors (`isSystemTree`): a path any hard prefix starts with is hard, and
  `"/"` is hard — so `/`, `/data`, `/data/user`, `/data/data`, `/mnt` get the
  second dialog;
- new prefixes: `/data/system_ce`, `/data/system_de`, `/data/misc_ce`,
  `/data/misc_de`, `/data/vendor`, `/data/property`, `/data/user_de`,
  `/mnt/vendor/persist`, `/metadata`, `/system_ext`, `/odm`, `/vendor_dlkm`,
  `/linkerconfig`;
- app-dir aliases (`appDirs`): `/data/data/<pkg>`, `/data/user/<n>/<pkg>`,
  `/data/user_de/<n>/<pkg>`, derived from `applicationInfo.dataDir`;
- `/data/media` deliberately stays "only strong" (it is user storage reached by
  the uid-1000 path; the reviewer's table expects `second = false` there).

Tests: `PathDangerGradeTest.ancestorsOfSystemTreesNeedTheSecondDialog`,
`…theMissingSystemTreesAreCovered`, `…appDirAliasesAreAllHard`, and the existing
`HostAndStateRulesTest` (unchanged expectations). Proof `Q7`.

### N6 — a symlink in the Termux home bypassed PathDanger

**Fixed: the decision is made on the canonical path.**

- `PathDanger.canonical(path)` — `java.io.File(path).canonicalPath` (realpath
  semantics: symlinks resolved, `.` dropped, `..` resolved), with a fallback
  that resolves the deepest readable ancestor and keeps the rest. No new JNI
  entry point: the app process resolves it itself, so the same code runs in a
  plain JVM test.
- `grade()` calls `canonical()` first, so `~/sys/packages.xml`
  (`sys → /data/system`) is `DOUBLE`, and `hardBlocked()` is defined as
  `grade() == DOUBLE` — the destination checks inherit the fix for free.

Test: `PathDangerGradeTest.aSymlinkedFolderIsResolvedBeforeTheDecision` — a real
temp dir with `sys → /data`: the path through the link is `DOUBLE` and equals
the grade of `/data/system/packages.xml`, while an ordinary file in the same
folder is only `STRONG`.
Limitation (honest): the app resolves as uid 1000, so a path whose *parent* the
app cannot traverse keeps its raw form — the same fail-open as before, but only
where the app cannot even look.

### N7 — `open_read` opened FIFOs and devices as root before refusing them

**Fixed: type check before the open, `O_NONBLOCK`, and a re-check through the
fd.**

- `strict.rs:266-284` (`refuse_special_before_open`) — `fstatat(NOFOLLOW)`
  first; FIFO, socket, char and block devices are refused before any `open(2)`.
- `strict.rs:286-307` (`open_read_strict`) — opens `O_RDONLY|O_NOFOLLOW|O_NONBLOCK`
  and re-checks the type with `fstat` (so a swap between the two is caught, and
  a FIFO could not block even if the swap won the race).
- `strict.rs:323-370` (`open_write_strict`) — same pre-check, plus
  `O_NONBLOCK` and an `fstat` that refuses anything that is not a regular file
  (it had no type check at all before).

Tests: `review12.rs::a_fifo_is_refused_before_it_is_opened` (a FIFO is refused
for reading *and* writing in under 2 s each, and the session still reads an
ordinary file afterwards) and `…::a_file_kind_is_refused_for_a_device_node`
(`/dev/null`). Proof `Q2f` now prints "not reproduced".

### N9 — files the daemon creates kept root:root (R10 was partial)

**Fixed: a created file takes the destination folder's owner/group/label,
applied through its own fd.**

- `server.rs:647-670` — `op_open_write` applies `opened.inherit` when the call
  created the file, using `apply_inherit_fd` on the fd the `openat` returned.

Test: `review12.rs::a_new_node_inherits_the_folders_group_through_the_fd` — the
destination folder is `chgrp`ed to a second group this user is in; the file the
*daemon* creates in it must carry that group (the kernel would give it the
process's primary group), and the folder's uid.

### N10 — the generation was stamped after the reply

**Fixed:** `request()`/`exchange()` return the generation captured under the
same lock as the request (`client.rs:406-455`), and `open_read`/`open_write` use
that (`client.rs:948-990`). The extra `stat` that `open_read`
runs for the size can no longer re-stamp an older handle. Proof `Q1b` prints
"not reproduced".

### N11 — the daemon was verified at configure time, not at exec time

**Fixed for the described window: the bytes that are about to run are hashed
before *every* spawn.**

- `client.rs:596-619` (`verify_daemon_file`) — size + BLAKE3, remembered at the
  first spawn and compared on every later one; a difference refuses to start the
  daemon ("the root daemon file changed after the app verified it …").

Test: `review12.rs::a_daemon_file_that_changed_after_configure_is_not_run` (copy
the daemon, use it once, replace it, kill the session, expect a refusal — the
replacement is never executed).
**Not** done: embedding the digest in the `.so` at build time, or exec from a
sealed memfd. The remaining hole is the one R9 already had: a file planted
*before* the first spawn that also matches the APK entry's size+CRC32. That is
the "build-time embed" suggestion, still open (§4).

### N14 — nits

- `PROTOCOL_VERSION` is 3 (`proto.rs:36`): the version now matches the op set
  (0x20–0x26, `OP_CANCEL`) and the `OP_PING` reply shape.
- `OP_MKDIR`/`OP_MKDIR_BENEATH` require the mode field (a missing field is a
  protocol error, `server.rs:371-381`, `server.rs:566-571`); `u32::MAX` still
  means "default".
- `remove_tree` reports the daemon's real error kind instead of
  `EntryUnreadable` (the step frames carry the code, `server.rs:420-435`,
  `server.rs:470-485`; the client decodes it in `client.rs:1588-1700`), and a
  `Retry` answer is honoured by walking that path again after the stream closes
  (a nested request during a stream would deadlock on the pipe).
- Error texts no longer repeat the path: `encode_error` sends `e.message` only
  (`proto.rs:423-441`), and the path travels in its own field; the daemon's
  step errors do the same (`server.rs:735` `error_text`).
- `ensure()` removes leftover temps with a 3 s deadline instead of 30 s per
  file (`client.rs` `LEFTOVER_TIMEOUT`).
- Local routing keeps its byte-prefix without a `/` boundary: the wrong
  direction is impossible (it can only route *down* to uid 1000).

### The three "still not acceptable" points of review 11 (P3b)

1. **Cancel did not reach a READ/WRITE chunk.** `RootRead`/`RootWrite` now store
   a clone of the job's `CancelToken` (`client.rs:1300`, `client.rs:1440`) and
   poll it (`wait_frame`), so a chunk honours Cancel. Proof `Q3c` returns in
   ~1 s instead of 30 s.
2. **The connection mutex was held for the whole wait.** A reply is now routed
   to its request by id (`client.rs:128-232`), and the connection lock is held
   only while a frame is written (`client.rs:406-455`).
3. **Cancelling or timing out any request tore the shared session down.** It no
   longer does: the request is abandoned by id (`client.rs:455-470`) and the
   daemon is asked to stop (`OP_CANCEL`). Only a protocol desync or a dead child
   tears the session down.

Test: `review12.rs::a_stuck_request_is_abandoned_by_id_and_other_callers_are_served`
— with a fake daemon that holds the first request forever: a second caller on
the same backend is answered while the first is stuck, the first fails as
`Interrupted` (not as a restart) when its token is cancelled, and a third call
proves the session was never restarted.

**Honest limit:** the daemon serves one request at a time. If a *kernel* call
never returns (a hung FUSE mount), requests queued behind it wait until their
own deadline; they no longer fail because of another job's cancel, and they no
longer block on a client mutex. A real fix needs one daemon per job, which this
round did not do.

---

## 2. Other leftovers named in the review

- **R4** (teardown deadlock): stdin is still closed first and the reap is
  bounded (`client.rs` `teardown_locked`), and the orphan no longer keeps
  working (N1).
- **R5**: see the three points above.
- **R6**: the gaps are N4/N5/N6, fixed in `PathDanger.kt`/`PaneActivity.kt`.
- **R9 / N11**: see N11.
- **R10**: N9.
- **R23**: `last_used` is written on every request (`client.rs:406`), and a
  reaper thread stops the daemon after `IDLE_SHUTDOWN` (600 s, overridable with
  `with_idle_shutdown` for tests).

---

## 3. Verification

### Rust (host, as the normal user)

- `cd rust && nice -n 15 cargo test` — **all pass**: 41 `test result: ok` lines,
  **0 failures** (fs-root: 39 unit + 3 + 11 + 19 integration; fs-backend,
  fs-local, fs-jobs, fs-query, fs-sort, fs-archive, fs-net all green).
- `cd android/rust-jni && nice -n 15 cargo test` — **all pass** (5 + 9).
- New tests: `rust/crates/fs-root/tests/review12.rs` — 11 tests, all pass:
  `cancel_stops_a_root_delete_and_the_session_survives`,
  `a_closed_stdin_stops_a_root_delete`,
  `set_attrs_never_follows_a_final_symlink`,
  `a_new_node_inherits_the_folders_group_through_the_fd`,
  `closes_are_queued_and_never_leak_handles`,
  `a_fifo_is_refused_before_it_is_opened`,
  `a_file_kind_is_refused_for_a_device_node`,
  `a_stuck_request_is_abandoned_by_id_and_other_callers_are_served`,
  `a_daemon_file_that_changed_after_configure_is_not_run`,
  `remove_tree_reports_the_real_error_kind`,
  `an_idle_daemon_is_stopped`.

Two test-harness fixes were needed and made (they are *harness* bugs, not
product ones):
- `tests/root_backend.rs` killed the daemon after a fixed 5/20 ms sleep, which
  can land in the spawn window (the teardown then only bumps the generation and
  the copy runs to completion on a fresh daemon). They now kill as soon as the
  copy has created its `.blazer-tmp-*` file (`kill_once_copying`).
- `fake_rootd` took its mode from the process-wide `FAKE_MODE`, so parallel
  tests raced and one of them inherited `hang` (this is what made
  `a_list_error_frame_is_not_read_as_more` "hang for 120 s"). The mode now comes
  from the program's own name (`fake-rootd-<mode>`, created as a symlink by the
  test helper).

### Kotlin / Gradle

- `./gradlew :app:testDevDebugUnitTest` — **BUILD SUCCESSFUL** (the other
  session's suites included; `PathDangerGradeTest`, 9 tests, added).
- `./gradlew :app:assembleDevRelease` — **BUILD SUCCESSFUL**.
  `app-dev-release.apk` (2026-11-28 01:54): `sharedUserId=android.uid.system`,
  no `debuggable`, `extractNativeLibs=false`. Both aarch64 libraries carry the
  final code: the APK's `lib/arm64-v8a/libblazer_rootd.so` is byte-identical
  (md5 `66ccf58c…`) to `llvm-strip`ping the freshly built aarch64 daemon, and
  the binaries contain "the root daemon file changed after the app verified
  it", "refusing to open a Fifo" and "refusing to change the attributes of a
  symlink's target". Nothing was installed on the phone.

### Reviewer's proofs (`study/12_review_proofs/run.sh`, work dir `/tmp/opencode/proof12`)

`src/bin/rootd.rs` in the proof crate is the shipped daemon `main` verbatim; it
was updated with the shipped file (it no longer compiles against the old
`serve(&mut reader, …)` signature otherwise).

The numbers below are from a run on the final tree (a first run earlier in the
round, before the last two small changes, printed the same RESULT lines; Q3a
was 1.03 s / 30.03 s, Q3f left 37,794 of 40,040 nodes both times).

| Proof | Result |
|---|---|
| Q1a | 40 trials, 40 real SIGKILLs: 35 correct moves, 5 clean failures with the source kept, **0 BAD**, **0 temps left** |
| Q1b | 200 tries: **0** reads served by a newer daemon, 200 clean failures (N10) |
| Q2a | 100 trials of live symlink swaps: **0** files lost outside the tree |
| Q2b | **0** secret files reached the destination |
| Q2c | **not reproduced in 320,786 calls / 20 s** (N2 was "confirmed after 4 calls") |
| Q2d | every symlinked-parent mutation refused; `remove_tree` on the symlink removes the link only |
| Q2e | unchanged (`..` refused, magic links refused, `/dev/shm` lists) |
| Q2f | `open_read(fifo)` returns in **0.0 s** with `not-supported: … refusing to open a Fifo`; the second caller waits **0.0 s** (was 30 s / 29.5 s) |
| Q3a | first call returns at **1.03 s** on cancel (was 1.02 s, but it tore the session down); the second caller now fails with **its own** 30.03 s timeout instead of being blocked on the mutex and respawned |
| Q3b | 30.04 s (the request deadline, nothing cancels) |
| Q3c | a stuck root **READ** now obeys the job's cancel: **1.03 s** (was 30.06 s) |
| Q3d | a stuck LIST is still blocked at 35 s — no cancel exists for a JNI listing (unchanged, documented) |
| Q3e | job A is refused at once (a FIFO is no longer opened, N7), job B's write **and** finish are `Ok` — the "cancel one job, all jobs fail" symptom is gone; the exact scenario cannot be built any more |
| Q3f | cancel of a 40,040-node delete: job returns `interrupted` after 2,241 removals, **37,794 nodes left at return and 37,794 after the daemon exited** (was 0) |
| Q4 | **not reproduced in 20,000 open/read/drop cycles**, daemon fds: **3** (N3 was "busy after 2,322") |
| Q5 | routing table unchanged (only the safe direction) |
| Q6 | `last_used()` is now `Some(…)` (R23) |
| Q7 | every path the review listed now gets the second dialog: `/`, `/data`, `/data/user`, `/data/data`, `/mnt`, `/data/system_ce…`, `/data/system_de…`, `/data/misc_ce|_de…`, `/data/vendor`, `/data/property`, `/data/user_de/0`, `/mnt/vendor/persist`, `/metadata`, `/system_ext`, `/odm`, `/vendor_dlkm`, `/linkerconfig`, and all three spellings of the app dir. `/data/media/0/DCIM` and `/mnt/pass_through/…` stay "strong only". |
| Q8 | unchanged: the *local backend* still follows a symlinked folder component (that is the uid-1000 backend); N6's fix is the confirmation, proven by `PathDangerGradeTest.aSymlinkedFolderIsResolvedBeforeTheDecision` |

Which proofs became regression tests (`cargo test` / `gradlew
:app:testDevDebugUnitTest`, no phone needed):

| Proof | Test |
|---|---|
| Q1b (N10) | `a_handle_from_an_old_session_never_reaches_the_new_daemon` (existing) |
| Q2c (N2) | `set_attrs_never_follows_a_final_symlink` |
| Q2f (N7) | `a_fifo_is_refused_before_it_is_opened`, `a_file_kind_is_refused_for_a_device_node` |
| Q3a/Q3e (N8) | `a_stuck_request_is_abandoned_by_id_and_other_callers_are_served` |
| Q3c (R5) | `cancel_reaches_a_request_in_flight` + the new handle-token path in `review12.rs` |
| Q3f (N1) | `cancel_stops_a_root_delete_and_the_session_survives`, `a_closed_stdin_stops_a_root_delete` |
| Q4 (N3) | `closes_are_queued_and_never_leak_handles` |
| Q6/R23 | `an_idle_daemon_is_stopped` |
| Q7 (N5, N6) | `PathDangerGradeTest` (9 tests, JVM) |
| Q8 (N6) | `PathDangerGradeTest.aSymlinkedFolderIsResolvedBeforeTheDecision` |
| R10/N9 | `a_new_node_inherits_the_folders_group_through_the_fd` |
| N11 | `a_daemon_file_that_changed_after_configure_is_not_run` |
| N14 | `remove_tree_reports_the_real_error_kind` |

---

## 4. Not fixed, not verifiable off-device

1. **N12** (the `/data/media/0` → `/storage/emulated/0` stat mirror depends on
   su's mount namespace) — unchanged; it needs `su -c ls /storage/emulated/0` on
   the phone. Fail-safe either way (the stat just fails).
2. **N13** (both `/` rows render one subtree after a source switch) — **not
   changed**. It is cosmetic (labels and dialogs stay correct, no job changes
   privilege), and the fix means re-keying `dirs`/`expanded` in
   `PaneFragment.kt`, which the other DeepSeek session was editing throughout
   this round. Left for a focused change.
3. **N11, the strong half** — a build-time embedded BLAKE3 (or exec from a
   sealed memfd) is not done; the digest is pinned at the first spawn instead.
4. **SELinux labels** — the relabel path is written to be fd-only, but this host
   has no SELinux policy for those labels, so the *label* branch of N2 is proven
   only by code inspection, not by a test. The chmod/chown branch is proven.
5. **Root-only behaviour** — writing as uid 0 (fchown/chmod on foreign files,
   device nodes, the `su` process model) cannot be exercised here. Everything in
   this round ran as the normal user over pipes.
6. **Q3e's trigger no longer exists**: opening a FIFO as root is refused before
   the open (N7), so "cancel job A while it blocks in `open(2)`" cannot be
   reproduced any more. The property it was probing is covered by the
   cancel-aware test above.
7. **N6 on the device**: the app resolves paths as uid 1000. Where uid 1000 may
   not traverse a parent, the raw path is graded — the same fail-open as before,
   for a path the app cannot even see.

---

## 5. What changes for the reviewer's precaution list

- Precaution 1 ("a root Delete cannot be undone, even with Cancel") **no longer
  applies**: Cancel is a protocol message the daemon obeys (§N1), and closing
  stdin stops it too.
- Precaution 2 ("do not copy/move into a root folder another app can write,
  N2") **is much weaker**: chmod/chown/relabel go through the fd of the node
  that was opened, never through the final name.
- Precaution 3 ("do not Move out of /data, /system, /vendor; use Copy then
  Delete") **no longer applies**: a Move confirms its sources with the same
  decision a Delete uses (N4/N5/N6).
- Precaution 4 ("force-stop when the folder says busy: too many open handles")
  **no longer applies**: closes are queued, and the daemon reports its handle
  count (N3).
- Precaution 5 ("do not open FIFOs or device nodes") is now **enforced by the
  daemon** (N7).
- Install step: the protocol version is now 3, so the app must ship the new
  `libblazer_fs_core.so` **and** the new `libblazer_rootd.so` together. An
  extracted daemon from an older build is refused with "root daemon speaks
  version 1/2" until `RootSupport.configure` re-extracts it (which an app update
  does, because the file name carries `lastUpdateTime`). Nothing was installed
  this round.
