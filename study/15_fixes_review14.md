# 15 — Fix round: review 14 (M1–M3, S1–S6)

Date: 2026-11-28. Tree: `/home/comrade/builds/android/blazer-documentsui/`.
Author: this session (DeepSeek on opencode), not the reviewer.
Nothing was installed on the phone, no `adb`, no `git commit`, no credential was
read or printed.

Scope: every must-fix (M1, M2, M3) and every should-fix (S1–S6) of
`study/14_review_root_fixes3.md`. The reviewer's proofs
(`study/14_review_proofs/run.sh`) were re-run after the fixes; the result lines
are quoted below.

Status counts: **3 must-fix fixed, 6 should-fix fixed**, 2 items are only
partly verifiable off-device (§3). E1/E2 (the should-fix the reviewer could
reproduce) now report "not reproduced" over ~27k/35k racing calls.

---

## 0. What runs where

- `rust/crates/fs-root/src/server.rs` — the daemon's reader/worker (M1, M2).
- `rust/crates/fs-root/src/client.rs` — the app side (S1, S2, S4).
- `rust/crates/fs-root/src/strict.rs` — creation + owner inheritance (S3).
- `rust/Cargo.toml` — `rustix` feature `"process"` (only for `geteuid()`).
- `android/app/src/main/java/.../logic/PathDanger.kt` — the one grade decision
  (S5, S6).
- `android/app/src/main/java/.../logic/DeleteConfirm.kt` — **new**: the
  confirmation plan every destructive action goes through (M3).
- `android/app/src/main/java/.../ui/PaneActivity.kt` — one local edit: the
  dialog chain now comes from `DeleteConfirm.plan` (M3).
- Tests: `rust/crates/fs-root/tests/review14.rs` (new, 12 tests),
  `android/app/src/test/.../DeleteConfirmTest.kt` (new, 10 tests),
  `.../PathDangerGradeTest.kt` (updated for S5/S6).
- `rust/crates/fs-root/src/bin/fake_rootd.rs` — two new fake modes
  (`close_stdout`, `logger`) for the S1/S4 tests.

The restyle / network-places work in the Kotlin files was not touched: the only
Kotlin edits are the `confirmDestructive` body, the `PathDanger` decision, and
the new file. Every edit was made after re-reading that exact region.

---

## 1. The findings

### M1 — one cancel slot → a SET of cancelled ids (data loss)

**What the daemon remembers now.** `server.rs:95` `CancelSet` (`VecDeque` for
the eviction order + `HashSet` for the lookup a walk does per entry), bounded by
`CANCEL_SET_CAP = 1024` (`server.rs:48`). `Control::cancel` (`:139`) inserts,
`take_cancelled` (`:150`) removes-and-returns, `clear_cancel` forgets an id
whose request finished, `stop_requested` (`:164`) is what a running delete or
listing polls. Id 0 (a fire-and-forget close) is never tracked.

