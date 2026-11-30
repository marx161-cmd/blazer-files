# 11 — Review: root backend (`fs-root`, tag 2, `RootSupport`), sharedUserId=system, fix round 2

Date: 2026-11-27. Reviewer: Claude (Opus). Host: comrade. Tree: `/home/comrade/builds/android/blazer-documentsui/`.
Nothing under `rust/` or `android/` was changed. Proofs: `study/11_review_proofs/run.sh [workdir]` (all
proofs run as the normal user over pipes; no su, no phone, no adb).

Builds and tests run for this review (all green):
- `cd rust && nice -n 15 cargo test -p fs-root`: 9/9 pass.
- `cd android/rust-jni && BLAZER_WRITE_FIXTURES= nice -n 15 cargo test`: all pass.
- `cd android && ./gradlew :app:assembleDevDebug :app:testDevDebugUnitTest`: BUILD SUCCESSFUL.
  Both APKs contain `lib/arm64-v8a/libblazer_rootd.so` (stored, 446,976 bytes, aarch64 PIE). The dev
  APK has `sharedUserId="android.uid.system"`, `debuggable=true`, `extractNativeLibs=false`. It is signed
  with `CN=marx, OU=termarx`, cert SHA-256 `ce89479e2858b65aa2131836ab4c2d16aa09284f2b40fb002620ad1aec91b124`.

The green tests do not cover what is below. Every finding marked CONFIRMED was reproduced by a proof
program that drives the real `RootBackend` and the real daemon code.

---

## Verdict

**Yes, with named precautions.** The non-root parts and root *browsing* can go on the phone now. Root
**writes** cannot be trusted yet.

The precautions (they are also the first-run checklist, §6):
1. Use the root rows only to **browse, view properties and copy OUT** (root → local) in **dual-pane mode**.
   Until R1, R2 and R3 are fixed, do not use root locations for **Move**, **Delete of a folder**, or
   **copy/move INTO** a root location. Do not run two root actions at once, and do not browse a root folder
   while a root job runs.
2. Treat the **local "Device root" (`/`)** as dangerous too (R6). As uid 1000 it can delete
   `/data/system` with only the ordinary confirmation dialog.
3. Uninstall the old `dev.blazer.files` build before installing this one. The shared user id changed, so
   an update install is refused.

If relying on remembering rule 1 is not acceptable, the answer is **no until R1, R2 and R3 are fixed**.
Those three are the blockers. Each fix is small (§5).

## Counts

| Class | New findings |
|---|---|
| Data loss | 3 (R1 CONFIRMED, R2 CONFIRMED, R18 read) |
| Privilege / security | 5 (R3, R6, R7, R8, R9) |
| Crash / hang / ANR | 4 (R4, R5 CONFIRMED, R12 CONFIRMED, R16 CONFIRMED) |
| Wrong result | 5 (R10, R11, R13 CONFIRMED, R15, R17) |
| Robustness | 1 (R14 CONFIRMED) |
| Nits | 7 (R19–R25) |

Fix round 2 (F1–F23): **16 fixed**, **3 fixed with a residual** (F4, F5, F6), **1 partial with a
regression** (F12 → R16), **1 open** (F18), **2 not checked** (F19, F21). Details in §4.

---

## 1. Root path, end to end

### What holds (checked, no finding)
- **Framing.** The length is checked before anything is allocated (`proto.rs:83-93`). Proof P4:
  - a length of 4 or of `MAX_FRAME+1` makes the daemon exit with status 2;
  - a truncated frame followed by EOF gives a clean exit 0.
- **Field parsing.** `Body` never reads out of bounds. `..`, relative paths and NUL are refused by
  `BPath::parse` before any syscall (P4d, typed errors, the connection stays up).
- **Ordering.** An op before HELLO and an unknown op both get a typed error.
- **No command injection.** No daemon input reaches a shell or exec. The ops are a fixed set of file
  calls.
- **Partial WRITE when the child dies.** If the daemon dies halfway through a WRITE reply, `write_all`
  and `finish` both return an error (P3c). On their own, a partial file is never reported as success.
  The exception is R1.
- **Restart.** There is no automatic retry. A dead child makes the current call fail with
  `Disconnected`, and the **next** call by anyone respawns it. A non-idempotent op is therefore never
  repeated by the client. If a reply is lost after the daemon completed a rename, the job reports an
  error, and a user "Retry" then gets NotFound. That is the safe direction.
- **Symlinks in single-node ops.** remove, rename, open_write and set_attrs go through `LocalBackend`
  inside the daemon. These have the same final-component guarantees as the non-root path (`O_NOFOLLOW`,
  `unlinkat` without following).
