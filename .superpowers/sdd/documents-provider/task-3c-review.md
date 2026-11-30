# Task 3c review — create / delete / rename / move + picker CREATE (incl. fix round 1)

Reviewer: DeepSeek V4.1 Flash (independent). Read: brief `task-3c-brief.md`, reports
`task-3c-report.md` + `task-3c-fix1-report.md`, diff `review-phase3c.diff` (2894 lines,
task + fix1 vs `/tmp/opencode/snap-phase3c`). Read-only; no adb, no install, nothing in
the tree modified.

## Verdicts

| | |
|---|---|
| **Spec compliance** | **PASS**, with two deviations: the `apps:` root advertises create that its own `createDocument` refuses (F3 below), and `FLAG_SUPPORTS_MOVE` was dropped instead of advertised (deliberate, correct — the brief's "advertise it truthfully" wins over its flag list; a cross-root move throws). |
| **Code quality** | **Not acceptable as-is**: two provider methods can throw exception types `DocumentsProvider` does not declare, i.e. two crash paths (F1, F2). Everything else I attacked held. |

**Recommendation: do-not-accept — one short fix round (F1, F2, F3), then a re-read of a
~20-line diff.** The data-loss work is done and honestly tested; the two blocking items are
exception-contract bugs, each a 1–3 line fix, and neither is in the code the fix round
touched.

## What I re-ran (this box, `load average: 17.61, 17.72, 20.98`, 12 cores)

1. `cd rust && nice -n 15 cargo test` → **EXIT=0**, 42 × `test result: ok`,
   **365 tests passed, 0 failed**:

```
test tests::pause_stops_progress_and_resume_finishes ... ok
test tests::c1_deep_tree_copy_and_delete_are_iterative ... ok
test result: ok. 48 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 22.48s
```

   The two `fs-jobs` timing tests the reports argue about **passed on this run**, so the
   "green only on a quiet box" claim is at worst pessimistic, not a regression. My own
   check that `rust/` is untouched: `diff -rq -x target rust/crates
   /tmp/opencode/snap-phase3c/rust/crates` → empty (only `rust/vendor` new to the snapshot
   exclusion list). No `rust/` edit to audit.

2. `cd android/rust-jni && nice -n 15 cargo test` → **50 tests, 0 failed**:

```
     Running tests/doc.rs
test result: ok. 21 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.52s
     Running tests/fs_op.rs
test result: ok. 13 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.22s
     Running tests/host_fixtures.rs
test result: ok. 9 passed; 0 failed; ...
     Running unittests src/lib.rs
test result: ok. 7 passed; 0 failed; ...
```

   Re-ran `--test doc -- --nocapture` to make sure the three permission-triggered tests
   **ran** rather than taking their skip branch (no `skipping:` line printed — correct, this
   is a non-root run, so they really bite).

3. `cd android && nice -n 15 ./gradlew test --rerun-tasks` → `BUILD SUCCESSFUL in 31s`,
   58 tasks executed. Parsed from JUnit XML myself: **`tests=205 skipped=1 failures=0
   errors=0`** in *both* `testDevDebugUnitTest` and `testSystemDebugUnitTest`; the new
   `DocumentOpsTest` ran 16 tests and `DocUriTest` 18, including `noRowAdvertisesMove` and
   the three `createPlace` cases.

All three commands green. Nothing to excuse; the report's quoted numbers reproduce. I did
not rebuild the APK (read-only), but I checked the artifact the report names:
`app/build/outputs/apk/system/release/app-system-release.apk`, 15,030,077 B,
md5 `3e82fd12903b335dd1b623809064fd0c`, mtime 05:15:46 — matches the fix1 report, and is
newer than every source file in the diff, so the device test cannot have predated it by
much.

## Data loss — what I attacked and what held

| sequence | result |
|---|---|
| truncate ordering (fix round 1) | **Holds.** `DocHandle::open` never truncates (`write_opts` pins `truncate: false`, `doc.rs`). `ProviderIo.open` order is open → size 0 → proxy fd → `nativeDocTruncate`; every failure before step 4 leaves the file intact, and I checked each bail-out: `nativeDocOpen<=0` (nothing opened), size/report error (`finally` closes), `openProxyFileDescriptor` throw (`finally` closes, no truncation). |
| truncation "cannot half-succeed" | **True for both backends I could read.** `fs-local`: `openat(O_WRONLY\|O_TRUNC\|O_NOFOLLOW\|O_CLOEXEC)`, no `O_CREAT`, `LocalWrite` has no `Drop` → drop = close. `fs-root`: `open_write_strict(create=0, truncate=true)` → `O_TRUNC`, `created=false` so no owner-inherit; `RootWrite::drop` with `in_place: true` queues **`OP_CLOSE_WRITE` only** (verified `client.rs` Drop and `server.rs` `OP_CLOSE_WRITE` → `writes.remove`), and `st.unfinished` is not pushed when `in_place` — so **no queued remove**. Residual (R1 below) is the lost-reply case, not a drop ordering bug. |
| create-exclusive → finish | **No loss.** `Create::Exclusive` + `finish()`; a failed `finish` removes only a name that was provably created by this call. Local: `present()` then `createNewFile()`/`mkdir()`, both non-destructive. |
| rename onto an existing name | **Local: window (unchanged, documented).** `present(to)` then `File.renameTo`. Root kinds: `renameat2(RENAME_NOREPLACE)` in `fs-local` and `rename_strict`, `EEXIST` → `FsErrorKind::Exists` (code 2, `fs-types/error.rs:197`) → mapped to "already exists". One correction to the report: for the `root:` root a rename under `/storage/emulated/0` is *routed to the client's* `LocalBackend`, whose `INVAL/NOSYS` fallback is `stat` + plain `renameat`, so "the root kinds are immune" is true for the daemon paths only (minor, pre-existing code). |
| delete empty vs non-empty | **Atomic.** Local: `listFiles()` is advisory, `rmdir` decides (`ENOTEMPTY` → "cannot delete"); root: `lstat` → `unlinkat(AT_REMOVEDIR)`. Never walked, never recursive, verified in `fs-local/src/local.rs:143` and `fs-root/src/strict.rs:593`. |
| delete of a symlink | **Deletes the link, not the target** (`fileFor(doc, followFinalLink = false)`; core `lstat` → `is_dir=false` → `unlink`). Tested (`remove_unlinks_a_symlink_and_never_its_target`). |
| move same-root / cross-root | Cross-root refused before anything resolves (`fsop.rs` `rename_target`: `to.root != from.root` or `!Arc::ptr_eq` → `CrossDevice`); provider refuses earlier still. No implicit copy. |
| create `in_place` interplay | Correct: `in_place: false` for a name that did not exist, so an abandoned create is cleaned up; every provider *write* mode is `in_place: true`, so a dropped write handle can never remove the user's file. |

## Findings

### F1 — `createDocument` lets a checked `IOException` escape (important, crash) — *from reading*

`android/app/src/main/java/dev/blazer/files/provider/BlazerDocumentsProvider.kt:396-401`

```kotlin
val created = try {
    if (directory) child.mkdir() else child.createNewFile()
} catch (e: SecurityException) { false }
```

`File.createNewFile()` returns `false` only for `EEXIST`; for **any other errno it throws
`IOException`**, which nothing catches. `createDocument`'s declared contract is
`FileNotFoundException`; `IOException` crosses the content-provider boundary and reaches the
caller as an undeclared runtime failure (binder re-throws non-declared throwables), i.e.
DocumentsUI/`dev.blazer.probe` fails with an exception instead of a message.

Concrete scenario: our own picker in `sd:` → `Android/data` (listed; all-files access does
not cover `Android/data`/`Android/obb`) → "New file" → `EACCES` → `IOException` escapes
`createDocument`. Second, same line and not dependent on any permission detail: a name over
`NAME_MAX` (the brief's "absurd length" case) → `ENAMETOOLONG` → same escape;
`DocumentOps.nameProblem` has no length cap, so nothing refuses it earlier. A full disk
(`ENOSPC`) is a third.

Fix: `catch (e: IOException) { false }` on that `try` (one word), or wrap the whole branch in
`runCatching { ... }.getOrDefault(false)`.

### F2 — a failed truncation throws `ErrnoException` from `openDocument` (important, crash) — *from reading*

`android/app/src/main/java/dev/blazer/files/provider/ProviderIo.kt:197`

```kotlin
throw ErrnoException("truncate", errnoForCoreCode(-rc))
```

`ErrnoException` is a `RuntimeException`. It is the right exception *inside* a
`ProxyFileDescriptorCallback`, but this is `openDocument`, whose only documented failure is
`FileNotFoundException`. The fd is already closed here, so the caller gets an unchecked
exception for an open the provider itself reports as failed.

Concrete scenario: a `w`/`wt`/`rwt` open of a Termux file while `blazer-rootd` is being
reaped/restarted (or at `MAX_HANDLES`, or the file vanished between open and truncate) → the
truncating open returns `Disconnected`/`Busy`/`NotFound` → `ErrnoException` escapes
`openDocument` → the consuming app crashes instead of showing "cannot open". This is the fix
round's own new failure branch, so it is new code, not inherited.

Fix: `throw FileNotFoundException("cannot truncate: ${NativeBridge.nativeLastError()}")` —
the errno text is already logged, and the framework contract is the declared exception.

### F3 — the `apps:` root advertises create, and create there is refused (minor, spec nit) — *from reading*

`android/app/src/main/java/dev/blazer/files/provider/DocumentOps.kt:190` (`rootFlags()` is
constant) vs `BlazerDocumentsProvider.kt:76` (applied to every published root incl.
`apps`) vs `BlazerDocumentsProvider.kt:381-385` (`requireFolder` → `FileNotFoundException("not
a folder: apps:")`, reached from `createDocument`'s `SYNTHETIC` branch).

DocumentsUI will show "New folder" at the Apps root and the request always fails. The brief's
own "No create/delete flag for anything whose operation is not implemented" is the line that
breaks here (the brief's flags sentence says roots get the flag — the two lines conflict for
`apps`, and the row-level rule the implementer already got right — `canCreateIn(SYNTHETIC,
hasPath=false)` — says no). No data loss.

Fix: `fun rootFlags(kind: DocIds.Kind)` and drop `ROOT_FLAG_SUPPORTS_CREATE` for
`Kind.SYNTHETIC`; extend `aRootRowKeepsLocalOnlyAndAdvertisesCreate` accordingly.

### F4 — `renameDocument` to the document's *own* name is refused (minor, UX/functional) — *from reading*

`BlazerDocumentsProvider.kt:560-572` (`moveLocal`: `present(to)` → "already exists").
`moveDocument` short-circuits `target.rel.contentEquals(source.rel)`; `renameDocument` does
not, so pressing OK in DocumentsUI's Rename dialog without editing the name throws. Same
effect for a case-only rename (`a.txt` → `A.txt`) on the primary volume, which is
case-insensitive: `present(to)` finds the source itself and the rename is refused, while
`fs-local`'s rename has an explicit same-`(dev,ino)` escape for exactly this (`W4`).

Fix: in `moveLocal`, allow when `Files.isSameFile(from, to)` (or compare `target.rel` to
`source.rel` before the `present` check), mirroring `fs-local`.

### R1 — residual: a truncation whose *reply* is lost still empties the file (minor, noted) — *from reading*

`DocHandle::truncate` is a daemon round trip for root kinds. If the daemon performs
`openat(O_TRUNC)` and the reply is lost (`Disconnected`/`Timeout`), the client reports a
failed open on a file that is now empty. Same shape as 3b's F1, one layer down, and much
narrower (the caller *asked* for `w`, and only a lost reply triggers it). I do not ask for a
fix; it is inherent to a remote truncate and would need the copy-swap design that was
deliberately not taken. Recording it so the next round does not "discover" it.

### C1 — `CORE_*` numeric codes are not cross-checked against Rust (minor) — *from reading*

`DocumentOps.kt:29-31` hardcodes `CORE_EXISTS=2`, `CORE_NOT_EMPTY=5`,
`CORE_CROSS_DEVICE=8`; `DocumentOpsTest.theBridgeNumbersAreTheContract` asserts those
constants equal 2/5/8 — i.e. it asserts the Kotlin literals against themselves. On the Rust
side `fs-types/src/error.rs:313` only pins that the codes are *unique*, never that
`Exists.code() == 2`. If anyone renumbers `FsErrorKind`, both suites stay green and the
provider silently mis-branches (collision → "cannot create" instead of "already exists";
non-empty dir → `FileNotFoundException` instead of `UnsupportedOperationException`). Cosmetic
only — no path deletes or replaces anything on a wrong code.

Fix: add `assert_eq!(FsErrorKind::Exists.code(), 2)` (and 5, 8) to
`codes_are_stable_and_unique`, or emit the numbers from the ABI and assert them in
`fs_op.rs`.

### T1 — the daemon path is never tested for "rename onto an existing name" (minor, test gap)

`android/rust-jni/tests/fs_op.rs:250` (`rename_onto_an_existing_name_is_refused_and_replaces_nothing`)
uses `local(...)` only. The daemon's `RENAME_NOREPLACE` is the provider's *main* write path
(`termux:`, `root:`, `tmp:`) and is the one where a silent replace would be data loss.
`create_rename_and_remove_work_through_the_daemon` (`fs_op.rs:307`) renames only onto a free
name. Code is correct (`strict::rename_strict` honours `no_replace`), but nothing would
notice a regression.

Fix: one extra case in `create_rename_and_remove_work_through_the_daemon` — `root(&from)` →
an existing `root(&to)`, expect `-FsErrorKind::Exists` and both files intact.

## Brief items answered explicitly

- **name/path validation** — `nameProblem` rejects empty, `.`, `..`, `/`, NUL; the codec
  (`DocIds.relProblem`) *independently* rejects `.`/`..`/NUL/leading-`/`/empty segment on
  every decode, so no docId can climb out even if a name slipped through. No length cap →
  F1's `ENAMETOOLONG` path. A name cannot climb out of the parent: `childRelOf` and
  `withName` only ever append one validated segment to a decoded parent.
- **delete** — non-empty refused on both backends and never walked; the local empty-check is
  advisory with `rmdir` as the decider, which is race-free enough to matter (a child created
  in the window turns into a clean failure, not a tree delete).
- **flags** — one bit per implemented op: write (files, local/root/apps), dir-create (dirs,
  incl. package folders), delete+rename (non-root rows), nothing for network, no move. The
  only false promise is F3.
- **op → backend mapping** — 1/2/3/4 match `fsop.rs` and the Kotlin constants (by
  construction; see C1 for the numeric pin). `check_backend` refuses Sftp/Smb *and* anything
  not `Local`/`Root` before `registry.resolve`, so a refusal never dials a server; the
  network test uses `.invalid` and asserts the message says "network", so a connection
  attempt would show up as a timeout, not `NotSupported`.
- **picker CREATE** — `DocUri.createPlace` takes the pane's *kind*, so a network place's
  remote path cannot reach a local create; primary volume keeps the stock provider; our own
  `buildDocumentUri(authority(packageName), place.documentId)` matches
  `android:authorities="${applicationId}.doc"`. Grant flags unchanged.
- **device evidence (controller's, not the reports')** — creation/write/rename/delete and
  uid-1000 owner inherit are proven. **The fix round's ordering is not:** the probe wrote to
  a file it had just created, and an empty new file behaves identically with and without the
  truncate step. Before promotion, one device step is worth adding: open an existing
  **non-empty** Termux file with `"w"`, write fewer bytes than it had, close, and `ls -l` +
  `cat` from the shell — that is the exact window F1/the fix was about.

## Do-not-accept list (fix round 2)

1. **F1** `catch (e: IOException) { false }` in `createLocal` — crash path.
2. **F2** `FileNotFoundException` instead of `ErrnoException` at `ProviderIo.kt:197` — crash path.
3. **F3** `rootFlags(kind)`, no create bit for the `apps` root — the one false flag.
4. Cheap and in the same round if the implementer agrees: **F4** (same-name / case-only
   rename) and **T1** (daemon rename-onto-existing test). **C1** can ride along.

After that the diff is small and I would expect to accept it on a read plus the three
commands; no new device evidence is needed beyond the truncate-of-a-non-empty-file step
above.
