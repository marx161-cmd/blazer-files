# Task 3c report — create / delete / rename / move + picker CREATE

Status: **implemented, all four brief commands run, no install, no adb.** The project
is not a git repository, so there are no commits; every change is a working-tree edit
under `/home/comrade/builds/android/blazer-documentsui`. Diff base for the reviewer:
`/tmp/opencode/snap-phase3c`.

**`rust/` was not edited at all.** The F1 ordering bug lives in the JNI crate
(`android/rust-jni/src/doc.rs`), which is where the truncating open is built, so the
one sanctioned-category edit this task allowed was not needed. `diff -rq rust/crates
/tmp/opencode/snap-phase3c/rust/crates` → no difference (only `fs-root/target`, a build
artifact). The new core-side code is also in `android/rust-jni/` (`fsop.rs`), not in
`rust/`.

Scope delivered: the provider can create (file and folder), delete (single node, empty
folder only), rename (same folder) and move (same root), advertises exactly that, and
the picker can CREATE outside `/storage/emulated/0` through our own provider.

## Files changed

| File | Change |
| --- | --- |
| `android/rust-jni/src/doc.rs` | **Part 1 F1**: `DocHandle::open` reordered — read half, size, truncating write half last; `size = Some(0)` for a truncating mode; the "finish the write handle when the read half fails" fallback is gone (unreachable now) |
| `android/rust-jni/src/fsop.rs` | **new**: `fs_op()` — mkdir / exclusive create / single-node remove / same-backend rename, with the backend and cross-root refusals |
| `android/rust-jni/src/abi.rs` | `blazer_fs_op` (`extern "C"`), re-export of the four `FS_OP_*` numbers |
| `android/rust-jni/src/jni_bridge.rs` | `nativeFsOp` |
| `android/rust-jni/src/lib.rs` | `pub mod fsop` |
| `android/rust-jni/tests/doc.rs` | **Part 1 F2**: 7 new tests (close-without-write, root read-after-write, root append, `rwt` zero bytes local+root, F1 failure ordering ×3) — 11 → 18 |
| `android/rust-jni/tests/fs_op.rs` | **new**: 13 tests (create exclusive/mode, mkdir, remove file/empty/non-empty/symlink, rename in-place/into-a-folder/onto-existing/no-destination/cross-backend, daemon round trip, network refusal, unknown op) |
| `android/app/.../NativeBridge.kt` | `nativeFsOp` |
| `android/app/.../provider/DocumentOps.kt` | **new** pure rules: op numbers, core codes, `createOp`, name validation, rel-path arithmetic, `withName`, `canCreateIn`, `documentFlags`, `rootFlags`, the capability constants |
| `android/app/.../provider/ProviderIo.kt` | `create` / `remove` / `rename` + `OpResult` (ok, typed code, text); `documentFlags` removed from `OpenMode.kt` and `FLAG_SUPPORTS_WRITE` now lives in `DocumentOps` |
| `android/app/.../provider/BlazerDocumentsProvider.kt` | `createDocument`, `deleteDocument`, `renameDocument`, `moveDocument`; row flags and root flags; `fileFor(doc, followFinalLink)` so delete/rename act on the entry and not a symlink's target |
| `android/app/.../provider/DocUri.kt` | `createPlace(kind, path)` — the pure "stock provider or ours" decision for CREATE |
| `android/app/.../picker/PickActivity.kt` | `createNamed` creates through our provider outside the primary volume; the "Saving is only supported on the shared volume yet" refusal is gone |
| `android/app/src/test/.../DocumentOpsTest.kt` | **new**: 15 host tests |
| `android/app/src/test/.../DocUriTest.kt` | +3 create tests |
| `android/app/src/test/.../ProviderWriteRulesTest.kt`, `DocumentRowValuesTest.kt` | follow the flag move |
| `STATE.md` | pointer to the ledger + what 3c changed on the phone side |

## Part 1 — the 3b review findings

### F1 (data loss): fixed, and it was real