- **Spawn.** `su -c <path>` passes one argv. The path is `filesDir/native/blazer-rootd-<digits>`, so no
  shell metacharacter can occur today (R21 is about hardening). The spawn runs off the main thread
  (`Core.io`, job workers). There is no UI-thread wait on su.
- **uid 1000 already has su on this phone.** Termux runs as uid 1000 and `sudo` works there (memory
  `reference_termux_sudo`). APatch therefore already lets uid 1000 su, and no prompt is expected. It also
  means granting this app root adds nothing that uid-1000 code (Termux, system_server, Settings) does
  not already have.

### R1 — DATA LOSS (CONFIRMED, P1): a daemon restart reuses handle ids. A Move reports success with a truncated destination and deletes the source. A stale read handle reads another file.
- **Where:**
  - the server numbers handles from 1 in each process (`server.rs:28`, `:72-76`);
  - `RootRead`/`RootWrite` keep only the bare id and the shared connection (`client.rs:507-512`,
    `:552-555`), and send it with `raw_request` with no notion of which daemon generation issued it
    (`:515-530`, `:557-588`);
  - any other caller's `request()` respawns the child (`client.rs:158-163` → `ensure` `:116-126`).
- **Scenario:** job A moves a 3 MiB file local → root. The daemon dies after chunk 1. The trigger can be a
  crash, the low-memory killer, or root revoked in APatch. Then any other user of the same `RootBackend`
  makes a call: a second job (the engine has several workers), the pane listing a root folder, or
  Properties. That call starts daemon #2, opens a write handle, and gets id 1. A's next chunks, its
  `sync` and its `finish` all go to id 1 of daemon #2. In P1 this was the other job's file:
  - `finish` succeeds;
  - `rename(tempA → photo.raw)` publishes the 1 MiB that daemon #1 had written;
  - `move_node` deletes the source.
- **Proof P1a output:**
  `move_node returned: Ok(...)`, `source: MISSING`, `destination: 1048576 bytes` (of 3,145,728),
  `other job's file: 2097152 bytes`.
- **P1b:** a read handle opened on `public.txt` before the restart returns `"PRIVATE KEY MATERIAL\n"`
  from `secret.key` after it. For a copy, that means wrong content written and reported as done.
- **The same class:** `RootWrite::drop` / `RootRead::drop` send `CLOSE_*` with the stale id
  (`client.rs:590-608`), which closes *another* caller's handle in the new daemon.
- **Fix:**
  - add a `generation: u64` to `ChildState`, bumped by every spawn;
  - store it in `RootRead`/`RootWrite` at open;
  - in their methods, fail with `Disconnected` (and send nothing) when `st.generation` differs, or when
    the child is gone;
  - on the server, start handle ids at a random 64-bit value, or keep the u32 but make it unique per
    daemon instance (pid + counter), as defence in depth.

### R2 — DATA LOSS / PRIVILEGE (CONFIRMED, P2): a recursive delete through root follows a symlink swapped in mid-walk, and deletes outside the tree as uid 0.
- **Where:** `RootBackend` does not override `remove_tree`, `remove_dir_checked` or `write_beneath`. The
  Delete job (`engine.rs:1466`, `:1775`) therefore runs the trait's path-walking default
  (`fs-backend/src/traits.rs:460-530`):
  - `stat(nofollow)` → `list(path)` → `stat`/`remove(path/child)`;
  - every call re-resolves the full path in the daemon, as root.
  - The trait's own doc comment names this "CVE-2022-21658 class" and says only `LocalBackend` is immune.
    The local backend has a regression test for exactly this swap (`fs-local/src/tests.rs:830`).
- **Scenario:** you delete `/data/data/<some app>/cache` (or something under `/data/local/tmp`) as root.
  Anyone who can write inside that tree (that app, the shell user) renames `cache` away and drops in a
  symlink `cache → /data/system` (or `/data/media/0/DCIM`) between the walk's stat and list. The daemon
  lists the target and unlinks its children.
- **P2 output:** `outside before: [packages.xml, precious-1.jpg, precious-2.jpg]`, `remove_tree -> Ok(())`,
  `outside after: []`. The errors (`not-a-directory`, `not-empty`) arrive only afterwards.
- **The same pattern elsewhere:**
  - `transfer_tree` walks a **root source** by path (`engine.rs:787`). A swapped component makes root
    *read* attacker-chosen directories into the destination, for example `/data/system/*` into `/sdcard`.
  - The move's `remove_dir_checked` falls back to a plain remove.
