# 14 — Third review of the root backend: the fixes from round 13

Date: 2026-11-28 (02:00–02:25 CET). Reviewer: Claude (Opus), independent of the author (DeepSeek).
Tree: `/home/comrade/builds/android/blazer-documentsui/`. **Nothing under `rust/` or `android/` was
changed.** No adb, nothing installed, no commits.

Proofs: `study/14_review_proofs/run.sh [work-dir] [A,B,C,F]` (about 4 minutes, needs ~1.5 GB and a few
hundred thousand inodes in the work dir). The daemon in the proofs, `rootd`, is byte-for-byte
`android/rust-jni/src/bin/blazer_rootd.rs` built against the real `rust/crates/fs-root` (run.sh checks
this with `cmp`). `fake14` is an instrumented / misbehaving daemon. Everything ran as the normal user over
pipes. Log of the final run: the numbers below.

---

## Verdict

**No — do not install `app-dev-release.apk` yet.** Three must-fix items, each small:

1. **M1 — a cancelled root delete can still run in full (N1 is back, in a new shape).** The daemon
   remembers only ONE cancelled request id (`server.rs:52`, `:148`). A second cancel, or any request that
   times out meanwhile, overwrites the first. Proof B1 and B1b: a queued root delete that the user
   cancelled returned "interrupted" at once, and then the daemon deleted all 20,020 nodes of it.
2. **M2 — when 17 or more frames are waiting in the daemon, Cancel and "the app died" are not seen.** The
   daemon's input thread blocks on a full 16-frame queue (`server.rs:28`, `:151`) and stops reading
   stdin. Proof B5: after 20 timed-out requests, a cancelled 150,150-node delete ran to the end (0 left).
   With 10 queued requests the same cancel worked (104,434 kept).
3. **M3 — Delete in user storage has no confirmation at all.** Not new in this round, but it is the
   biggest data-loss risk in the build. `PathDanger.grade` returns NONE for `/storage/emulated/0/...`,
   `/sdcard/...`, `/mnt/user/0/...` and the whole Termux home, and `confirmDestructive` then deletes
   straight away (`PaneActivity.kt:502` → `second()` → `:490` → `onConfirmed()`). One tap on the
   Delete strip button deletes the selection, even `/storage/emulated/0` itself. The strings
   `delete_confirm` / `delete_confirm_folder` exist but are no longer used.

Everything else the author claimed holds up under my own proofs: id routing, fd-based chmod/chown/times,
the FIFO refusal, handle closes, prompt cancel of a single delete or copy, and the daemon stopping when the
app dies. The remaining findings are fail-safe or need a hostile writer in the destination folder (§3).

**APK on disk:** `app-dev-release.apk`, 2026-11-28 01:54:34. The newest source change is
`strict.rs` at 01:48:05. The APK's `lib/arm64-v8a/libblazer_rootd.so` (566,160 bytes, md5
`66ccf58c…`) is byte-identical to the stripped devRelease daemon built at 01:48:33, and it contains the
round-13 strings. `libblazer_fs_core.so` contains the N11 refusal text. Manifest: `sharedUserId=
android.uid.system`, no `debuggable`, `extractNativeLibs=false`. Signer `CN=marx, OU=termarx`, SHA-256
`ce89479e…ec91b124` (same as review 12). So the APK is current, but it carries M1–M3. It must be rebuilt
after the fixes.

---

## 1. Status of each finding

