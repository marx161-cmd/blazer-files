# 12 — Re-review: root backend fixes (R1–R25)

Date: 2026-11-28 (01:00–01:30 CET). Reviewer: Claude (Opus). Host: comrade. Tree:
`/home/comrade/builds/android/blazer-documentsui/`. Nothing under `rust/` or `android/` was changed.
New proofs: `study/12_review_proofs/run.sh [workdir]` (about 4 minutes; Q3 waits out the real 30 s / 120 s
deadlines). All proofs run as the normal user over pipes, in scratch folders they create. No su, no adb,
no phone.

Builds and tests (all green):
- `cd rust && nice -n 15 cargo test -p fs-root`: 19 + 5 pass.
- `cd android/rust-jni && nice -n 15 cargo test`: all pass.
- `cd android && ./gradlew :app:testDevDebugUnitTest`: BUILD SUCCESSFUL, 98 test cases, 0 failures. The
  first try failed on the other session's half-finished icon resources (`IconTable.kt:217`,
  `ic_daemon_*`); the retry passed.
- `app-dev-release.apk` on disk (built 2026-11-28 00:57):
  - `sharedUserId=android.uid.system`, no `debuggable` attribute, `extractNativeLibs=false`;
  - signed `CN=marx, OU=termarx`, SHA-256 `ce89479e…ec91b124`;
  - daemon stored, 497,968 bytes.
  - It is **older than** the Kotlin edits made at 01:09 (`PaneActivity.kt`, `PaneFragment.kt`,
    network places). Rebuild it before installing.

Note: `PaneActivity.kt` and `PaneFragment.kt` changed while this review ran (the other session added
`KIND_NET` and `PaneLocation.toBridge()`). The Kotlin line numbers below are from 01:10.

---

## Verdict

**Yes, with named precautions.** The three former blockers are fixed:
- **R1:** 40 real SIGKILL trials gave no false success, no wrong-file write and no lost source.
- **R2:** about 10,700 live symlink swaps during root deletes, and swaps during root copies, never escaped
  the tree.
- **R3:** every Activity-level job takes its kind and path from one `PaneLocation`.

Five new findings are serious enough to shape how root is used. None of them is triggered by ordinary
browsing or copy-out:
1. **N1:** Cancel does not stop a root delete.
2. **N2:** root `chmod` follows a symlink swapped in at the final name.
3. **N3:** read handles leak until every root open fails with "busy".
4. **N4:** Move takes a source out of a system folder with only the ordinary copy dialog.
5. **N5:** the "system path" second dialog has gaps.

Precautions (also the first-run checklist):
1. A confirmed **root Delete cannot be undone, even with Cancel** (N1). Read the dialog before tapping
   Delete.
2. Do not copy or move **into** a root folder that another app or the shell can write, for example
   `/data/data/<app>/…` or `/data/local/tmp` (N2).
3. Do not **Move** anything out of `/data`, `/system`, `/vendor` or the Termux home's symlinks. Use Copy,
   then Delete, so the delete confirmation runs (N4, N6).
4. When a root folder shows **"busy: too many open handles"**, force-stop the app (N3).
5. Do not open or copy **FIFOs or device nodes** in root folders (`/dev`, sockets and pipes under
   `/data`) (N7).
6. Install steps that still apply:
   - Rebuild `devRelease` after the UI session finishes.
   - Uninstall the old `dev.blazer.files` first: the shared uid changed.
   - Confirm the ROM's platform cert equals `ce89479e…`.

To use root writes freely, fix N1, N2 and N4 first (each is a few lines, §3).

## Counts

**R findings (25):**

| Status | Count | R-ids |
|---|---|---|
| Fixed | 18 | R1, R2, R3 (the former blockers), R7, R8, R11–R17, R19–R22, R24, R25 |
| Fixed with a residual | 4 | R4, R5, R6, R9 |
| Partial | 1 | R10 |
| Open | 1 | R23 |
| Unverified | 1 | R18 |

**New findings (14):**