- **Fix:** do recursive ops inside the daemon, so fs-local's fd-based walk applies:
  - an `OP_REMOVE_TREE` that runs `LocalBackend::remove_tree` server-side and streams progress and error
    frames;
  - forward `remove_dir_checked(expected key)` and `write_beneath` as ops;
  - for copies out of root, at least compare the (dev, ino) of each directory between `stat` and `list`.

### R4 — HANG (read, kernel rule): with a uid-0 child, `ChildState::kill` deadlocks on every protocol-error path.
- **Where:** `client.rs:259-267`: `child.kill()`, then `child.wait()`, and only **then** `stdin = None`.
- **Why it hangs:**
  - Under APatch the process the app spawned (`su`, which becomes `sh -c <path>`) **is** uid 0.
  - Signalling it from uid 1000 fails with EPERM (kill(2): the sender's uid must match the target's real
    or saved uid), and the error is ignored (`let _`).
  - `wait()` then blocks until the daemon exits. The daemon waits for the next frame on a stdin that is
    still open, because it is closed only after `wait()`.
  - The result is a permanent deadlock that holds the connection mutex.
- **Triggers:** every `st.kill()` with a live daemon:
  - a wrong reply id (P3d shows the path; as the same user, kill works);
  - a short reply;
  - a bad LIST frame;
  - a LIST drain error;
  - a version mismatch in `ensure` (`:132`, `:141`).
- **Effect:** every root call, the job thread and both `blazer-io` threads that touch root block forever.
  Cancel does nothing, and only a force-stop recovers. No data is lost.
- **Not run as root.** First-run check §6.7 confirms the uid of the direct child.
- **Fix:** drop `stdin`/`stdout` **first** (the daemon sees EOF and exits), then `wait` with a timeout
  (`try_wait` loop). Also spawn with `su -c "exec <path>"` so that no shell sits in between.

### R5 — HANG (CONFIRMED, P3b): no timeout, and cancel cannot reach a request in flight. Every other root call queues behind it.
- **Where:** `cx.check()` runs only before a request (`client.rs:158-160`). `read_frame` blocks without
  limit while holding the mutex (`:217-223`, `:348-355`).
- **Scenario:** the daemon is stuck in a syscall on a hung FUSE or storage mount (this phone has a
  recorded FUSE abort hang, memory `reference_pixel_storage_fuse_deadlock`). The job's Cancel button does
  nothing. The next root listing takes a `blazer-io` thread and blocks on the mutex. The pool has 2
  threads (`Core.kt:24`), so two root listings stall **all** listings, local ones included.
- **P3b:** the first call had not returned after 6 s, although cancel was set; a second caller was also
  blocked.
- **Fix:**
  - a reader thread per connection with a deadline per request (`OpCtx::with_deadline` exists);
  - on timeout or cancel, tear the connection down as in R4's fix;
  - run root listings on their own executor, not the shared 2-thread pool.

### R12 — HANG (CONFIRMED, P3a): the LIST drain after an early stop treats an error frame as "more".
- **Where:** `client.rs:381-398`. After the sink breaks, the drain reads `f[5]` as the `more` byte without
  checking `r_op`.
  - For an error frame, `f[5]` is the low byte of the error code, which is non-zero, so the loop waits for
    a frame that never comes, holding the mutex.
  - The JNI listing breaks at 20,000 entries (`ctx.rs:25`, `listing.rs:32-34`).
- **Trigger:** a >20,000-entry directory whose `getdents` fails after the first batch. That is rare.
- **Fix:** in the drain, check `r_id` and `r_op == OP_ERROR`.

### R13 — WRONG RESULT (CONFIRMED, P3e): a HELLO answered with an error leaves the child alive, and the handshake is never retried.
- **Where:** `raw_request(...)?` at `client.rs:130` returns early without `kill`. After that, `ensure`
  sees `process.is_some()` and skips HELLO (`:116-118`).
- **Effect:** every later call fails until the app restarts. This is reached on a stale daemon (R9).
- **Fix:** kill (R4-style) on any handshake failure; track `hello_done`.

### R14 — ROBUSTNESS (CONFIRMED, P4e-g): daemon-side limits and defaults.
- **No limit on the handle tables** (`server.rs:160-161`, `:195-196`): 5,000 OPEN_READ calls without a
  CLOSE gave 5,000 fds (P4f). A client leak (R1's stale CLOSE, or a poisoned lock skipping `Drop`'s CLOSE,
  `client.rs:594`, `:604`) accumulates root fds until EMFILE. Cap the tables at about 256 and return
  `Busy`.
- **Missing trailing flags default to the permissive value:** a RENAME without its `no_replace` byte
  **replaces** the target (`server.rs:258`, P4e: `b now = "new"`). REMOVE, STAT and SETATTRS do the same.
  The real client always sends the flags, so this matters only for a corrupt frame. Make every field
  mandatory and return a Protocol error.