| Item | Status | Evidence (proof → result) |
|---|---|---|
| **N1** cancel of a root delete | **PARTIAL — regressed in a new shape (M1, M2)** | B2: 20 trials, cancel → return ≤ 3 ms, **0** nodes removed after return. B3: app SIGKILLed → daemon exits 0.02 s later, stops deleting. **But** B1/B1b: cancelled queued delete deleted in full; B5: cancel unseen with > 16 queued frames. |
| **N2** symlink swap at the final name | **FIXED** for set_attrs. Residual E1/E2 in the inherit path (§3, S3). | C1: set_attrs(link, mode+mtime+gid) → target unchanged, the link got gid/mtime. C2: follow=true on a link refused; a directory gets mode/gid/mtime. C3: 112,332 calls against 341,072 live swaps → victim unchanged. C4 grep: the only attribute syscalls left are `chownat(fd,"",EMPTY_PATH)` and `/proc/self/fd/N` forms. Checked separately on this kernel: `utimensat("/proc/self/fd/N")` on an `O_PATH\|O_NOFOLLOW` symlink fd changes the **link**, not the target; `chmod` on it fails `EOPNOTSUPP` (and is skipped for links anyway). |
| **N3** handle leak | **FIXED** | A7: 200 kill/respawn cycles with open reads, listings, drops in both orders → threads and fds back to baseline (+3 fds = the one live daemon), 0 zombies, `handle_count() = 0`. B4: `handle_count() = 0` after a cancelled copy. |
| **N4** Move sources | **FIXED** (read) | `confirmTransfer` (`PaneActivity.kt:576-618`) calls `confirmDestructive(action_move, targets)` when `move`. |
| **N5** missing system trees / ancestors | **FIXED** | F2: `/`, `/data`, `/data/`, `//data//system/`, `/data/./system`, `/data/data`, `/data/user/0`, `/data/user_de/0`, all three app-dir spellings → DOUBLE. Gap S6 (CE provider data only STRONG). |
| **N6** symlinked folder in the Termux home | **FIXED** | F3: `<home>/sys/x` with `sys → /sys/kernel` → DOUBLE, canonical `/sys/kernel/x`. Residual S5 (a symlink as the *final* component is graded by its target). |
| **N7** FIFO/device opened before refusal | **FIXED** | D1: 8 s of live file↔FIFO swaps, 75,834 open_read calls, slowest 6.9 ms, no FIFO handed out, content always right. D2 (open_write): 31,665 calls hit the race between the pre-check and the open (ENXIO from `O_WRONLY\|O_NONBLOCK`), harmless; slowest 10 ms. Devices: see §2(d). |
| **N8** one cancel fails every job | **FIXED** | A1: 16 threads × 400 stats with replies **out of order** and 40 % random cancels → 6,364 ok, **0 wrong replies**. A2: 200 rounds of "cancel a slow request, then ask again" → 0 wrong, 0 errors. B1b: job A finished `Ok` while another request timed out. Residual S1 (A3). |
| **N9** owner of created files | **FIXED for files** (fd from `openat`). Residual E1/E2 for symlinks and directories. | Author's test; my E1/E2 show the by-name path. |
| **N10** generation stamp | **FIXED** | `exchange` returns the generation taken under the same lock (`client.rs:417-433`). A1/A2 clean. |
| **N11** exec-time check | **PARTIAL** (as the author says) | `verify_daemon_file` hashes the file, then `su` re-opens it by path: a short window remains. First spawn pins whatever is there. Not an escalation on this phone (§4). |
| **N12** media mirror stat | **OPEN, unverifiable here** | Unchanged. Fail-safe. |
| **N13** two `/` rows | **not re-tested** | UI only. |
| **N14** nits | **FIXED** | Version 3, MKDIR mode mandatory, real error kinds. New nit: error text `io: …: errno 6 (errno 0)`. |
| **R4** teardown / orphan | **FIXED** | B3: no orphan keeps working; the 4 queued single removes were **not** run after the parent died (the reply write fails first). |
| **R5** cancel / timeouts | **FIXED** | B2, B4 (copy cancel → return ≤ 2 ms, nothing created afterwards, 0 temps after the next request). The lock is no longer held while waiting (A1 throughput 1,500 calls/s with out-of-order replies). |
| **R6** uid-1000 confirmations | **FIXED except M3** | see N4–N6, M3. |
| **R9** | = N11 | |
| **R10** | = N9 | |
| **R23** idle shutdown | **FIXED, with a new side effect (S2)** | A6. |

---

## 2. The specific questions

### (a) The rewritten client

- **Id routing under concurrency: correct.** A1 used a fake daemon that answers every STAT from its own
  thread after a random 0–20 ms, so replies come back in random order. The reply size is a hash of the
  path, so a wrong delivery is visible: **0 in 6,364**. A cancelled request's late reply never reached a
  later request (A2, 200 rounds). `is_terminal` closes streaming slots correctly; ids never reach 0.