**Checked in two places (the reviewer's two asks):**
- when a request is dequeued: `server.rs:268` — a request cancelled while it
  waited is answered `Interrupted` and **never started**;
- between entries/chunks of a running one: `stop_requested` (unchanged call
  sites in `OP_LIST` and `OP_REMOVE_TREE`, and `strict::remove_tree_strict`).

A second cancel, or any other request timing out meanwhile, can no longer
overwrite the first: each id has its own entry.

**Tests.** `review14::a_cancelled_queued_delete_is_never_started` — two work
requests are queued behind a request whose reply pipe is deliberately full,
**both** are cancelled; the test asserts both trees are intact and both ids are
answered `Interrupted`. `review14::a_stale_generation_...` covers the client
half. `review14::a_flood_...` also cancels a queued stat under a full queue.

**Proof (was: B deleted in full).**

```
B1  job A (running) cancelled, returned after 0.16 s: Err("interrupted"); A nodes left 55055 of 60060
    job B (queued) cancelled, returned after 0.10 s: Err("interrupted"); B nodes left at return 20020 of 20020; progress frames B saw 0
    once the daemon is quiet: B nodes left 20020 of 20020; A nodes left 55055 of 60060
RESULT B1: the cancelled delete did not run
B1b a stat queued behind the delete, 1 s deadline: 1.00 s Err("timeout: the root daemon did not answer in time")
    job B (queued) cancelled, returned after 0.10 s: Err("interrupted"); B nodes left at return 20020 of 20020
    once the daemon is quiet: B nodes left 20020 of 20020; A nodes left 0 of 150150
RESULT B1b: the cancelled delete did not run
```

### M2 — the reader never blocks on the work queue (data loss)

**Reader.** `server.rs:303` `input_loop` still owns the blocking `read(2)`, which
is correct, but it no longer waits for the worker:
- `OP_CANCEL` is applied on the reader thread (`control.cancel`) as before;
- a work frame that is already cancelled is not queued at all;
- the queue is an **unbounded channel** with a counter: `reserve_slot`
  (`server.rs:176`) is a non-blocking compare against `WORK_QUEUE_CAP = 1024`
  (`:43`). Above the cap the frame is **not** queued; its id goes into a bounded
  `busy` deque (`note_busy`, `:186`) and the worker answers it
  `FsErrorKind::Busy` ("the root daemon's input queue is full; try again") as
  soon as it is free (`server.rs:239`). The reader never waits;
- EOF sets `hard_stop` and appends an `InFrame::Stop` marker (`server.rs:346`).
  Ordering is honest: frames read before the EOF are still processed, and the
  session ends exactly at the marker (`server.rs:235`).

**Post-mortem work.** `server.rs:918` `changes_the_filesystem(op)`: once stdin
is closed, a queued request that would write, create, rename, relink or delete
is dropped instead of started (`server.rs:263`). Round 13 relied on the failed
reply write for this (review B3/R4); a buffered pipe could hide it, so it is now
explicit.

**Tests.**
- `cancel_is_seen_with_more_than_sixteen_queued_frames` — 40 requests + the
  cancel sit behind a running listing; the delete must not run.
- `eof_is_seen_with_a_full_work_queue` — same shape plus a queued delete, then
  stdin closes: the listing must stop with `Interrupted` **and** the delete must
  not touch its tree.
- `a_flood_over_the_cap_is_answered_busy_and_control_still_works` — 1100
  requests against a 1024-slot queue: ≥50 must be answered `Busy`, and a
  `CANCEL` sent after the flood must still be obeyed.

All three are deterministic: the "running request" is a listing whose reply pipe
the test deliberately does not drain, so the worker is really blocked and no
timing luck is involved. Each fails against the round-13 code (verified by
temporarily restoring `sync_channel(16)`; see the table in §2).

**Proof (was: full delete, 0 left).**

```
B5  150150 nodes; 20 timed-out requests queued; job returned 1 ms after cancel: Err("interrupted"); nodes left at return 118504, once quiet 118504
RESULT B5: the delete stopped
B5  150150 nodes; 10 timed-out requests queued; job returned 0 ms after cancel: Err("interrupted"); nodes left at return 134813, once quiet 134813
RESULT B5 (control, 10 queued): the delete stopped
B3  daemon exited Some("0.00 s") after the kill; nodes left once quiet 34034; queued single removes: 4 present at the kill, 4 present after the daemon exited
RESULT B3: orphan stops: yes; queued requests executed after the parent died: 0
```

### M3 — every Delete asks (data loss)

**The decision.** New `logic/DeleteConfirm.kt`: `plan(actionTitleRes,
systemTitleRes, targets, appDataDir)` (`:40`) returns the dialog chain and is
**never empty**:
1. the ordinary dialog for every action — count, the first six names, the folders
   (`MAX_NAMES`/`MAX_FOLDERS`), and `Total:` when it is known (`totalBytes`,
   `:155`: all targets are plain files with a listing behind them — a folder is
   not its own size, so no total rather than a wrong one);
2. for grade STRONG/DOUBLE the strong dialog with full paths and `root:` marks;
3. for grade DOUBLE the "this is a system path" dialog naming the paths.

A root target inside user storage still gets at least the strong dialog
(`DeleteConfirm.kt:49`), as before.

**The only route to the job engine.** `PaneActivity.confirmDestructive`
(`:466`) builds that plan (`:478`) and calls `onConfirmed()` **only** after the
last step's positive button. `Transfers.delete` is called from `startDelete`
(`PaneActivity.kt:420`) and nowhere else; `startDelete` is called only from the
confirmed lambda of `onDeleteRequested` (`:407`, the confirmed call at `:414`). Both Delete entry points
(the strip button `:280`, the context menu `PaneFragment.kt:807`) go through
`onDeleteRequested`. Move sources and Rename use the same function, so they
inherit the ordinary dialog too.

**Tests.** `DeleteConfirmTest` (10 tests): every user-storage path in the
review's F1 list yields exactly one step whose message names the item;
`plan` is never empty (including for an empty selection); a folder says "and
everything in it"; a root target in user storage is STRONG; `/data/local/tmp`
is 2 steps and `/data/system` 3 (last one `systemPath`); the total appears when
known and is absent when not; `humanBytes`.

**Proof.** The reviewer's F script only prints `PathDanger` grades, and its
header ("NONE = Delete runs with no dialog") is now wrong: **grade NONE still
shows the ordinary dialog** — the app no longer has a "no dialog" case. F1 is
unchanged otherwise:

```
F1  /storage/emulated/0                              NONE    canonical=/storage/emulated/0
    /data/data/com.termux/files/home                 NONE    canonical=/data/data/com.termux/files/home
```

### S1 — a leftover waiter of a dead daemon can no longer cancel/tear down the new one

**Client.** `exchange`, `list` and `remove_tree_inner` now carry the generation
of the session the request was sent to, and abandon/tear down only if it is
still current: `client.rs:541` `abandon_gen`, `:550` `teardown_gen`, used at the
three places (`exchange` error path, `list`'s unfinished stream,
`remove_tree_inner`'s abandoned stream). Queued close/cleanup frames already
carried their generation (`Pending`), so nothing else needed a tag.

**Tests.**
- `review14::a_stale_generation_can_neither_cancel_nor_tear_down_a_live_session`
  (deterministic, test seams `abandon_for_test`/`teardown_for_test`/`generation`
  in `client.rs:419-435`): a cancel with the previous generation sends **no**
  `OP_CANCEL` and a stale tear-down leaves the daemon running, while the same
  calls with the current generation do act. With the check removed the test
  fails on the first assertion ("a stale generation sent OP_CANCEL").
- `review14::a_stale_waiter_never_cancels_or_tears_down_the_new_session` — the
  reviewer's A3 shape (8 trials, fake `logger` daemon, a hung request, a kill, a
  hammering caller): 0 stray cancels, 0 extra spawns.

**Proof (was: 1–5 of 60 deaths cost 2–3 respawns).**

```
A3  deaths that cost MORE than one respawn (a fresh session torn down by a stale waiter): 0 of 60
    calls served by a fresh daemon: 305024, of which failed: 0
    fresh daemons that received OP_CANCEL although nothing on them was cancelled: 0 (0 frames)
RESULT A3: not reproduced
```

### S2 — the idle reaper counts every kind of activity

**Client.** `client.rs:337` `Activity`: a guard that increments `in_flight` when
a request starts and, when dropped, decrements it **and** records the finish
time. It is taken by `exchange` (`:473` via `activity()`) and by `list`,
`remove_tree_inner`, `RootRead::request_at`, `RootWrite::write/finish/sync`.
The reaper (`client.rs:745`, `:757`) skips the TTL when `in_flight > 0` and
re-checks under the connection lock before tearing down, so a request that
starts in the same instant is not killed and respawned for nothing.

**Test.** `review14::a_long_single_operation_is_not_killed_by_the_idle_reaper`:
TTL shortened to 400 ms; a 1.2 s slow write, a 1.6 s slow read and a 1.2 s slow
recursive delete must all succeed **on the same pid**, and an idle daemon must
still be stopped afterwards (R23 kept).

**Proof (was: each failed at 0.8 s, the delete left 538 of 2004 nodes).**

```
A6  slow 1.9 MB write (100 ms between chunks): after 3.0 s -> Ok(())
    remove_tree of 2004 nodes with a 1 ms progress callback: 2.2 s -> Ok(()); 0 nodes left
    slow read of 4 MiB: 4194304 bytes in 3.2 s -> Ok(())
```

### S3 — owner inheritance only on the node that was just created

**What changed.** Directories and symlinks are no longer created under their
final name and then re-found:
- `strict.rs:539` `create_dir` and `:563` `create_symlink` create under an
  unguessable `.blazer-newdir-…` / `.blazer-newlink-…` name (`unique_temp`,
  `:507`), apply the inherited owner **through the fd of that node**
  (`apply_inherit_created`, `:440`: type, `uid == geteuid()`, link count 1 for a
  symlink / ≤2 for a directory, and the (dev, ino) recorded right after
  creation), and only then publish it under the real name with
  `RENAME_NOREPLACE` (`publish_created`, `:519`). Nothing ever looks the final
  name up for an attribute change, so a writer of the destination folder cannot
  make root chown their node — they can only race the *published* name, which
  the attribute change never touches.
- On failure nothing is left behind: the temp name is removed (or renamed
  back) and an existing name makes the call fail with `Exists` instead of being
  replaced.
- `mkdir_beneath` (`:838`) uses the same helper for its missing components.
- `Cargo.toml`: `rustix` gained the `"process"` feature for `geteuid()`.

**Tests.**
- `inherit_is_not_applied_to_a_node_swapped_in_after_creation` (deterministic):
  the proof of a created node is taken, the name is swapped for a hard link of a
  victim (E1) or for another directory (E2), and the inherit must be refused.
- `a_symlink_and_a_folder_still_inherit_through_the_verified_fd`: the positive
  case (both take the folder's group), `mkdir` over an existing name is
  `Exists` with the inode and group unchanged, and no `.blazer-new*` name is
  left behind.
- `a_directory_renamed_over_a_new_one_never_takes_its_group`: the E2 race
  (1.5 s); the victim's group is unchanged after every round.

**Proof (was: E1 took the group in 299 tries, E2 in 28).**

```
E1  34848 symlink calls, 34841 swaps won; victim gid 1000 -> 1000
RESULT E1: not reproduced in this run
E2  26845 mkdir calls, 26834 swaps won; victim dir gid 1000 -> 1000
RESULT E2: not reproduced in this run
```

### S4 — a daemon whose output closed is detected and replaced

**Client.** `Router` carries `closed` (`client.rs:147`), set by `close()` (the
reader's EOF) and checked by `is_closed` (`:155`); `Conn::alive()` is false when
the router is closed, `register` refuses to fill a dead router, and `ensure`
tears such a session down before spawning a new one
(`client.rs:566` "replacing a dead session", which also reaps the child).

**Test.** `review14::a_daemon_whose_output_closed_is_restarted` (fake
`close_stdout`: HELLO, then closes fd 1 and stays alive): four calls, each must
return in < 1.2 s (not the 1.5 s deadline), fail as `Disconnected` (never
`Timeout`), the generation must advance and ≥2 distinct pids must be seen.

**Proof (was: 4 calls × 2.0 s, one pid).**

```
A5  call 0: 0.01 s Err("Disconnected") daemon pid Some(3343704)
    call 1: 0.02 s Err("Disconnected") daemon pid Some(3343709)
    call 2: 0.02 s Err("Disconnected") daemon pid Some(3343724)
    call 3: 0.03 s Err("Disconnected") daemon pid None
RESULT A5: the session was replaced
```

### S5 — a symlink is graded by where it sits as well as by its target

**Decision.** `PathDanger.grade` (`PathDanger.kt:111`) now asks two questions
and takes the stronger: `gradeOfCanonical(canonical(path))` (what the name
points at) and `gradeOfCanonical(site(path))` (`site`, `:123`: the parent
resolved, the final component **not**), because delete/rename/move act on the
name. So `~/x → /data/system` stays dangerous (target) and a link sitting in a
system folder but pointing into user storage is dangerous too (site) — the
review's "take the stronger".

**Tests.** `DeleteConfirmTest.aNameIsAlsoGradedByWhereItSits` (a link in a
non-user-storage folder whose target is `/storage/emulated/0/x`: grade STRONG,
previously NONE, 2 dialogs; a folder link into `/dev` still resolves);
`PathDangerGradeTest` keeps the N6 coverage.

**Proof.** `F3 home/to-storage` is now STRONG (round 14 printed NONE for the
same row: it was graded only by its target).

### S6 — another app's data folder gets the same dialogs as its DE twin

**Decision.** `PathDanger.isAppDataDir` (`PathDanger.kt:210`) names
`/data/data/<pkg>`, `/data/user/<n>/<pkg>` and `/data/user_de/<n>/<pkg>` (and
anything below them); `gradeOfCanonical` (`:133`) grades them DOUBLE — after the
user-storage rule, so the Termux home (`/data/data/com.termux/files/home`)
stays NONE, which is the user's own folder.

**Tests.** `PathDangerGradeTest.anAppDataFolderGetsTheSameDialogsAsItsEncryptedTwin`
(CE/`/data/user/0`/DE all DOUBLE and equal) and `onlyAppDataFoldersArePromoted`
(`/data/data`, `/data/user/0`, `/data/media/0`, `/data/local/tmp` are not app
folders). `DeleteConfirmTest.anAppDataFolderGetsTheSameDialogsAsItsEncryptedTwin`
checks 3 dialogs for all three spellings.

**Proof (was: CE rows STRONG, DE row DOUBLE).**

```
F2  /data/data/com.android.providers.telephony/databases/mmssms.db DOUBLE  canonical=…
    /data/user/0/com.android.providers.contacts/databases/contacts2.db DOUBLE  canonical=…
    /data/user_de/0/com.android.providers.telephony                DOUBLE  canonical=…
```

---

## 2. What was run

- `cargo test --workspace` in `rust/`, `nice -n 15`: **all pass**, no failures
  (fs-root: 3 + 11 + 12 + 19 tests, the rest as before).
- `./gradlew :app:testDevDebugUnitTest :app:assembleDevRelease`, `nice -n 15`:
  **BUILD SUCCESSFUL**; 123 JVM tests in total, 11 of them new in this round:
  `DeleteConfirmTest` (10) and `onlyAppDataFoldersArePromoted` in
  `PathDangerGradeTest` (which is now 10 tests), plus one assertion of
  `appDirAliasesAreAllHard` updated from STRONG to DOUBLE for S6.
- `study/14_review_proofs/run.sh ~/.cache/proofs14-work` (A,B,C,F), work dir
  outside the tree under `~/.cache` (never `/tmp`), deleted afterwards:
  `rootd.rs == the shipped blazer_rootd.rs`, every RESULT line as quoted above.
- APK: `android/app/build/outputs/apk/dev/release/app-dev-release.apk`,
  2026-11-28 03:12, 14,942,681 bytes. Its
  `lib/arm64-v8a/libblazer_rootd.so` (583,400 bytes, md5 `259edbd0a3f8509a2ee67c195d661d52`)
  contains the new strings ("the root daemon's input queue is full; try again",
  `.blazer-newdir`, `.blazer-newlink`), so the shipped daemon is the fixed one.
  Nothing was installed.

### Did the new tests have power? (each fix reverted in turn)

| Fix reverted | Test that failed | Observed |
|---|---|---|
| generation check in `abandon_gen`/`teardown_gen` | `a_stale_generation_…` | "a stale generation sent OP_CANCEL to the live daemon: left 1, right 0" |
| router-closed check (`alive`, `register`) | `a_daemon_whose_output_closed_is_restarted` | "call 1 waited 1.51887882s: a dead reader was not noticed" |
| `sync_channel(16)` reader (round 13) | `cancel_is_seen_with_more_than_sixteen_queued_frames` | "the daemon never answered the cancel for request 60" / B left 0 of 40 |
| `sync_channel(16)` reader (round 13) | `eof_is_seen_with_a_full_work_queue` | "the EOF was not seen while the queue was full: the listing ran to the end" |
| `sync_channel(16)` reader (round 13) | `a_flood_over_the_cap_is_answered_busy_and_control_still_works` | no Busy replies, cancel unseen |
| dequeue-time cancel check | `a_flood_…` | "a cancel sent after the flood was not seen" |
| temp-name + `RENAME_NOREPLACE` (back to create-by-final-name) | the reviewer's E2 proof | `RESULT E2: CONFIRMED` (355 calls, victim took gid 39) |

(The M1 "two cancels" case cannot be produced by reverting one line any more —
the data structure *is* the fix; `a_cancelled_queued_delete_is_never_started`
asserts both trees survive.)

---

## 3. Not fixed / not verifiable off-device (honest list)

1. **S3 residual, theoretical.** Between `mkdirat`/`symlinkat` of the temporary
   name and the `openat` that pins it there is still a window in which a writer
   who watches the directory (inotify) could substitute their own node — the
   temp name is unguessable but not secret from a watcher. Winning it needs the
   attacker to react faster than two syscalls. The reviewer's E1/E2 shape (racing
   the *published* name) is closed and proven.
2. **`geteuid()` vs uid 0.** The check `st_uid == geteuid()` is what closes E2 on
   the phone (a foreign node is owned by the attacker, root's node by 0). It is
   weak in the host tests, where the daemon and the attacker are the same user;
   there the inode identity and the temp name carry it. The phone behaviour (root
   `fchown` onto a foreign uid, SELinux labels) was **not run on the device**.
3. **M2 "Busy" timing.** A `Busy` reply is written by the worker, so it is as
   prompt as a strictly serialised connection allows: immediate if the worker is
   idle, after the current request otherwise. The reader never waits, which is
   the property the review needed.
4. **Post-EOF policy is a list.** `changes_the_filesystem` (`server.rs:918`),
   consulted at `server.rs:263`, is a hand-maintained list of ops. A future
   mutating op must be added there; it is an allow/deny list, not a derived
   property.
5. **M3 is UI.** The dialogs are JVM-tested as a decision (`DeleteConfirm.plan`)
   and the wiring in `PaneActivity` was read, not run: no Robolectric/device run
   of the dialog chain. The "no path without a confirmation" claim rests on
   `Transfers.delete` having exactly one caller (`PaneActivity.kt:420`). The "no path without a confirmation" claim rests on
   `Transfers.delete` having exactly one caller (`PaneActivity.kt:420`).
6. **Untouched from earlier rounds:** N11 (exec-time hash window), N12 (media
   mirror stat depends on su's mount namespace), N13 (cosmetic), the SELinux
   label branch, kernel-hang stalls, and `fs-local`'s own `set_attrs`. The
   review's low note "`teardown_locked` clears `st.unfinished`" is still true and
   still only costs a leftover temp when the engine's own `remove_partial` does
   not run.
7. **A request that was read before the EOF and is read-only** (a stat, a
   listing) is still answered; only filesystem-changing requests are dropped
   after the EOF (see M2 above). That is deliberate: the protocol tests feed a whole
   stream into `serve()` and expect answers.
8. **`PathDanger.site`** is exercised on the host only for the "site is stronger
   than target" direction (a link outside user storage pointing in). The reverse
   (site DOUBLE, target NONE: a link inside `/data/system`) needs the phone.
9. **The `system` flavor** was not built; only `devRelease`, as in the review.