- **An oversized error reply kills the daemon silently.** An error reply echoes the path twice (message +
  blob, `proto.rs:415-420`). For a path of about 5 MiB the reply exceeds `MAX_FRAME`, `write_frame`
  fails, and the daemon exits with 0 (P4g). Truncate messages and paths in errors to about 4 KiB.

### R9 — SECURITY-LOW / ROBUSTNESS: `RootSupport` never re-verifies the daemon file, writes it non-atomically, and keeps old copies.
- **Where:** `RootSupport.kt:39-48`.
  - If `blazer-rootd-<lastUpdateTime>` exists and is non-empty it is used as is. There is no CRC or size
    check against the APK entry, and it is never overwritten.
  - The copy writes straight to the final name (`:68`). An app killed mid-copy leaves a truncated binary
    that is "configured" forever, and root stays broken until the next app update.
  - Old `blazer-rootd-*` files are never deleted.
  - A failed `getPackageInfo` gives stamp 0 (`:34-36`), and then one file is reused across builds. With
    the same `PROTOCOL_VERSION` the old daemon is accepted.
- **Who can replace it:** any uid-1000 process. That includes Termux and everything run inside it (pip,
  npm, on-device agents). The file is then run as root on the next root action. On this phone uid 1000
  can already su, so this is not an escalation today. It becomes one the day uid 1000 loses its APatch
  grant while the app keeps one.
- **Fix:**
  - copy to `*.tmp`, fsync, and `rename`;
  - on each `configure`, compare size and `ZipEntry.crc` (cheap) with the file, and re-extract on mismatch;
  - delete other `blazer-rootd-*` files;
  - refuse stamp 0.

### R10 — WRONG RESULT: files the daemon creates are owned root:root, with mode from the source under umask 077, inside user-owned directories.
- **Where:** `copy_metadata` decides on chown from `effective_uid()` of the **app** (1000), not the daemon
  (`fs-backend/src/transfer.rs:565-570`). Root destinations therefore never get an owner. `mkdir` uses
  `source mode | 0700`, owned by root.
- **Scenario:** copy or move from a root source into the Termux home through a root destination (R3 does
  this by accident). The files are root-owned, possibly 0600, so Termux cannot open them. The new
  directories are root-owned, so Termux cannot create or delete anything inside them, and `rm -rf` fails
  without sudo.
- **SELinux:** objects are created by the su domain at level `s0`. In app data directories this may differ
  from the owner app's categories. Check with `ls -lZ` (§6.10).
- **Fix:** after creating a node under a directory not owned by uid 0, `fchown` it to the parent
  directory's uid/gid. Alternatively, refuse root destinations outside a small allowlist (`/data/adb`,
  `/data/local/tmp`, `/system`-like paths) unless confirmed explicitly.

### R18 — DATA LOSS (read, needs a user "Replace"): one file reached by two backends through different mounts is not recognised as itself.
- **Mechanism:** `self_target` compares (dev, ino) across backends (`transfer.rs:190-241`). This is
  correct for the same mount. `root:/data/media/0/DCIM/a.jpg` and `local:/storage/emulated/0/DCIM/a.jpg`
  are the same file, but one goes through ext4 and the other through FUSE, so the devices differ.
- **Scenario:**
  - Move the root one into the local `DCIM`.
  - The engine asks "a.jpg exists"; the user answers Replace.
  - The copy is renamed over `a.jpg`, which is the source inode's name.
  - `src.remove(/data/media/0/DCIM/a.jpg)` then deletes the only copy.
- **Fix:** before a cross-backend move, compare the **canonical lower path**, or refuse moves whose source
  is under `/data/media` while the destination is under `/storage/emulated`. More simply, warn in the UI
  when a root path is under `/data/media`.

---

## 2. UI rules for root rows

- **Delete:** confirmed with every full path marked `root:` whenever any target has kind 2
  (`PaneActivity.kt:394-403`). Good.
- **Rename and New folder on root:** no extra confirmation. Rename uses NOREPLACE in the engine, so it is
  acceptable.
- **Picker:** never shows root rows. `PickActivity` calls `hideRootRows()` (`PickActivity.kt:151`,
  `PaneFragment.kt:1101-1107`), new nodes default to kind 0 because `openedRootKind` is empty, and results
  are limited to primary-volume ExternalStorageProvider URIs. Holds.
- **`JobSources` guard (fix round 2):** accepts only kinds 0 and 2, refuses `/__host/`, and checks the
  name, type and visibility against the **current** `dirs[parent].model`. The guard does **not** check that
  the kind is still the kind of the folder; the kind comes from the row's `DirNode` (`kindOfSelection`,
  `PaneFragment.kt:650-651`). Two places pick the backend by some other rule:

### R3 — PRIVILEGE / WRONG BACKEND (read, exact lines): single-pane Copy/Move takes the destination's kind from the SOURCE pane.
- **Where:**
  - `enterDestination` flips `activePane` to the destination pane (`PaneActivity.kt:493`).
  - "Use this folder" takes `dest = activeFragment().currentPath()` (`:513`).
  - `startTransfer` then builds the target with `destKind = otherFragment().currentKind()` (`:566`). That
    is the **source** pane's kind, because the destination is now the active pane.
  - The destination bar shows the right kind (`:501`, from the active pane), so the label and the job
    disagree.
- **Scenarios:** single pane is the phone's normal mode.
  - (a) Copy from `Root (uid 0)` into Internal storage or the **Termux home**. The bar shows a plain path,
    but the job runs **as root** and creates root-owned files there (R10).
  - (b) Copy local files into `root:/data/adb/...`. The job runs as uid 1000 and fails with EACCES, or
    succeeds where uid 1000 may write (e.g. `/data/system`).
  - Dual-pane is consistent: dest and destKind both come from `otherFragment()` (`:308`, `:551`, `:566`).
- **Fix:** pass the destination pane into `startTransfer` and take `Core.at(destPane.currentKind(), dest)`
  from it. Better still, carry (kind, path) as one value from the pane that shows it.

### R11 — WRONG RESULT: a search started in a root folder runs on the LOCAL backend, and its hits are then acted on as root.
- **Where:** `startSearch` always passes `Core.local(root)` (`PaneFragment.kt:1004`), while
  `searchKind = currentKind()` (`:992`) and hits get kind `searchKind` (`:650-651`).
- **Effect:** the search runs as uid 1000, so it misses everything uid 1000 cannot read. Delete/Copy on the
  hits it does find runs as root. It is the same path, so the same file, but the two backends disagree.
- **Fix:** `Core.at(searchKind, root)`.

### R15 — WRONG RESULT (safe direction): a root pane comes back as a local pane after a recreate.
- **Where:** `openedRootKind` is not saved (`PaneFragment.kt:265` saves only `currentDir`), and
  `kindOf()` defaults to 0.
- **Effect:** after a theme change, dark mode or a process death, a pane at `/data/adb` lists it as uid
  1000. The `root:` label is gone, and actions run as uid 1000. This is less privilege, not more, but it is
  confusing.
- **Fix:** save the kind with the bytes.

### Note: one path, two root rows
"Device root" (local `/`) and "Root (uid 0)" share the path `/`. `expanded`/`dirs` are keyed by path only,
so opening one shows the same subtree under **both** rows (`rebuildRows`, `PaneFragment.kt:345-357`). The
backend is consistent with `dirs[...]` (kind 2 after opening the root row), and the path bar says `root:`.
Only the labels mislead. After `openRoot` of another source, `openedRootKind` is cleared (`:309-310`),
while the old `/` subtree stays expanded. Folders expanded there afterwards get kind 0. That is the safe
direction, but a uid-1000 node then sits under the "Root (uid 0)" row. **Fix:** key `expanded`/`dirs` by
(kind, path), or collapse the other `/` row on open.

---

## 3. System-uid consequences

### R6 — PRIVILEGE: the local backend is already a system-uid file manager, but only kind 2 gets the strong confirmation.
- **What uid 1000 can do:** with `sharedUserId=android.uid.system` the app process is uid 1000, the uid of
  system_server. Through **"Device root" (local)** it can read and delete:
  - `/data/system` (`packages.xml`, `users/`, `accounts`);
  - `/data/misc/wifi` (stored Wi-Fi keys);
  - settings databases;
  - and more, without any root.
- **The gap:** the Delete dialog for kind 0 is the ordinary one (`PaneActivity.kt:405-433`). Deleting
  `/data/system/packages.xml` this way can bootloop the phone.
- **Also:** the comment in `localSources()` ("under the system UID [Termux home] is not readable",
  `PaneFragment.kt:275-277`) is wrong on this phone, where Termux is uid 1000 too.
- **Fix:**
  - apply the root-grade confirmation (full paths, separate step) to any local target outside
    `/storage/` and the Termux home;
  - or hide "Device root" from the dev flavor;
  - or show it read-only.

### R7 — SECURITY-LOW: the dev build is `debuggable=true` at uid 1000.
- **Risk:** any adb shell can attach JDWP (`am attach-agent`, or `am start -D` + jdb) and run code as uid
  1000. On this phone uid 1000 can su. ADB over TCP is on, at `100.69.13.12:5555` (tailnet only).