| Severity | Count | Findings |
|---|---|---|
| High (data loss / privilege) | 2 | N1, N2 |
| Medium | 4 | N3, N4, N5, N6 |
| Low | 7 | N7–N13 |
| Nit list | 1 | N14 |

Confirmed by a proof: N1–N8 and N10.

## 1. R-status (one line each)

| R | Status | Evidence |
|---|---|---|
| R1 handle reuse after restart | **FIXED.** Residual N10 (client-side stamp race; the pid-seeded server ids hold). | Q1a: 40/40 kills after the temp appeared → 24 correct moves, 16 clean failures with source kept, **0 bad**, 0 temps left. Old P1a/P1b: not reproduced. |
| R2 symlink swap in recursive ops | **FIXED** for every *parent* component and for the recursive walks. N2 is a residual at the *final* component (chmod). | Q2a: 10,741 live swaps, 0 outside files lost. Q2b: 0 secret files copied. Q2d: mkdir/rename/open_write/remove/symlink/write_beneath under a symlinked parent are all refused. Old P2: not reproduced. |
| R3 path paired with wrong kind | **FIXED** at every job start (`PaneLocation`, `dest.toBridge()`, `Core.at(location.kind,…)`, `JobSources` per-entry kind, search `Core.at(searchKind, root)`). Residual N13 (UI only). | Audit of all constructions, §2. |
| R4 teardown deadlock | **FIXED.** stdin is closed first and the reap is bounded (300 ms). The orphan keeps running (N1). | Q3a/b: returns; old P3d. |
| R5 timeout/cancel | **FIXED with residual** (N8). | Q3a: cancel returns at **1.02 s**. Q3b: 30.06 s timeout. Q3c: a stuck READ ignores cancel for **30.06 s**. Q3d: LIST still blocked at 35 s (120 s/frame). |
| R6 system-uid confirmations | **FIXED with gaps** (N4, N5, N6). | Q7, §2. |
| R7 debuggable | **FIXED.** `devRelease` is non-debuggable. | aapt2 dump. |
| R8 uid-1000 picker | **FIXED by decision.** `sharedUserId` is in `src/dev/AndroidManifest.xml` only. | rg. |
| R9 daemon verify | **FIXED with residual** (N11): size+CRC32 at `configure`, atomic re-extract, old copies removed, stamp 0 refused. | read. |
| R10 owner/label of new nodes | **PARTIAL** (N9): dirs and symlinks inherit, **files do not**; user-storage paths are routed local (Q5). | `server.rs:525-545`. |
| R11 search backend | **FIXED.** `PaneFragment.kt` `Core.at(searchKind, root)`. | read. |
| R12 LIST drain | **FIXED.** | Old P3a: no hang. |
| R13 handshake retry | **FIXED.** Teardown on every handshake failure. | Old P3e: every call retries (the proof's printed note is stale). |
| R14 limits | **FIXED** (cap 256, typed Busy, truncated errors). Nit: MKDIR modes still optional (N14). | Old P4e/f/g. |
| R15 kind after recreate | **FIXED.** `PaneState.saveCurrent(currentKind(), …)`. | read. |
| R16 JobSources cost | **FIXED.** | Old P13: 18 ms for 19,000 selected (was 1,750 ms). |
| R17 stale visible | **FIXED.** `node.visible = visible` after `reOrder`. | read. |
| R18 same file via two mounts | **UNVERIFIED** (N12). | `server.rs:508-523` |
| R19 setuid bits | **FIXED.** Stripped in client and server when uid is not set. | read. |
| R20 caps | **FIXED.** No XATTR/SELINUX advertised. | read. |
| R21 su command line | **FIXED.** Charset check, `exec`, stderr captured. | read. |
| R22 leftover temps | **FIXED.** Drop removes; the next session removes `unfinished`. | Q1a: 0 temps left. |
| R23 idle shutdown | **OPEN.** `last_used` is never written. | Q6: `last_used() = None` after a call. |
| R24 comment | **FIXED.** | read. |
| R25 volatile | **FIXED.** | read. |

**Old proofs (`11_review_proofs/run.sh`), re-run:**
- P1a, P1b and P2: not reproduced.
- P3a: no hang.
- P3b still prints CONFIRMED. The author is right that this is the proof's fault:
  - it sets the cancel **after** its 4 s wait, and its 6 s window is shorter than the 30 s deadline;
  - measured properly (Q3a), cancel returns in 1.02 s.
- P3e: three clean handshake errors.
- P4: all limits hold. The "R14" captions printed by P4e and P3e are stale text.

**Is a 30 s / 120 s hang acceptable?** For a hung storage mount it is tolerable: nothing is lost, local
browsing is not affected, and root listings run on their own `rootIo` thread. Three things are not
acceptable as they stand:
- **Cancel does not reach a READ/WRITE chunk:** `RootRead`/`RootWrite` use their own never-cancelled token,
  `client.rs:1122-1124`, `:1199-1201` (Q3c).
- **The connection mutex is held for the whole wait.** Every other root call (UI listing, Properties,
  other jobs) queues for up to 30 s, or up to 120 s per LIST frame. On a mount that stays hung, each queued
  call respawns a daemon and hangs again (Q3a: the second caller waited 30.54 s).
- **Cancelling or timing out any request tears down the shared session**, so every other running root job
  fails (Q3e, N8).

## 2. R3 audit: every place that builds a location (Kotlin + JNI)

- **JNI:**
  - `decode_location` (`android/rust-jni/src/ctx.rs:137-163`) maps tag 2 to `RootSpec::Root`, the bytes to
    the path, and rejects unknown tags.
  - The factory builds one shared `RootBackend` (`ctx.rs:63-77`). `BLAZER_ROOTD_NO_SU` is only an
    environment variable of the app process.
- **Kotlin:**
  - `PaneLocation(kind, path, netSpec)` (`logic/PaneLocation.kt`) and its `toBridge()`.
  - `PaneFragment.currentLocation()` (`:1148`).
  - `JobSources.build` (tag per entry).
  - `Core.at(kind, path)`.
  - mkdir (`location.kind`), rename/delete (`JobSources`), copy/move (`dest.toBridge()` from the
    destination pane in both single- and dual-pane mode), Properties (`target.kind`), search
    (`searchKind`), listing (`node.kind`).
- **No path is paired with a kind from another pane.**
- **Residual N13:** inside `PaneFragment` the kind is still a per-**path** map (`dirs`, `openedRootKind`).
  After a root `/` session and then opening another source, both `/` rows render the same subtree, and a
  node keeps whatever kind it was listed with. The dialogs show `root:` per entry, so no job silently
  changes privilege. Only the row grouping misleads.

## 3. New findings, ranked

### N1 — DATA LOSS (CONFIRMED, Q3f): Cancel does not stop a root recursive delete.
- **Where:**
  - `strict.rs:526-582` (`remove_tree_strict` has no stop check);
  - `server.rs:302-333` (the `stop` flag only mutes progress frames);
  - `client.rs:342-358` (teardown: `child.kill()` fails with EPERM against a uid-0 child, and the wait
    gives up after 300 ms).
- **Scenario:** the user deletes a root folder and taps Cancel at once on seeing the wrong name.
  - The job reports "interrupted".
  - The orphaned daemon gets EOF only after the op finishes, so it deletes the whole tree.
- **Q3f output** (the daemon sits under a shell that does not `exec`, so SIGKILL hits the shell and not
  the daemon, the same effect as EPERM against uid 0): `40040 nodes; job returned Err("interrupted"); the
  job saw 2022 removals; 37540 nodes left when the job returned` → `0.3 s later … nodes left: 0 of 40040`.
- **Fix:**
  - in the daemon, read stdin on a separate thread and set an `AtomicBool` on EOF or on a new `OP_CANCEL`;
  - check it (and the write-failure `stop`) in every loop iteration of `remove_tree_strict`;
  - the same applies to LIST.

### N2 — PRIVILEGE (CONFIRMED, Q2c): root `chmod` follows a symlink swapped in at the final name.
- **Where:** `strict.rs:479-485`. `chmodat(&dirfd, name, mode, AtFlags::empty())` follows a final symlink.
  The `is_link` check at `:435` is a separate, earlier syscall.
- **How the copy reaches it:** `copy_metadata` calls `set_attrs(temp, mode)` in the **destination**
  folder.
- **The same class:**
  - `apply_inherit` opens the new node with `O_PATH` **without** `O_NOFOLLOW` (`strict.rs:335`) and then
    sets `security.selinux` on it. A swap can relabel any file with the parent folder's label (read, not
    run: SELinux relabel was not testable here).
  - The `selinux` branch of `set_attrs_strict` with `follow=true`.
