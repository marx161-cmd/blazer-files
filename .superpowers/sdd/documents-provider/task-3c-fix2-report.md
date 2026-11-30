# Task 3c fix round 2 — exception contract, `apps` root flag, same-name rename

Status: **done on the tree, all four brief commands run, no install, no adb.** Not a
git repository, so no commits. Diff base: `/tmp/opencode/snap-phase3c`.

F1, F2, F3, F4 and T1 are fixed. **C1 is accepted as risk** (see the end). One extra
line group beyond the list is included and flagged in "Scope note" — it is the same
crash class as F2 and would have been the reviewer's next finding.

## F1 — `createLocal` let a checked `IOException` escape (crash)

`BlazerDocumentsProvider.createLocal` now catches both exceptions the two calls can
throw:

```kotlin
val created = try {
    if (directory) child.mkdir() else child.createNewFile()
} catch (e: SecurityException) {
    false
} catch (e: IOException) {
    false   // EACCES (sd: → Android/data), ENAMETOOLONG, ENOSPC: `createNewFile()`
            // returns false only for EEXIST and throws for every other errno
}
if (!created) throw FileNotFoundException("cannot create '$name'")
```

The comment names the concrete triggers so the next reader does not delete the catch.
`createDocument` now has exactly one failure type on this path, `FileNotFoundException`.

## F2 — a failed truncation threw `ErrnoException` from `openDocument` (crash)

`ProviderIo.open` throws the declared exception, with the typed text and the errno:

```kotlin
val errno = errnoForCoreCode(-rc)
val text = lastErrorText()
Log.w(TAG, "truncating a document at open failed: $text")
runCatching { fd.close() }…
throw FileNotFoundException("cannot truncate: $text (errno $errno)")
```

The fd is still closed first (its `onRelease` closes the handle), so the failure path
leaves nothing open and nothing truncated. The logcat line is kept as well as the
exception text, because the caller's app may swallow it.
`ErrnoException` remains only where it belongs: inside `DocCallback`
(`onRead`/`onWrite`/`onFsync`), where the caller is a syscall, not a provider method.

## F3 — the `apps:` root advertised create that its own `createDocument` refuses

`DocumentOps.rootFlags(kind)` replaces the constant `rootFlags()`:

```kotlin
fun rootFlags(kind: DocIds.Kind): Int = when (kind) {
    LOCAL, SYSTEM_ROOT -> ROOT_FLAG_LOCAL_ONLY or ROOT_FLAG_SUPPORTS_CREATE
    SYNTHETIC, NETWORK -> ROOT_FLAG_LOCAL_ONLY
}
```

The provider passes `root.kind`. It is the same rule as `canCreateIn`, one row up:
`apps:` lists packages, `createDocument` there always fails with "not a folder", so the
row must not offer "New file"/"New folder". `sd`, `dl`, `termux`, `root` and `tmp` keep
the create bit (all are served by a backend that implements it).

## F4 — renaming to the document's own name / a case-only rename

Two changes, one rule each:

1. **Same name.** `DocumentOps.isSameName(source, name)` compares the name **as bytes**
   with the document's last path segment. `renameDocument` returns
   `DocIds.encode(source)` (the unchanged id) when it is true — before either backend
   is touched. That covers DocumentsUI's "OK without editing", which used to fail with
   "already exists" (the local branch, the target being the source) or `Exists` (the
   daemon branch, `RENAME_NOREPLACE`). A case change is deliberately *not* "the same
   name": `a.txt` → `A.txt` is a real rename.
2. **Case-only rename on a case-insensitive volume.** `moveLocal` allows an existing
   destination when it is the *same filesystem entry*:

   ```kotlin
   if (present(to) && !sameEntry(from, to)) throw FileNotFoundException("already exists: …")
   // sameEntry = Files.isSameFile(from, to), false on any IOException
   ```

   `Files.isSameFile` is `stat` + `(dev, ino)` — the same test `fs-local` uses for its
   `RENAME_NOREPLACE` escape (`local.rs`, W4). On a case-sensitive volume the two names
   are different files, `present(to)` answers for a real other file, and the refusal is
   unchanged.

**Root kinds, stated as the review asked.** A case-only rename through the daemon is
not touched here. It is already correct on both routes: paths under `/storage`,
`/sdcard`, `/mnt/user`, `/mnt/runtime` are routed by `RootBackend::local_route` to the
client's `LocalBackend`, whose rename *has* the same-`(dev,ino)` escape; and the paths
that really go through `strict::rename_strict` are ext4/f2fs/tmpfs, which are
case-sensitive, so `a.txt` → `A.txt` is a normal rename to a free name there.
`rename_strict` itself has no same-key escape (unlike `fs-local`) — a pre-existing
`rust/` limitation, not reachable on this phone, and not touched because this round
fixes the listed items only.