- **No deadlock found.** Lock order is always conn → pending → router; `Drop` takes pending, then only
  `try_lock`s conn. The reader thread sends to a request's channel *outside* the router lock.
- **No thread, fd or handle leak** (A1, A7). One idle-reaper thread per backend lives up to 30 s after
  the backend is dropped (it holds weak refs only). That is harmless.
- **Daemon dies mid-frame** (A4): every call returns `Disconnected` in 10 ms, and the next call respawns.
  Good.
- **Generations:** handle I/O checks them (`client.rs:1311`, `:1416`, `:1463`, `:1521`, and
  `:1334`/`:1440` before abandoning). **Not** done in `exchange`, `list` or `remove_tree`. See S1.
- **New problems found:** S1 (A3), S2 (A6), S4 (A5), and the daemon-side M1/M2 that the client's
  "abandon by id" design depends on.

### (b) Cancel of a root delete and copy

- **Single job:** prompt and clean.
  - B2: return ≤ 3 ms, 0 removals after return.
  - B4: copy, return ≤ 2 ms; no file created after return; no `.blazer-tmp` left once the next request
    flushed the queue.
- **Parent death:** clean. In B3 the daemon exited 20 ms after the app was SIGKILLed; nothing more was
  deleted and no queued request ran.
- **Several requests at once:** broken (M1, M2).
  - The app runs **2 job workers** (`Core.kt:52`), so two root deletes do share one daemon. The second
    waits in the daemon's queue.
  - Cancelling both, or cancelling the queued one while any other root request times out (a 30 s stat,
    a 120 s listing, a JNI listing that is truncated and abandoned), lets the cancelled delete run in
    full **after** the job already reported "interrupted".

### (c) fd-based chmod/chown/label/utimens

- **No path-based fallback is left** in `fs-root/src` (C4).
- **`/proc/self/fd/N` behaves as intended:**
  - Tested on this kernel: for an `O_PATH|O_NOFOLLOW` fd on a symlink, `utimensat(path, flags=0)` acts
    on the link itself. Path walk stops at the magic-link jump.
  - `chmod` is skipped for links, and the kernel would refuse it anyway (`EOPNOTSUPP`).
  - `setxattr` (label) is skipped for links. The author's comment that "/proc/self/fd/N for a symlink
    resolves the link" is wrong for this kernel, but the code takes the safe side.
- **Directories:** C2 shows mode, gid and mtime applied.
- **Not run:** the SELinux label branch. It uses the same fd path and needs SELinux.

### (d) N7 race between the type check and the open

- **The race window is real.** D2 hit it about 31,000 times in 8 s.
- **FIFOs are harmless:** `O_NONBLOCK` makes the open return at once (read) or fail with ENXIO (write).
  The `fstat` re-check then refuses the FIFO.
- **Devices:** an open with side effects would still happen if a device node were swapped in. But a
  writer cannot make one without `CAP_MKNOD`. Renaming an existing node needs write access to `/dev`
  (tmpfs, root/system only) and the same filesystem. So no unprivileged attacker can stage this.
  Accepted.
- **Residual:** paths that are regular files on `/proc` or `/sys` (opening them can have side effects)
  are allowed by type. They are only reachable through an explicit root write into `/proc`/`/sys`, which
  PathDanger grades DOUBLE.

### (e) N9 ownership inheritance

- **Files: safe.** The inherit is applied to the fd that `openat(O_CREAT|O_EXCL)` returned. Every root
  write in the engine is `Create::Exclusive`.
- **Symlinks and directories:** they are created by name (`symlinkat`, `mkdirat`). `apply_inherit` then
  reopens the **name** (`strict.rs:432-440`; callers `:448`, `:507`, `:720`).
  - The writer of the folder can swap the name in between.
  - E1: a hard link to another file took the folder's group in 299 tries.
  - E2: an existing directory renamed over the new empty one took the group in 28 tries.
  - On the phone, root also `fchown`s it to the folder's **owner** and sets the folder's SELinux label.
- **Limits of the attack:**
  - The planted node must be on the same filesystem.
  - It must pass `protected_hardlinks` (own it, or have read+write) or be renamable by the attacker.
  - Only folders that are not root-owned trigger the inherit.
  - So: only a root copy of a **symlink or folder into another app's data dir or `/data/local/tmp`**,
    with that app actively racing. Low on the owner's phone.