- **Mitigation:** adb is already trusted on this phone, so this is a "know it" item. For the daily phone,
  prefer a non-debuggable build: a release build type for `dev`, or `isDebuggable = false` on debug.

### R8 — WRONG RESULT (`system` flavor only; from AOSP source, not run): a uid-1000 picker cannot grant URIs.
- **Where:** `UriGrantsManagerService.checkGrantUriPermissionUnlocked` refuses grants whose **source** is
  SYSTEM_UID or ROOT_UID ("For security reasons, the system cannot issue a Uri permission grant…"), except
  two Settings authorities.
- **Effect:** `PickActivity`'s `setResult` with `FLAG_GRANT_*` (`PickActivity.kt:256-263`, `:295-303`,
  `:366-374`) gives every caller a URI it cannot open. The picker contract (`study/04_picker_contract.md`)
  cannot be met at uid 1000.
- **Installation:** the `system` flavor (package `com.android.documentsui`) also cannot be installed as an
  update over the stock DocumentsUI, because the shared user changes. It needs ROM integration, and even
  then R8 applies.
- **Decision needed:** the `system` face and sharedUserId=system are incompatible. Keep the system face on
  its own uid, and keep sharedUserId only for `dev`.
- **Verify:** on the device with logcat (§6.11) before building more on it.

### Manifest surface (dev flavor), checked
- **Exported:**
  - `PaneActivity` (launcher; it reads no extras that pick paths or actions);
  - androidx `ProfileInstallReceiver` (guarded by `android.permission.DUMP`).
- **Not exported:**
  - `TransferService`;
  - `TransferCancelReceiver` (explicit, immutable PendingIntents);
  - `FileProvider` (paths limited to the primary volume, unused);
  - androidx startup.
- **Conclusion:** no other app can make the dev build act through intents.
- **`system` flavor:** exports the picker, Files, VIEW_DOWNLOADS and ScopedAccess. Inputs are limited to
  primary-volume doc ids (`LocalDoc.pathFromDocumentId`, `FilesActivity.pathOf`) and MIME/extras for
  filtering. No path from an extra reaches a job.

---

## 4. Fix round 2 — status per F-id (checked in code)

- **F1 fixed.**
  - Search uses a `NativeHandle` (`NativeHandle.kt`), and every call goes through `use{}` under the same
    lock as `close()` (`PaneFragment.kt:1028-1040`).
  - `close` is idempotent, and the poll callback closes only its own handle (`:1064-1078`).
  - Rust: `blazer_search_free` is `searches().take(id)` (`abi.rs` search section, `handles.rs`). A second
    free is a typed error, and ids are never reused.
- **F2 fixed.** `pollWatches` polls through `handle.use` (`PaneFragment.kt:801-807`). `stopWatch` and the
  ended path close through the same lock (`:780-786`, `:818-819`). `nativeWatchStop` = `blazer_watch_free`
  = `take`.
- **F3 fixed (read, `system` only).** `HostNames.sanitiseOne` replaces `/`, NUL and controls, fills empty
  names, and de-duplicates (`HostNames.kt:13-30`, used at `HostSource.kt:96`).
- **F4 fixed in effect.**
  - `rebuildRows` prunes to the visible names (`PaneFragment.kt:361-369`, `Selection.retainVisible`).
  - The selection is cleared on root collapse, `up()` at a root, and `startSearch`.
  - `JobSources.build` refuses a name that is not in the current visible order (`JobSources.kt:52-54`).
  - Residual R17.
- **F5 fixed.** Saved as bytes (`PaneFragment.kt:265`, `PaneState`), restored with `restoreCurrent`
  (`:155`). Residual R15 (the kind is not saved).
- **F6 fixed for dual-pane.** `confirmTransfer` shows the count, the source folder(s) and the exact
  destination with `root:` (`PaneActivity.kt:528-553`). Residuals:
  - the *source* is not marked `root:` in that dialog;
  - single-pane has the new R3.
- **F7 fixed.** `SearchHitRow` splits the relative name once (`TreeModel.kt:42-58`), and `Row.ofHit` uses
  `hit.parentPath`/`hit.nameBytes` for both display and selection.
- **F8 fixed.** On a non-finishing destroy the dialog listeners are removed before `dismiss()`, so nothing
  is answered (`PaneActivity.kt:166-172`). Only finishing answers Cancel.
- **F9 claimed fixed (read, not run).** `HostSource` keeps `childCache`/`pathCache` for listed children.
- **F10 fixed.**
  - `isPicker()` returns early in Copy, Rename and Delete;
  - the picker row menu offers only Properties (`PaneFragment.kt:619-629`);
  - nit: `onNewFolderRequested` has no `isPicker()` check.