## T1 — a daemon rename onto an existing name

Added to `android/rust-jni/tests/fs_op.rs::create_rename_and_remove_work_through_the_daemon`:

```rust
fs::write(&source, b"source")…; fs::write(&existing, b"destination")…;
assert_eq!(op(ctx, FS_OP_RENAME, &root(&source), Some(&root(&existing)), 0),
           negative(FsErrorKind::Exists));
assert_eq!(fs::read(&source).unwrap(), b"source");
assert_eq!(fs::read(&existing).unwrap(), b"destination");
```

The test directory is under `android/rust-jni/target/testdata`, which no `local_route`
prefix covers (and Termux home does not exist on this box), so this really is
`OP_RENAME` → `strict::rename_strict` → `renameat2(RENAME_NOREPLACE)` → `EEXIST`. The
code was already right; the test is what would notice a regression.

## Scope note — the one thing I fixed beyond the list

`ProviderIo.open` also wraps `StorageManager.openProxyFileDescriptor`'s **checked
`IOException`** into `FileNotFoundException`:

```kotlin
val fd = try {
    storageManager(app).openProxyFileDescriptor(proxyMode(mode), DocCallback(handle, size, mode), ioHandler())
} catch (e: IOException) {
    throw FileNotFoundException("cannot open a document fd: ${e.message}")
}
```

`openDocument` does not declare it, so it was an undeclared checked exception crossing
the content-provider boundary — literally F2's defect one call earlier, in code the
review did not name. Three lines, no behaviour change on success, easy to revert if you
disagree. Everything else is exactly the listed items.

## Tests added / changed

| Test | What it pins |
| --- | --- |
| `DocumentOpsTest.aRootRowKeepsLocalOnlyAndAdvertisesCreate` (extended) | every kind: create bit for `LOCAL`/`SYSTEM_ROOT`, **not** for `SYNTHETIC`, and `NETWORK` promises nothing |
| `DocumentOpsTest.aRenameToTheSameNameIsNotARename` (new) | `old.txt` == the segment; `OLD.TXT`, `old.txt `, `old`, `dir/old.txt` are not |
| `DocumentOpsTest.aSameNameCheckComparesBytesNotTheDisplayText` (new) | a raw non-UTF-8 segment never equals its U+FFFD display text (so a rename of such a file stays a real rename) |
| `fs_op.rs::create_rename_and_remove_work_through_the_daemon` (extended) | T1: daemon `RENAME_NOREPLACE` refuses an existing name and both files survive |

`DocumentOpsTest` 16 → 18; gradle total 205 → 207 per flavor.

F1, F2 and the `moveLocal` case-only allowance are Android-side and have **no host
test**: they need a `File` under a real volume, `StorageManager`, and a case-insensitive
filesystem. They are covered by reading plus the device step the review asks for (open an
existing non-empty Termux file `"w"`, write fewer bytes, `ls -l` + `cat`). The pure
halves (`isSameName`, `rootFlags`) are pinned in `DocumentOpsTest`.

## Quoted verification (the four brief commands)

### 1. `cd .../rust && nice -n 15 cargo test`

```
$ cd /home/comrade/builds/android/blazer-documentsui/rust && nice -n 15 cargo test
…
EXIT=0    (42 × "test result: ok", 0 × "test result: FAILED", 365 tests passed)
```

Box load at the time: `load average: 15.82, 16.48, 18.98` on 12 cores. `rust/` is
byte-identical to the pre-3c snapshot (no `rust/` edit in this round either; the T1 test
lives in `android/rust-jni/tests/`).

### 2. `cd .../android/rust-jni && nice -n 15 cargo test`

```
     Running unittests src/lib.rs
test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
     Running tests/doc.rs
test result: ok. 21 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.52s
     Running tests/fs_op.rs
test result: ok. 13 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.13s
     Running tests/host_fixtures.rs
test result: ok. 9 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.44s
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
EXIT=0    (50 tests, 0 failed, no warnings)
```

### 3. `cd .../android && nice -n 15 ./gradlew test --rerun-tasks`

```
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
> Task :app:test
BUILD SUCCESSFUL in 24s
58 actionable tasks: 58 executed
EXIT=0
```