- **Fix:** after the `O_PATH|O_NOFOLLOW` open, `fstat` and require the expected type, `st_uid ==
  geteuid()` (a node root just made is uid 0) and `st_nlink` 1 (link) / 2 (empty dir). Otherwise skip
  the inherit.

### (f) PathDanger

- **Every listed spelling gets the right grade** (F2):
  - `/data/user/0/…` and `/data/user_de/0/…`, the app dir in all three spellings, trailing slashes, `//`
    and `.`;
  - `..` (resolved by canonicalPath; `BPath` refuses it anyway);
  - `/proc/1/root/data/system` (unresolvable for uid 1000, kept raw, still DOUBLE because of `/proc`);
  - `/proc/self/root/data/system` (resolves to `/data/system`).
- **When `canonicalPath` cannot resolve** (a folder uid 1000 cannot traverse, F3 last row), the raw path
  is graded. This is fail-safe in practice:
  - the local backend runs as the same uid 1000, so it cannot traverse that folder either;
  - the root daemon refuses every symlink component.
  - So nothing can reach a different file than the one graded, except through the final component (S5).
- **Move sources** use the same decision.
- **Gaps:**
  - **M3** (above): no dialog for NONE. This includes `/storage/emulated/0`, `/storage`, `/sdcard`,
    `/mnt/user/0`, `/storage/emulated/0/Android/data/<pkg>`, and `/data/data/com.termux/files/home`
    and its `.ssh`.
  - **S5:** the *final* component is resolved too, so a symlink is graded by its target, while delete,
    rename and move act on the link itself.
    - The safe direction: a link to `/data/system` gets DOUBLE.
    - The other direction: a link inside a system folder that points into user storage gets NONE, so
      it is removed with no dialog. Only a link is lost, so this is low.
    - Fix: canonicalise the parent and append the name.
  - **S6:** credential-encrypted data of other apps (`/data/data/<pkg>`, `/data/user/0/<pkg>`, for
    example telephony `mmssms.db` and `contacts2.db`) gets only STRONG. Their device-encrypted
    twins under `/data/user_de` get DOUBLE.

---

## 3. New findings (introduced or exposed by the rewrite)

### M1 — DATA LOSS (CONFIRMED, B1/B1b): one cancel slot in the daemon.
- **Where:**
  - `server.rs:49-71`: `cancel_id: AtomicU32`, `stop_requested(id)` compares against it.
  - `server.rs:144-149`: every `OP_CANCEL` overwrites it.
  - Every client abandon sends one (`client.rs:689-698`): timeouts, cancels, listings broken off early
    (`client.rs:921-933`, e.g. the JNI listing truncated at `MAX_LIST_ENTRIES`).
- **B1 output:**
  - `job B (queued) cancelled, returned after 0.10 s: Err("interrupted"); B nodes left at return 20020
    of 20020`, then `once the daemon is quiet: B nodes left 0 of 20020`.
  - Job A, cancelled second, stopped correctly (45,595 of 60,060 left).
- **B1b:** only the queued job was cancelled. A stat queued behind the running delete timed out after
  1 s; its OP_CANCEL replaced B's. B was then deleted in full (0 of 20,020 left).
- **Fix (daemon):**
  - keep a set of cancelled ids (bounded, e.g. the last 256);
  - check it when a request is taken from the queue (skip it with `Interrupted`) and in
    `stop_requested`.
- **Fix (client):** see S1, so no stale cancel reaches a new daemon.

### M2 — DATA LOSS (CONFIRMED, B5): the input thread blocks on a full queue.
- **Where:** `server.rs:28` `INPUT_QUEUE = 16`; `input_loop` blocks in `tx.send` (`:151`), so it stops
  reading stdin.
- **What piles up:** abandoned requests stay in the daemon's queue (the client only drops their
  replies), and fire-and-forget closes queue there too. While a long delete runs, each 30 s / 120 s
  timeout of another caller adds one frame.
- **Effect:** once more than 16 are waiting:
  - `OP_CANCEL` is never read;
  - neither is stdin EOF, so the "app died" stop of N1 fails the same way.