- **Scenario:** a root copy into a folder that another uid can write (an app's data dir, `/data/local/tmp`).
  That writer swaps `.blazer-tmp-…` for `→ /data/system/packages.xml` or `→ /data/misc/wifi/…`. Root then
  chmods the target to the source's mode (for example 0644), or relabels it.
- **Q2c output:** `after 4 set_attrs calls on …/dest/.blazer-tmp-x: victim (outside, never named) mode is
  now 644`.
- **Fix:**
  - open the node `O_PATH|O_NOFOLLOW`, `fstat` it, refuse a symlink, then `chmod`/`setxattr` through
    `/proc/self/fd/N` (fs-local's `fd_path` pattern);
  - give `apply_inherit` `O_NOFOLLOW`, plus an inode check against the just-created node (for files: use
    the fd from `openat`).

### N3 — ROBUSTNESS / DENIAL (CONFIRMED, Q4 + Q6): read and write handles leak until every root open fails; nothing ever restarts the daemon.
- **Where:**
  - `RootRead::drop` / `RootWrite::drop` use `try_lock` and skip CLOSE when the connection is busy
    (`client.rs:1163`, `:1271`);
  - the cap is 256 (`server.rs:16`);
  - `last_used` is never written, so neither `ensure` (`client.rs:172`) nor `Registry::evict_idle` ever
    retires the daemon (R23 is still open).
- **Scenario:** a copy-out of many small files while the pane lists the root folder. After about 2,000
  files, every root open answers "busy: too many open handles" until the app is force-stopped.
- **Q4 output:** `after 2322 successful open/read/drop cycles, open #2322 failed: busy: busy: too many open
  handles; daemon fds: Some(259)`. An earlier run with 3,000 cycles reached 176 fds.
  `last_used() = None`.
- **Fix:**
  - queue the CLOSE in `Conn` (`pending_close: Vec<u32>` tagged with the generation) and flush it before
    the next request;
  - set `last_used` in `request`.

### N4 — UI / DATA LOSS: Move takes a source out of a system path with only the ordinary copy/move dialog.
- **Where:** `confirmTransfer` (`PaneActivity.kt:563-596`) checks only `hardBlocked(dest)`. The *sources*
  of a Move never go through `confirmDestructive` (`:467`). The doc comment at `:445` claims "move" is
  covered.
- **Scenario:** Move `root:/data/system/packages.xml` (or local uid-1000 `/data/system/…`) to `/sdcard`.
  One "Move 1 … from root:/data/system to /storage/…" dialog, then the source is deleted. That can bootloop
  the phone.
- **Fix:** for `move`, run `confirmDestructive(R.string.action_move, targets)` before `confirmTransfer`.

### N5 — UI: the second "system path" dialog misses ancestors, sibling trees and the app-dir aliases (CONFIRMED, Q7).
- **Where:** `PathDanger.hardBlocked` (`logic/PathDanger.kt:48-58`) tests only "path is under a listed
  prefix".
- **What gets one dialog instead of two:**
  - deleting **`/`, `/data`, `/data/user`, `/data/data`, `/mnt`** (each *contains* system trees);
  - `/data/system_ce`, `/data/system_de` (accounts DBs), `/data/misc_ce|_de`, `/data/vendor`,
    `/data/property`;
  - `/mnt/vendor/persist` (sensor/modem calibration), `/metadata`, `/system_ext`, `/odm`, `/vendor_dlkm`,
    `/linkerconfig`;
  - the app's own dir as `/data/data/dev.blazer.files` or `/data/user_de/0/dev.blazer.files` (only
    `/data/user/0/dev.blazer.files` matches).
- **All of these still get the strong first dialog.**
- Trailing slashes are handled. `//` and `.` never reach it (paths are canonical bytes; `goTo`
  canonicalises). Case does not matter on these filesystems.
- **Fix:**
  - also return true when any hard prefix starts with `p + "/"` (an ancestor of a system tree), or when
    `p == "/"`;
  - add the `_ce`/`_de`/vendor/persist/metadata entries;
  - match the app's dir under `/data/data`, `/data/user/<n>` and `/data/user_de/<n>`.

### N6 — UI: a symlink in the Termux home bypasses PathDanger (CONFIRMED, Q7 + Q8).
- **Where:** `PathDanger` is string-based. `/data/data/com.termux/files/home/...` is "user storage". The
  local backend follows symlinked folder components (`fs-local/src/fsutil.rs:118-125`, `open_dir_search`).
- **Scenario:** `~/sys → /data/system` exists (made by the user, an agent or a script). Deleting
  `~/sys/packages.xml` in the app gets the plain dialog, then uid 1000 deletes `/data/system/packages.xml`.
- **Output:**
  - Q7: `/data/data/com.termux/files/home/sys/packages.xml false false`.
  - Q8: `LocalBackend.remove(<home>/sys/packages.xml) -> Ok(()); <data-system>/packages.xml exists
    afterwards: false`.
- **Not root-specific:** the root backend routes these paths to the local backend too
  (`client.rs:133-144`, Q5).
- **Fix:** before the dialog, resolve the target's parent with `realpath` (one JNI call) and feed the
  canonical path to `PathDanger`.

### N7 — HANG / SIDE EFFECT (CONFIRMED, Q2f): `open_read` opens FIFOs and devices as root *before* refusing them.
- **Where:** `strict.rs:234-247`. A blocking `openat(O_RDONLY)`, then an `fstat` type check.
- **Effect:**
  - On a FIFO the daemon blocks until the 30 s deadline. Every other root call waits (Q2f: the second
    caller waited 29.5 s).
  - On the phone the uid-0 daemon then stays blocked in `open(2)` for good: it cannot be killed from the
    app.
  - A char device's open side effects (tty, watchdog-like drivers) happen as root before the refusal.
- **Q2f output:** `open_read(fifo) returned after 30.0 s: Err("timeout…")`.
- **Fix:** open `O_PATH|O_NOFOLLOW`, `fstat`, refuse anything that is not a regular file or directory,
  then reopen through `/proc/self/fd/N` with `O_RDONLY|O_NONBLOCK`. Do the same in `open_write_strict`,
  which has no type check at all.

### N8 — WRONG RESULT (CONFIRMED, Q3c/Q3e): one session for everything.
- Any cancel or timeout tears down the shared daemon, so every other running root job fails ("restarted").
- Handle I/O ignores the job's cancel for up to 30 s, while holding the mutex.
- **Q3e output:** job A cancelled → job B `write: the root daemon was restarted…`, then
  `finish: … not verified`.
- **Fail-safe:** no data is lost. The confusing part is that one Cancel fails other jobs.
- **Fix:**
  - pass the job's token into `RootRead`/`RootWrite` (store a clone of the `CancelToken`);
  - consider one daemon per job, or at least "abandon only my request" (drain its reply in the reader
    thread instead of tearing down).

### N9 — WRONG RESULT (read): files the daemon creates keep root:root (R10 is partial).
- **Where:** `strict::open_write_strict` computes `inherit` (`strict.rs:288-292`), but `op_open_write`
  drops it (`server.rs:525-545`). Only mkdir, symlink and `mkdir_beneath` apply it.
- **Effect:** a file root-copied into `/data/data/<app>/…` is root-owned, and the app cannot open it.
- **Fix:** `fchown` the new fd (and set the label through the fd) before returning the handle.

### N10 — LOW (CONFIRMED client-side, Q1b): the generation is stamped after the reply.
- **Where:** `open_read`/`open_write` take `generation` under a second lock (`client.rs:719-720`,
  `:742-743`; `open_read` even runs a `stat` in between). A restart by another thread in that gap stamps
  the old daemon's handle with the new generation.
- **Q1b output:** `200 tries: 16 reads were served by a NEWER daemon instance` (fake daemon that answers
  any id).
- **Why it is low:** the shipped daemon seeds handle ids from its pid (`server.rs:41-46`), so the stale id
  is refused. That is now the only guard.
- **Fix:** return the generation from `request()` together with the reply.

### N11 — LOW: the daemon is verified at configure time, not at exec time, and with CRC32.
- **Where:** `RootSupport.configure` (`RootSupport.kt:42-102`) runs before root *listings*
  (`PaneFragment.kt:575`). Respawns happen later, in jobs, after any teardown.
- **Exposure:**
  - any uid-1000 process (Termux and everything it runs) can replace `files/native/blazer-rootd-*` in
    between;
  - CRC32 is trivially forgeable, but an attacker in that window does not even need to forge it.
- **Not an escalation on this phone:** uid 1000 already has su.
- **It matters the day** the APatch grant is per-app.
- **Fix:**
  - embed the daemon's BLAKE3 in `libblazer_fs_core.so` at build time;
  - check it in `ensure()` right before each `su`;
  - or exec from a sealed memfd.

### N12 — LOW / UNVERIFIED: the R18 fix depends on the daemon's mount namespace.
- **Where:** `op_stat` substitutes the `/storage/emulated/0/…` key for `/data/media/0/…` (`server.rs:508-523`).
- **Mount namespace:** if su's mount namespace has no `/storage/emulated/0` (it is per-app on Android), the
  stat fails and nothing changes. Check on the phone with `su -c ls /storage/emulated/0`.
- **Possible side effect:** if the engine ever passes such a stat key to `remove_dir_checked`, the server
  compares it with the real ext4 key, and a folder Move from `/data/media/0` fails at the final rmdir. That
  is fail-safe. Not traced.

### N13 — LOW (read): both `/` rows still render one subtree after a source switch.
- **Where:** `openRoot` clears `openedRootKind`, so `rootOpen()` (`PaneFragment.kt:384-386`) is true for
  both `/` rows.
- **Labels and dialogs stay correct.**

### N14 — Nits
- `OP_MKDIR` / `OP_MKDIR_BENEATH` take the mode as optional (`server.rs:269`, `:449`; default 0777).
- `remove_tree` ignores the caller's `TreeErrorAction`, and every error arrives as `EntryUnreadable`
  (`client.rs:830-835`).
- Error texts repeat the path twice (`not-a-directory: X: not-a-directory: X`).
- `ensure()` spends up to 30 s per leftover temp on a hung mount (`client.rs:278-286`).
- `PROTOCOL_VERSION` is still 1 although ops `0x20`–`0x26` were added.
- Local routing is a byte prefix without a `/` boundary, so `/data/data/com.termux/files/homeX` routes
  local (Q5). That is the safe direction.

## 4. Answers to the specific questions

- **R2, `..`:** `BPath::parse` refuses `..` everywhere (Q2e). `//` and `.` are dropped. Routing cannot be
  tricked with `/storage/../data/system`.
- **R2, mount points** are crossed normally (Q2e: `/dev/shm` listed).
- **R2, magic links:** `/proc/self`, `/proc/<pid>/root/…` and `/proc/<pid>/cwd` are refused
  (not-a-directory / loop). `/proc/<pid>/fd` lists.
- **R2, TOCTOU walk → final op:** every final op is `*at` on the held parent fd and does not follow, except
  N2 (chmod, label).
- **R2, legit symlink components (`/sdcard`, `/data/user/0`, `/etc`, `/d`, `/bin`):**
  - Refused by the daemon: `not-a-directory: …/sdcard` (Q2e).
  - For `/sdcard`, `/storage`, `/mnt/user` and the Termux home this is fine, because those paths are routed
    to the local backend first.
  - `/sdcard` itself, `/storage` itself and `/mnt/pass_through` are **not** routed (Q5). As root they fail
    or go to the daemon. Fail-safe.
  - `root:/data/user/0/<pkg>`, `/etc`, `/d` and `/bin` fail with "not-a-directory". **That is OK**
    (fail-closed). The UI should map them to `/data/data/<pkg>`, `/system/etc` and so on.
- **Routing:**
  - Only the safe direction is possible: a root-kind path can become a uid-1000 local operation, never the
    reverse.
  - It cannot be used to dodge PathDanger, because PathDanger runs on the displayed path, not the backend.
  - N6 is a separate string-vs-symlink gap.
- **chown/label abuse:** the owner copied is the *parent directory's* owner, and only for nodes the daemon
  just created. Two ways to hand a file to another uid:
  - the parent's owner hard-links or renames a node into place between create and `chownat` (needs
    `protected_hardlinks` to be passable; low);
  - the label path, N2.