Parsed from both flavors' JUnit XML: **207 tests, 0 failures, 0 errors, 1 skipped**
each (the pre-existing env-gated `NetBridgeTest.liveLocalSshdIfAvailable`).
`DocumentOpsTest` ran 18.

### 4. `cd .../android && nice -n 15 ./gradlew assembleSystem`

```
> Task :app:assembleSystemRelease
> Task :app:assembleSystem
BUILD SUCCESSFUL in 40s
94 actionable tasks: 12 executed, 82 up-to-date
EXIT=0
app-system-release.apk  15,046,461 B  md5 351af248a9eab6ba4ea35aa8303e26e8
```

## Remaining undeclared-exception paths in the overrides (the report's last question)

I read every `DocumentsProvider` override. What is left:

| override | can throw | declared? |
| --- | --- | --- |
| `onCreate` | nothing (an attach) | — |
| `queryRoots` / `queryDocument` / `queryChildDocuments` | `FileNotFoundException` only; `DocIds.decode` is a `Result`, `encode` of a decoded doc cannot fail, `MimeTypeMap` does not throw, `listFiles()`'s `SecurityException` is caught | yes |
| `openDocument` | `FileNotFoundException` only, after F2 and the fd-`IOException` wrap; `ParcelFileDescriptor.open` (local fd) catches `FileNotFoundException`/`SecurityException`/`IOException` itself and rethrows `FileNotFoundException` | yes |
| `isChildDocument` | nothing (returns `false` on every decode failure) | — |
| `createDocument` | `FileNotFoundException` only, after F1 | yes |
| `deleteDocument` | `FileNotFoundException`, and `UnsupportedOperationException` for a root row / a non-empty folder | the second is a **deliberate** `RuntimeException`: the brief names it ("a non-empty directory is `UnsupportedOperationException('folder is not empty')`"), and the framework's own `DocumentsProvider` base class throws it for unimplemented operations |
| `renameDocument` | `FileNotFoundException`, `UnsupportedOperationException` for a root row | same reasoning |
| `moveDocument` | `FileNotFoundException`, `UnsupportedOperationException` for a cross-root / root-row request | same reasoning |

One more path worth recording because it is not per-call: `NativeBridge`'s
`System.loadLibrary("blazer_fs_core")` runs at class initialisation, so a missing or
wrong-ABI native library surfaces as `UnsatisfiedLinkError` from the first call in
*any* override. That is packaging, identical for phases 1-3b, and the APK ships the
library (checked in the 3c report); not a code path this round can introduce.

## C1 — accepted risk (not fixed, by instruction)

`DocumentOps.CORE_EXISTS/NOT_EMPTY/CROSS_DEVICE` are Kotlin literals that no test
cross-checks against `fs-types`' `FsErrorKind::code()`. A renumbering upstream would be
silent here: `Exists` would stop meaning "already exists" (a create would report a plain
failure) and `NotEmpty` would stop meaning "folder is not empty" (a delete would report
`FileNotFoundException` instead of the "not empty" exception). Neither can delete,
replace or truncate anything on a wrong code, which is why it stays cosmetic. Recorded
here so it is not rediscovered; the cheap fix later is three `assert_eq!`s in
`fs-types/src/error.rs::codes_are_stable_and_unique`, which is a `rust/` edit outside
this round's list.

## Windows that remain (unchanged by this round)

1. **R1 from the review** — a root-kind truncation whose *reply* is lost still empties
   the file while reporting a failed open. Inherent to a remote truncate; not fixed, as
   the review instructed.
2. **Local rename replace window** — `present(to)` then `renameTo`; a competitor
   creating the destination in that window loses it. Unchanged (documented in the 3c
   report; the review did not ask for it).
3. **A case-only rename through `strict::rename_strict`** on a case-insensitive
   daemon-served mount would still be refused; no such mount is reachable on this
   phone (see F4).
4. **A rename between two hardlinks to one file** is now a no-op success rather than
   "already exists" (`Files.isSameFile` is `(dev, ino)`), the same thing `rename(2)`
   does. Nothing is lost; both names stay. The provider never creates hardlinks, so
   this is theoretical.
5. Everything device-gated from the 3c report still is: the provider's CRUD, the picker
   CREATE path, and now F1/F2/F4's runtime branches. The review's one-device-step
   suggestion ("`w` on an existing non-empty Termux file, write fewer bytes, check
   `ls -l` + `cat`") is the right next check and needs no new code.