- **B5 output:**
  - `20 timed-out requests queued; job returned 0 ms after cancel: Err("interrupted"); nodes left at
    return 59965, once quiet 0`.
  - Control with 10: `104434 kept`.
- **Fix:** the input thread must never block:
  - use an unbounded queue, or a bounded one that answers `Busy` itself;
  - drop queued frames whose id is cancelled.

### M3 — DATA LOSS (read, F1): no dialog for a Delete in user storage.
- **Where:** `PaneActivity.kt:466-511`. For grade NONE (`!dangerous`) it runs `second()`, which calls
  `onConfirmed()` when there is no hard path.
- **Not caused by this round** (the opencode history shows the same shape before it), but it ships in
  this APK, and review 12's "plain dialog" assumption was wrong.
- **Fix:** for NONE, show the ordinary dialog (`delete_confirm` / `delete_confirm_folder`, names +
  folder) before `onConfirmed`.

### S1 — ROBUSTNESS (CONFIRMED, A3): a waiter of a dead daemon cancels or tears down the new one.
- **Where:**
  - `exchange` (`client.rs:442-450`), `list` (`:931-933`) and `remove_tree_inner` (`:1667-1669`) call
    `self.abandon(id)` on whatever session is current;
  - on `Disconnected`, `exchange` also calls `self.teardown("desynchronised")`;
  - ids restart at 1 in every session (`:531`, `:750`). The comment at `:687-688` ("the id is never
    reused") is not true across sessions.
- **A3 output** (60 daemon deaths, two waiters each, a third thread calling non-stop):
  - across three runs, 1–5 of the 60 deaths cost 2–3 respawns: the new session was killed by a stale
    waiter;
  - 0–2 fresh daemons per run received an `OP_CANCEL` they should never see. It can hit a live request with the
    same id there, or overwrite a real cancel (M1).
- **Fail-safe** apart from feeding M1.
- **Fix:** carry the generation with the id and abandon or tear down only if it still matches (as the
  handle code already does).

### S2 — WRONG RESULT, fail-safe (CONFIRMED, A6): the idle reaper kills long operations.
- **Where:** `last_used` is written only in `exchange` (`client.rs:396-416`). `RootRead`/`RootWrite`
  chunks, `list` and `remove_tree_inner` never touch it. The reaper (`:621-647`, tick ≤ 30 s, TTL 600 s)
  tears the session down under them.
- **A6** (TTL shortened to 0.8 s): a slow write, a slow read and a slow remove_tree each fail at 0.8 s
  (`the root daemon was restarted`, `disconnected`; the delete left 538 of 2,004 nodes).
- **On the phone:** any single root file copy, read, listing or recursive delete that takes more than
  about 10 minutes fails part-way. No data is lost: the move keeps its source, the temp is removed.
- **Fix:** touch in every request path, or keep an in-flight counter the reaper respects.

### S3 — PRIVILEGE, narrow (CONFIRMED, E1/E2): inheritance by name for new symlinks and directories.
See §2(e).

### S4 — HANG, theoretical (CONFIRMED with a fake, A5): a dead reader with a live daemon is never torn down.
- **When:** the client's reader thread ended (bad frame or closed stdout) while no request was waiting.
- **Effect:** `router.close()` empties the slots, but `st.router` stays `Some`, so `alive()` is true.
  Every later request registers in a dead router and waits its full deadline. The result is `Timeout`,
  not `Disconnected`, so nothing tears down.
- **A5:** 4 calls, each 2.0 s (30 s in production), same pid, until the idle reaper.
- **No trigger with the real daemon is known.**
- **Fix:** mark the router closed and make `alive()` check it.

### S5, S6 — see §2(f).

### Lows (read, not run)
- `teardown_locked` clears `st.unfinished` (`client.rs:751`), so the R22 "remove leftover temps on the
  next session" list is empty after any teardown. Leftover temps are then removed only by the engine's
  own `remove_partial`. B4 and the author's Q1a show 0 temps, so this is a note.
- After `hard_stop`, the worker still executes frames already in its queue. In B3 none ran (the reply
  write fails first); with a buffered pipe some could.
- Every `teardown` waits up to 300 ms for the child under the connection lock. A child that takes
  longer becomes an unreaped zombie (0 seen in A7).

---

## 4. The author's own gap list: what matters for a first install on the owner's phone

| Gap | Matters now? | Why |
|---|---|---|
| **N12** media mirror stat depends on su's mount namespace | **No** | Fail-safe either way. Check later with `su -c ls /storage/emulated/0`. |
| **N13** two `/` rows | **No** | Cosmetic; dialogs carry `root:` per entry. |
| **N11** build-time hash / memfd | **No** | Only uid-1000 processes can replace the extracted daemon, and uid 1000 already has su on this phone (Termux is uid 1000 too). It matters on the day su grants become per-app. |
| **Kernel-level hang delays queued requests** | **Only through M2** | A hung FUSE call stalls every root call until its deadline; that alone is tolerable. But each of those timeouts leaves a frame in the daemon's queue. After 16 of them, Cancel and app death are no longer seen (M2). With M2 fixed, it is only a stall. |

---

## 5. Must-fix list (then rebuild `devRelease` and re-run `study/14_review_proofs/run.sh`)

1. **M1:**
   - a set of cancelled ids in the daemon, checked when a request starts and in `stop_requested`;
   - fix S1 in the same change (generation-checked abandon/teardown).
   - Re-test: B1 and B1b must keep B's tree.
2. **M2:** a non-blocking input thread.
   - Re-test: B5 with the default 20 must keep the tree.
3. **M3:** a plain confirmation for grade NONE deletes.
   - Re-test: read the code, plus a JVM or Robolectric test that NONE still shows a dialog.

**Should fix soon (not blocking):** S2 (touch in all paths), S3 (type/uid/nlink check before
inheriting), S4, S5, S6.

**If the owner installs before the fixes anyway** (precautions):
- run **one root delete at a time**;
- treat a cancelled root delete as "will probably still happen";
- check the selection before every Delete in internal storage or the Termux home, because **there is no
  confirmation**;
- install steps from review 12 still apply: uninstall the old `dev.blazer.files` first and confirm the
  platform cert `ce89479e…`.

---

## 6. Not checked

- **Nothing ran on the phone.** These are reasoned, not observed:
  - su's process model;
  - SELinux labels (N2 label branch, S3 label part);
  - the mount namespace (N12);
  - uid-0 `fchown` onto foreign files;
  - device nodes.
- **The author's own test suite was not re-run.** It writes fixtures under
  `rust/crates/fs-root/target/testdata`, inside the tree I was not to change. My proofs replace it for
  every claim above.
- **Kotlin UI:** read only. No Robolectric or device run of the dialogs (N4, M3), and N13 was not looked
  at again. The other session's restyle changes were not reviewed.
- **Not covered:** the SELinux relabel variant, the kernel-hang stall on a real FUSE mount, and copies
  through the job engine with two workers end to end over JNI.
- **Not reviewed:** `fs-net`, `fs-archive`, `fs-sort`, the `system` flavor. `fs-local`'s own
  `set_attrs` (`chmodat` by name, `lsetxattr` by full path) runs as uid 1000, not root, and only for
  user storage and the Termux home (both uid 1000 here). It was noted, not tested.

## Proof index (`study/14_review_proofs/`)

- `src/bin/p_client.rs`:
  - A1 out-of-order routing + random cancels;
  - A2 late reply;
  - A3 death with waiters (S1);
  - A4 half frame;
  - A5 dead reader (S4);
  - A6 idle reaper (S2);
  - A7 respawn leak check.
- `src/bin/p_cancel.rs`:
  - B1/B1b two deletes (M1);
  - B2 single cancel;
  - B3 parent SIGKILL (driver child process);
  - B4 copy cancel;
  - B5 full input queue (M2; `B5_N=10` control).
- `src/bin/p_attrs.rs`:
  - C1–C3 set_attrs (N2);
  - D1/D2 FIFO swap (N7);
  - E1/E2 inheritance swap (S3).
- `java/F_PathDanger.java`: F1 user storage (M3), F2 spellings (N5), F3 real symlinks (N6, S5).
- `src/bin/fake14.rs`: modes `shuffle`, `logger`, `close_stdout`, `midframe`.
- `src/bin/rootd.rs`: the shipped daemon main, verbatim.