Reproduced in-tree before touching the code, exactly as the review described.
`cargo test --test doc` after only adding the tests:

```
---- a_truncating_open_that_fails_on_its_read_half_leaves_the_file_intact stdout ----
thread '...' panicked at tests/doc.rs:537:5:
assertion `left == right` failed: a failed truncating open must leave the file untouched
  left: []
 right: [48, 49, 50, 51, 52, 53, 54, 55, 56, 57]

---- a_root_truncating_open_that_fails_on_its_read_half_leaves_the_file_intact stdout ----
thread '...' panicked at tests/doc.rs:569:5: nothing may be truncated
  left: []      right: [48, …, 57]

test result: FAILED. 16 passed; 2 failed; ...
```

`rwt` on a 0200 file: the read half was refused and the caller got an error for a file
the failed open had just emptied — local and through the daemon.

**The fix** (`doc.rs`): the order is now **read half → size → truncating write half**.

- The read half is opened first, so a refused read (a write-only file, `MAX_HANDLES`,
  `open_read_strict` refusing the node, a vanished path) fails the open while the
  content is still there.
- The size is `Some(0)` for a truncating mode without asking anybody: the read half's
  own answer was taken *before* the truncation, so using it would report the old size
  (pinned for the daemon too — `RootRead::size()` is the size at open).
- The truncating write half is the last thing that happens. Nothing after it can fail,
  which is what lets the caller trust "the open failed ⇒ nothing was destroyed". That is
  the kernel's own `open(O_TRUNC)` discipline (permissions and the fd table are checked
  before the truncation).

The old error path (`if let Some(w) = write { let _ = w.finish() }`) is deleted because
the read half can no longer fail after the write half exists.

### F2 (missing tests): added

In `android/rust-jni/tests/doc.rs`, lifted from the reviewer's probes:

- `a_close_without_writes_neither_truncates_nor_removes` — local `rw`, root `rw`,
  root `wa`: 10 bytes in, 10 bytes out, file still present.
- `a_root_read_write_handle_reads_its_own_write` — a `rw` handle reads what its write
  half wrote, through the daemon.
- `root_append_mode_writes_at_the_end` — `wa` through the daemon appends whatever the
  offset (`hello` + `!` + `AB`).
- `a_truncating_open_of_an_existing_file_yields_zero_bytes` — `rwt` on a 10-byte file
  reports 0, reads 0, and leaves 0 bytes; local **and** root (the root half is what
  proves the `Some(0)` rule, since the daemon's read handle would answer 10).

All four were green **before** the F1 fix — they are gaps in coverage, not hidden bugs,
which matches the review's own finding. The three permission-triggered tests skip
themselves (with a printed reason) when the test process ignores mode bits (a root-run
`cargo test`), so they cannot silently pass by being able to read a 0200 file.

## Part 2 — provider operations

### The bridge

```
nativeFsOp(ctx, op, location: ByteArray, other: ByteArray?, mode: Int) -> Int   // 0, or -code
```

Same conventions as `nativeDoc*`: `guarded!` (no panic across FFI), `clear_last_error`
on entry, `set_fs_error` + `-kind.code()` on failure, the typed code readable from
`nativeLastErrorCode()` on the same thread.

| op | meaning | `other` | `mode` |
| --- | --- | --- | --- |
| 1 | `mkdir` one directory | — | mode bits (0 = default) |
| 2 | create one **empty** file, exclusively | — | mode bits (0 = default) |
| 3 | remove one file/symlink or one **empty** directory | — | ignored |
| 4 | rename `location` → `other` inside one backend | destination location | ignored |

Core semantics per op:

- **create** uses `WriteOpts { create: Exclusive, truncate: false, in_place: false }`
  then `finish()`. Exclusive is the data-loss guard: an existing name is `Exists`, never
  a truncate. `in_place: false` is correct here (this name did not exist before the
  open), so `fs-root` removes it if the handle is dropped, and a failed `finish` also
  removes it best-effort — a create the caller was told failed leaves no empty document.
  Owner/label inheritance is the daemon's own rule (`opened.created` →
  `apply_inherit_fd`); nothing here chmods or chowns.