- **F11 fixed.** `canonicalize`/`canonicalizeBytes` collapse empty segments (`PathRules.kt:16-28`).
- **F12 partial, with a regression (R16).** `revalidate` is O(selected), using the cached
  `visibleNameSet`. But see R16.
- **F13 fixed (read).** `StableIdMap` keeps ids across `invalidate` (`HostRegistry.kt:37-44`).
- **F14 fixed.** A null resort → `ensureDir(force)` (`PaneFragment.kt:860-863`, `:874`).
- **F15 fixed.** `pruneDirs` keeps 48 dirs and releases their listings and watches (`PaneFragment.kt:394-411`).
- **F16 fixed.** `onTimeout` cancels the jobs and calls `stopSelfResult` (`TransferService.kt:60-64`).
- **F17 fixed.** The guard uses the current model by name, type and visibility, refuses kinds other than
  0/2, and refuses `/__host/` (`JobSources.kt:25-63`). Limits:
  - search hits pass on structure alone (no model);
  - the kind is not cross-checked (R3, R11).
- **F18 open (nit).** `count = job_ids().len()` is still taken separately from `snapshot_all`
  (`abi.rs:748-752`).
- **F19 not checked.**
- **F20 fixed.** An unedited Rename sends `target.nameBytes` (`PaneActivity.kt:365-369`).
- **F21 not checked.**
- **F22 fixed.** `reloadPending`/`reloadThen` (`PaneFragment.kt:415-419`).
- **F23 fixed.** The Delete dialog groups by folder (`PaneActivity.kt:415-427`).

### New defects in the rewritten selection and handle code

#### R16 — ANR (CONFIRMED, P13): `JobSources.build` is O(selected × entries) on the main thread.
- **Where:** `JobSources.kt:43` calls `ListingModel.findEntry` per entry, a linear scan that copies every
  name (`ListingModel.kt:191-196`). It runs from the Delete/Copy/Move confirmation on the main thread
  (`PaneFragment.kt:913-916`).
- **P13 (19,000 files, desktop JVM):** select-all → build took **1,750 ms**; 5,000 selected → 200 ms. A
  phone is several times slower, so select-all + Delete in a camera folder risks an ANR.
- **Fix:** look the name up in a per-model `HashMap<BytesKey, Int>`, built once like `visibleNameSet`.

#### R17 — WRONG RESULT (refusal, fail-safe): `node.visible` goes stale after a sort or show-hidden toggle.
- **Where:** `restartSort` applies `node.model?.reOrder(order)` (`PaneFragment.kt:868`) but keeps the old
  `node.visible`. `rebuildRows` prunes with the stale set.
- **Effect:** after hidden-off, a ticked `.secret` stays ticked and counted. `JobSources.build` recomputes
  visibility and refuses the whole Delete with "… is not shown any more". This is safe but confusing.
- **Fix:** set `node.visible = node.model?.visibleNameSet()` after `reOrder`.

#### Handle table and NativeHandle code: no other defect found
- ids are monotonic and never reused;
- `close()` swallows release errors;
- the `contexts()` table keys by id, so a stale ctx gives "context is closed".

---

## 5. Fix list in priority order

1. **R1:** a connection generation in `RootRead`/`RootWrite`, and unique handle ids per daemon. *(blocker)*
2. **R2:** recursive ops in the daemon (`OP_REMOVE_TREE`, `remove_dir_checked`, `write_beneath` as ops).
   *(blocker for root delete and move)*
3. **R3:** take the destination kind from the destination pane (one line at `PaneActivity.kt:566`, plus
   passing the pane). *(blocker for single-pane root copy and move)*
4. **R4 + R5 + R12 + R13:** tear down by closing the pipes first; per-request deadline and cancel; check
   the drain's op and id; a handshake state.
5. **R6:** root-grade confirmation for local system paths. **R16:** hash lookup in `build`.
6. **R9, R10, R11, R15, R17, R18:** listed above.
7. **R8:** decide the `system` flavor's uid before building more on it.

## Nits (R19–R25)
- **R19** `copy_metadata` keeps setuid/setgid (`mode & 0o7777`, `transfer.rs`) on files root creates.
  `/data` is nosuid on Android, so this is not exploitable there, but strip it as `cp` does when the owner
  is not preserved.
- **R20** `RootBackend::caps` advertises `XATTR`, `SELINUX` and `OWNERSHIP` (`client.rs:295-316`), but
  `list_xattrs`/`get_xattr`/`symlink`/`hard_link`/`sync_dir`/`watch` are trait defaults. Symlinks inside a
  tree copied *into* root fail as NotSupported; xattrs are silently dropped.