- **BLAKE3/size mismatch on finish:**
  - `finish` returns an error and `copy_file` then runs `remove_partial(temp)`, so the partial destination
    is removed;
  - a Move's source is deleted only after a successful copy, so the source is kept (Q1a: 16 clean
    failures, 0 temps left);
  - the hash covers the bytes the daemon *received*, not a re-read from disk.
- **Deadline/abandon temp files:** removed through `unfinished` on the next session (Q1a). On a mount that
  stays hung they stay until a session can reach it.
- **CRC32:** see N11. Since only uid-1000 processes can write that folder, and uid 1000 already has su
  here, it is not a hole today.

## 5. Not checked

- **Nothing ran on the phone.** These are reasoned, not observed:
  - APatch su's process model (direct child uid 0, hence EPERM on kill: the basis of N1 and N7 on the
    device);
  - SELinux labels;
  - the mount namespace for N12.
- **N2's SELinux relabel variant** was read, not run. The chmod variant was run.
- **Kotlin UI:** read only (no Robolectric/device run). The flows were N4, N5, N13 and the R3 audit.
  `PaneActivity.kt`/`PaneFragment.kt` changed during the review (network places), and those additions
  (`KIND_NET`, SFTP) were not reviewed.
- **The engine's own walks** (`fs-jobs`) were exercised only through `copy_node`/`move_node`/`remove_tree`,
  not end to end over JNI with several workers.
- **`devRelease` APK:** inspected, not rebuilt. It predates the 01:09 Kotlin edits.
- **Not reviewed again:** the `system` flavor, `fs-net`, `fs-archive`, `fs-sort`, and the old F19/F21.

## Proof index (`study/12_review_proofs/run.sh`)

- **Q1** `q1_restart`:
  - Q1a: R1, 40 real SIGKILLs mid-move with a UI loop and a second job;
  - Q1b: N10.
- **Q2** `q2_strict`:
  - Q2a/b: R2 under live swaps;
  - Q2c: N2;
  - Q2d: symlinked parents;
  - Q2e: traversal edges;
  - Q2f: N7.
- **Q3** `q3_cancel`:
  - Q3a–d: R5 with the production deadlines;
  - Q3e: N8;
  - Q3f: N1.
- **Q4–Q8** `q4_handles_routing`:
  - Q4: N3 leak;
  - Q5: routing table;
  - Q6: R23;
  - Q8: N6 local symlink follow.
- **Q7** `java/Q7_PathDanger.java`: N5, N6 on the compiled class.
- `rootd.rs` is the shipped `android/rust-jni/src/bin/blazer_rootd.rs`, verbatim. `fake12.rs` is the
  hang/die daemon.