- **remove** `lstat`s first and passes `is_dir` from the file kind, so a symlink is
  unlinked and a directory is `rmdir`-ed. A non-empty folder is the backend's
  `NotEmpty` (code 5) — never walked.
- **rename** uses `RenameFlags { no_replace: true }`, so an existing destination is
  `Exists` and nothing is replaced. It refuses a destination in another root
  (`RootSpec` differs) or in another backend instance (`Arc::ptr_eq`) with
  `CrossDevice` (8) **before** resolving the destination, so a refusal never opens a
  second session. `fs-root` already refuses to rename across its local/daemon boundary
  the same way.
- **refusals**: every op is refused for `Sftp`/`Smb` before `registry.resolve`, with a
  message naming the network ("create, delete and rename on a network place are not
  enabled yet: the write path has never run against a server"); archives and host trees
  are refused too. An unknown op is `NotSupported`. A closed context is `NotFound`, a
  bad location tag is `NotSupported`.

### Provider methods

`createDocument(parentDocumentId, mimeType, displayName)`:

- `MIME_TYPE_DIR` is the framework's "new folder" and becomes op 1; anything else op 2
  (the mapping is `DocumentOps.createOp`, pinned by a host test so the two ends cannot
  drift).
- Name: one path segment. `DocumentOps.nameProblem` refuses an empty name, `.`/`..`, a
  `/` and a NUL byte **before** anything is touched; the message names the reason. A
  name is never sanitised.
- Local roots: `fileFor(parent)` (canonical, inside the root) + `File(dir, name)`,
  `mkdir()` / `createNewFile()`. Root kinds: the child location is built from the
  parent's docId (`DocIds` codec), one `nativeFsOp`.
- `apps:` itself is refused (`not a folder`): it lists packages, and its children
  (packages) *are* create targets. Everything else that is not a real folder fails in
  the core with `NotDir`.
- Returns the canonical new docId; the document exists empty and durable when it does.

`deleteDocument(documentId)`: refuses any root document (`rel` empty — `termux:`,
`sd:`, `apps:`, `apps:<pkg>`) with `UnsupportedOperationException("a root cannot be
deleted")`. Local roots check the folder with `listFiles()` and throw
`UnsupportedOperationException("folder is not empty")`; root kinds map core code 5 to
the same exception. **Never recursive.** A symlink row deletes the link, not its target.

`renameDocument(documentId, displayName)`: refuses a root document, validates the name,
keeps the parent **byte for byte** (`DocumentOps.withName`), then `File.renameTo` (local)
or one op 4 (root kinds). An existing name is refused on both paths. Returns the new id.

`moveDocument(source, sourceParent, targetParent)`: the source parent must really be the
document's parent (`isInParent`, computed from the rel path, not `DocIds.isChild`), a
root document is refused, and a **cross-root** request is
`UnsupportedOperationException("moving a document between two roots needs a copy and is
not supported yet")` — no implicit copy, ever. Same root → rename; `CrossDevice` from
the core becomes `UnsupportedOperationException` naming the filesystem. Moving into the
folder it is already in returns the same id without touching the file.

### Flags (truthful, and only for what is implemented)

`DocumentOps.documentFlags(kind, isDirectory, isRoot, canCreate)`:

- network: **0**, always (every operation is refused there);
- file: `FLAG_SUPPORTS_WRITE | FLAG_SUPPORTS_DELETE | FLAG_SUPPORTS_RENAME |
  FLAG_SUPPORTS_MOVE` (= 512 | 4 | 2 | 64);
- directory: `FLAG_SUPPORTS_DELETE | RENAME | MOVE`, plus `FLAG_DIR_SUPPORTS_CREATE`
  when the folder can take children (local, root kinds, and a package folder under
  `apps` — but not `apps:` itself, which has no path);
- root document: only the create flag — deleting or renaming `termux:` is refused, so
  nothing else is advertised.

Roots: `Root.FLAG_LOCAL_ONLY | Root.FLAG_SUPPORTS_CREATE` (4 | 8). Every published root
is served by a backend that implements create.

I added `FLAG_SUPPORTS_DELETE`/`RENAME`/`MOVE` on top of the brief's list because the
goal sentence is "advertises it truthfully": without them DocumentsUI's Delete/Rename/
Move actions are not offered at all, and each of those operations is implemented for
exactly the rows that carry them. `FLAG_SUPPORTS_MOVE` is the only one with a caveat
(same root only) — see concerns.

## Part 3 — picker CREATE

`PickActivity.createNamed` no longer refuses anything outside the shared volume:

```
pane's kind + current path → DocUri.createPlace(kind, path)
    null                → toast "Operation failed"
    primaryVolume = true → LocalDoc.documentUri(path)            // externalstorage, unchanged
    primaryVolume = false → our provider: buildDocumentUri(authority, place.documentId)
→ DocumentsContract.createDocument(resolver, parent, mime, name)
→ same result intent and the same three grant flags as before
```

`DocUri.createPlace` is pure and tested: it takes the **pane's backend kind**, never the
path text, so a network place's remote path cannot be mistaken for a local one (the
phase-2b F2 mistake in write form), and a SAF host tree / relative path / pseudo-tree is
refused. The old literal toast "Saving is only supported on the shared volume yet" is
gone (its text was wrong now); failures use the existing `error_generic`.