- **R21** `su -c <path>` relies on the path's character set. Validate `[A-Za-z0-9._/-]` in Rust before
  spawning and use `exec`. `stderr(Stdio::null())` throws away the only diagnostics: capture the last few
  KiB into the error.
- **R22** If the app dies mid-copy, the daemon's EOF path drops the write handles without unlinking, so
  root-owned `.blazer-tmp-*` files stay in destination folders.
- **R23** No idle shutdown: `evict_idle` is never called, so the root daemon lives as long as the app
  process. A crash-looping daemon is re-spawned (one su each time) on every call.
- **R24** `android/rust-jni/src/bin/blazer_rootd.rs:1-3` says the shipped binary is fs-root's. Gradle ships
  this one (`build.gradle.kts:65-74`). The code is identical; the comment is wrong. This copy also drops
  the error text.
- **R25** `RootSupport.isConfigured()` reads non-volatile fields from the main thread
  (`PaneFragment.kt:1123`).

---

## 6. First-run checklist (dev flavor, phone)

1. Uninstall the old `dev.blazer.files` first (its uid differs). Only the app's preferences are lost.
2. Before installing, check that the signing cert equals the ROM's platform cert
   (`ce89479e…ec91b124` above, against the `android` package's signature). If it does not match, the
   install fails with `INSTALL_FAILED_SHARED_USER_INCOMPATIBLE`.
3. After install, `ps -A -o USER,PID,NAME | grep blazer` shows the app as `system`.
4. Local smoke test as before: Internal storage, Termux home (now readable), a copy within `/sdcard`.
5. Tap "Root (uid 0)":
   - The listing of `/` appears with no prompt (uid 1000 is already allowed).
   - If you see "could not start the root daemon", check APatch's su path.
   - If you see "could not be made executable", SELinux refused `execute`. Note the message.
6. `ls -l /data/user/0/dev.blazer.files/files/native/` shows a single `blazer-rootd-<n>`, mode
   `-rwx------`, owner `system`.
7. **R4 check:** `ps -A -o USER,PID,PPID,NAME` while root is in use. If the app's **direct child** is `root`,
   R4 applies as described: never hit a protocol error, and force-stop if root ever hangs.
8. Within the precautions, try: root → local copy of one small file in **dual-pane**; Properties on a root
   folder; a root folder with a few thousand entries.
9. Do **not** test Move, folder Delete, or copy into root locations until R1, R2 and R3 are fixed.
10. If anything was written by root into a user directory, `ls -lZ` it: owner `root` and an `s0`-only label
    confirm R10.
11. Only for the `system` flavor, if ever: `logcat | grep "cannot issue a Uri permission grant"` after a
    pick (R8).

---

## Not checked
- Nothing was run on the phone. These are reasoned, not observed:
  - APatch su's exact process model (R4);
  - SELinux labels and access(X_OK) behaviour;
  - SIGPIPE disposition in the app (ART blocks SIGPIPE, so EPIPE is expected);
  - the UriGrantsManager rule (R8).
- `fs-net`, `fs-archive` and `fs-sort` were out of scope. `fs-local`, `fs-jobs`, `fs-query`, `fs-types` and
  `fs-backend` were treated as given; only their interaction with the root backend was read.
- No race was run against a real kernel window: R2 was made deterministic by a delegating wrapper. A real
  attacker needs to hit the stat→list window.
- `system` flavor host/provider code (F3, F9, F13) was read, not run. F19 and F21 were not checked.
- UI behaviour (R3, R6, R11, R15, the double `/` row) comes from reading Kotlin. No Robolectric or device
  run.
- Concurrency of the job engine with more than one worker was not run end to end over JNI. R1 was proven at
  the `Backend` level with the interleaving made explicit.

## Proof index (`study/11_review_proofs/run.sh [workdir]`)
- **P1** `src/bin/p1_handle_reuse.rs`: R1. A move → success with 1 MiB of 3 MiB; a stale read handle →
  another file's content.
- **P2** `src/bin/p2_remove_tree_swap.rs`: R2. A root recursive delete removes 3 files outside the tree.
- **P3** `src/bin/p3_client_hangs.rs` + `src/bin/fakerootd.rs`:
  - P3a = R12 (hang);
  - P3b = R5 (no timeout, no cancel);
  - P3c = a half-written reply → error (safe);
  - P3d = wrong id → kill (R4 path);
  - P3e = R13.
- **P4** `src/bin/p4_crafted_frames.rs`: framing limits (safe), typed errors, R14.
- **P13** `java/P13_JobSourcesBuildCost.java`: R16 timings.
- `src/bin/rootd.rs` is the shipped daemon's `main`, verbatim.