## Quoted verification (the four brief commands, final tree)

### 1. `cd .../rust && nice -n 15 cargo test`

First run on this tree (03:47), box quiet enough for the timing tests:

```
$ cd /home/comrade/builds/android/blazer-documentsui/rust && nice -n 15 cargo test
…
test tests::c1_deep_tree_copy_and_delete_are_iterative ... ok
…
EXIT=0    (42 × "test result: ok", 0 × "test result: FAILED", 365 tests passed)
```

Re-run at 04:01 on the *same bytes*, box at `load average: 56.16, 50.79, 42.68`
(12 cores; the user's renderer + stem-band jobs):

```
test result: FAILED. 46 passed; 2 failed; … finished in 32.16s
---- tests::pause_stops_progress_and_resume_finishes … "paused job must not copy more
     data"  left: 2031616  right: 2097152
---- tests::c1_deep_tree_copy_and_delete_are_iterative …
     "job did not reach the expected state, last: Some(2)"
error: test failed, to rerun pass `-p fs-jobs --lib`
```

`cargo test -p fs-jobs --lib -- --test-threads=1` → 47 passed, **only**
`c1_deep_tree_copy_and_delete_are_iterative` fails (40 s against the test's 30 s
`wait_finished` wait); the pause test passes alone. This is 3b's **F3**, not this task:

```
$ diff -rq rust/crates/fs-jobs /tmp/opencode/snap-phase3c/rust/crates/fs-jobs
(identical)   # and no other rust/ difference at all
```

So: green on a quiet box, one known load-dependent `fs-jobs` timeout on a loaded one,
in a crate byte-identical to the pre-3c snapshot.

### 2. `cd .../android/rust-jni && nice -n 15 cargo test`

```
     Running tests/doc.rs
test result: ok. 18 passed; 0 failed; … finished in 1.07s
     Running tests/fs_op.rs        (new)
test result: ok. 13 passed; 0 failed; … finished in 0.37s
     Running tests/host_fixtures.rs
test result: ok. 9 passed; 0 failed; …
     Running unittests src/lib.rs
test result: ok. 7 passed; 0 failed; …
EXIT=0    (47 tests, 0 failed, no warnings)
```

### 3. `cd .../android && nice -n 15 ./gradlew test --rerun-tasks`

```
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
> Task :app:test
BUILD SUCCESSFUL in 1m 39s
58 actionable tasks: 58 executed
EXIT=0
```

Parsed from both flavors' JUnit XML: **204 tests, 0 failures, 0 errors, 1 skipped** each
(the pre-existing env-gated `NetBridgeTest.liveLocalSshdIfAvailable`). 186 + 15
(`DocumentOpsTest`) + 3 (`DocUriTest` create tests) = 204; the new
`dev.blazer.files.provider.DocumentOpsTest` ran 15/15.

### 4. `cd .../android && nice -n 15 ./gradlew assembleSystem`

```
> Task :app:assembleSystemRelease
> Task :app:assembleSystem
BUILD SUCCESSFUL in 15s
94 actionable tasks: 10 executed, 84 up-to-date
EXIT=0
app-system-release.apk  15,030,077 B  md5 9552ba004814581282faddcca5df426d
```

(The library inside that APK is byte-identical to the freshly rebuilt
`libblazer_fs_core.so`, md5 `1fa39f7cf893ace79aebad359d7d9beb` — checked with
`unzip -p … | md5sum`, so the APK is not stale.)

The arm64 library in the APK exports the new entry points (checked, not assumed):

```
$ nm -D --defined-only lib/arm64-v8a/libblazer_fs_core.so
000000000017dd04 T blazer_fs_op
0000000000174414 T Java_dev_blazer_files_NativeBridge_nativeFsOp
```

### Red runs (TDD)

1. F1 — `cargo test --test doc` with only the new tests: 2 failed, both the truncating
   open emptying the file (quoted above). Green after the reorder.
2. `cargo test --test fs_op` before `fsop.rs`/`abi.rs` existed: 31 compile errors, all
   `cannot find function blazer_fs_op` / `cannot find value FS_OP_*`.
3. Gradle: the first full run failed 2 of my own assertions
   (`DocumentOpsTest.aDirectoryAdvertisesCreateOnlyWhereCreateIsImplemented`,
   `ProviderWriteRulesTest.onlyKindThatCanServeAWriteAdvertisesTheFlag`) — I had asserted
   "0" for a non-root directory whose create flag is off, forgetting it still carries
   delete/rename/move. **Disclosure:** `DocumentOps.kt` and its test were written
   together, so the pure Kotlin rules never had an honest red phase; the two red
   assertions above are the only evidence that they bite. The provider methods
   themselves have no host test — they need Android and are device-gated.

## What the device test (controller) must prove

No install and no adb here. The provider paths that only a phone can exercise:

1. **CREATE in Termux home** (`ACTION_CREATE_DOCUMENT` positioned at `termux:`), write
   some bytes through the returned fd, then from Termux (`ssh system@100.69.13.12:8022`)
   `ls -l` the file: it must be **uid 1000** (the daemon's parent-inherit), not 0 and
   not the app's uid. Default: `~` is uid 1000 and group 1000.
2. **CREATE a folder** ("New folder" in DocumentsUI) in `termux:` and in `sd:` — it must
   appear immediately, and a second one with the same name must fail, not replace.
3. **DELETE**: the probe deletes the file it created; the folder it created (empty) is
   deletable; a folder with a file in it gives "folder is not empty" and the file
   survives; the DocumentsUI row for `termux:` itself must offer no Delete at all.
4. **RENAME**: a file in Termux home renamed from the picker keeps uid 1000 and its
   bytes; renaming onto an existing name is refused.
5. **MOVE** a file between two folders of the same root from DocumentsUI's "Move to".
   A move to another root (e.g. `sd` → `termux`) must fail cleanly, not copy.
6. **Acode's "Open folder"** on Termux home (the live consumer): it must be able to
   create and save a file inside the granted tree, and Termux must be able to read it.
7. **Root flags in the picker**: "New file"/"New folder" now appear for our roots;
   after a cold app start every root must still list (the flag does not change listing).
8. `logcat -s BlazerProvider` during the above: no exception, no "cannot create", and a
   failed operation must produce a readable message, not silence.

## Concerns (data loss first)

1. **The last F1 window is still open, in `ProviderIo`, not in the core.**
   `ProviderIo.open` now calls `nativeDocOpen` (which truncates, correctly, as its last
   step) and *then* `storageManager(app).openProxyFileDescriptor(...)`. If that call
   throws — no StorageManager, the system refusing a proxy fd, an fd limit — the file is
   already empty and the caller is told the open failed. This is exactly the shape F1
   had, one layer up; the 3b review named it ("the only remaining post-truncation
   failure is the fd creation in ProviderIo") and the 3c brief scoped the fix to the
   ordering. It only affects root kinds opened `w`/`wt`/`rwt`; local roots use a kernel
   fd, which checks before truncating. **Suggested fix, not done:** create the proxy fd
   *before* opening the native handle (a `DocCallback` with `handle = 0` that `open`
   fills in before returning the fd, closing the fd if the open fails). That is a
   restructure of 3b's carefully reviewed fd lifetime for a narrow window, so I did not
   do it unasked. **Tell me if you want it in this round.**
2. **Local rename/move has a replace window.** `present(to)` is checked and then
   `File.renameTo` runs; POSIX `rename(2)` replaces. Between the two, another process
   writing inside the same root could create the destination name and lose it. Windows
   are milliseconds and need another writer in the same folder. The root kinds are
   immune (the core uses `renameat2(RENAME_NOREPLACE)`). Closing the local window needs
   `renameat2` from Kotlin, which is not reachable without the core — and routing local
   renames through the core would drop `canonicalInside`, trading this narrow replace
   for a symlink-escape risk. I chose the current shape; flagging it as a known window.
3. **`create` removes its own file if `finish` fails** (best effort, local and root). If
   another process were to unlink and recreate that exact name between the failed
   `finish` and our `remove`, we would delete their new file. Requires an exclusive
   create to have succeeded, `fsync` to fail, and a competitor in the same millisecond.
4. **`FLAG_SUPPORTS_MOVE` is advertised while a cross-root move throws.** DocumentsUI's
   "Move to" lets the user pick a folder in another one of our roots, which then fails
   with `UnsupportedOperationException`. That is what the brief ordered
   (cross-root → unsupported for now), but the *flag* cannot express "same root only".
   Alternative if you prefer: drop `FLAG_SUPPORTS_MOVE` until copy+delete exists.
5. **Delete of a symlink row deletes the link, not its target** (deliberate, and
   different from what reading/list sizes do: those follow a link inside the root like
   `ls -L`, phase 1). A caller that listed a link and "deletes the file" keeps the target
   — no loss, but it is a semantic the reviewer should check against the phase-1 rule.
6. **`apps:<pkg>` advertises create** and creates inside another app's data dir as uid 0
   (the "full exposure, no toggle" decision). `FLAG_DIR_SUPPORTS_CREATE` there means
   DocumentsUI offers "New folder" inside any package's data dir. Implemented and
   consistent with the Apps root's purpose; say if it should be read-only instead.
7. **`blazer_fs_op` has no deadline or cancel token.** Each call is one bounded syscall
   or one daemon round trip (the daemon's own `REQUEST_TIMEOUT` applies), and it runs on
   the binder thread the framework called on, like `stat`/`list` already do. The plan's
   "deletes are cancellable and bounded" is about tree deletes, which this is not — a
   recursive delete never happens here. Worth a sanity check that a create in Termux
   home answers well inside the picker's ANR window on the phone.
8. **Nothing in the provider's CRUD has run on a device.** Only `w` on a root kind
   (3b) and reads have. Create/rename/delete/move and the whole picker CREATE path are
   host-green and logically pinned, but the proxy-fd/daemon interaction on the phone is
   unproven; item 1 of the device list is the one that matters most.
9. **`doc.rs`'s new order means `rwt` reports 0 before anybody has read the file.** A
   caller that opens `rwt` only to read (an odd but legal use) now sees size 0 where it
   used to see the old size. That is correct — the file *is* 0 bytes — and F1 requires
   it; noting it so the reviewer does not read it as a regression.
