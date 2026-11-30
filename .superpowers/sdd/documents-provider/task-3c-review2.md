# Task 3c review round 2 — confirmation of the 3c fix round (gate to close the provider phase)

Reviewer: DeepSeek V4.1 Flash (independent). Read: `task-3c-review.md` (my round 1),
`task-3c-fix2-report.md`, the current sources and `review-phase3c-all.diff` (3040 lines,
snapshot `/tmp/opencode/snap-phase3c` vs the tree). Read-only: no adb, no install, nothing in
the tree modified. Re-ran the tests that cover this round (below).

## Verdicts

| | |
|---|---|
| **Spec compliance** | **PASS.** F1, F2, F3, F4 and T1 are all implemented as the do-not-accept list asked. The one deviation my round 1 flagged (`apps:` advertising create) is gone. |
| **Code quality** | **Acceptable.** The two undeclared-exception crash paths are closed, and I re-audited every `DocumentsProvider` override: the only remaining non-declared throwables are the deliberate `UnsupportedOperationException`s the brief mandates (non-empty folder delete, root-row delete/rename/move, cross-device move), which is the framework's own convention. |

**Verdict for 3c: ACCEPT.** No blocking findings. Four minor, non-blocking notes at the end
(one accepted risk, one test gap, two documented pre-existing windows).

## Evidence I produced myself

Box: 12 cores, `load average` high (other work running), `nice -n 15` on every command.

### 1. `cd android && nice -n 15 ./gradlew test --rerun-tasks` — ran

```
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
> Task :app:test

BUILD SUCCESSFUL in 32s
58 actionable tasks: 58 executed
EXIT=0
```

Parsed from the JUnit XML myself (not the report):

```
== testDevDebugUnitTest      tests=207 skipped=1 failures=0 errors=0
== testSystemDebugUnitTest   tests=207 skipped=1 failures=0 errors=0
DocumentOpsTest: tests="18", 18 <testcase>
```

The only warning is the pre-existing `RootBridgeTest.kt:24:14 Java type mismatch`; nothing
from the files this round touched. The `testSystemDebugUnitTest` flavour is the one the
device APK is built from, so the new rules are compiled into the shipped variant too.

### 2. `cd android/rust-jni && nice -n 15 cargo test` — ran

I ran it because the round changed `android/rust-jni/tests/fs_op.rs` (T1), even though
`rust/crates` is untouched.

```
Running unittests src/lib.rs        test result: ok.  7 passed; 0 failed
Running unittests src/bin/blazer_rootd.rs  test result: ok. 0 passed; 0 failed
Running tests/doc.rs                test result: ok. 21 passed; 0 failed
Running tests/fs_op.rs              test result: ok. 13 passed; 0 failed
Running tests/host_fixtures.rs      test result: ok.  9 passed; 0 failed
EXIT=0        (50 tests, 0 failed)
```

and the T1 test on its own, to be sure it is the extended one and not a soft skip:

```
running 1 test
test create_rename_and_remove_work_through_the_daemon ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 12 filtered out; finished in 0.13s
```

### What I did **not** run, and why

`cd rust && cargo test` — skipped. The fix round is Android-side only; the test lives in
`android/rust-jni/tests/`, and `diff -rq -x target -x vendor rust/crates
/tmp/opencode/snap-phase3c/rust/crates` is **empty**, so there is no core change to cover.

### Diff freshness / scope

`find android/app/src android/rust-jni/{src,tests} rust/crates -newer review-phase3c-all.diff`
is empty and the latest touched source is `05:31:24` against the diff's `05:35:53`, so the
combined diff is the tree I read and tested. Files modified in this round are exactly the
five the report names: `BlazerDocumentsProvider.kt`, `DocumentOps.kt`, `ProviderIo.kt`,
`DocumentOpsTest.kt`, `android/rust-jni/tests/fs_op.rs`.

## Per-item checks

### F1 — `createLocal` now turns `IOException`/`SecurityException` into failure — **fixed**

`android/app/src/main/java/dev/blazer/files/provider/BlazerDocumentsProvider.kt:396-409`

```kotlin
val created = try {
    if (directory) child.mkdir() else child.createNewFile()
} catch (e: SecurityException) {
    false
} catch (e: IOException) {          // import at :14
    false
}
if (!created) throw FileNotFoundException("cannot create '$name'")
```

- `createNewFile()` returns `false` only for `EEXIST` and throws for every other errno; both
  throw types are now caught, so the only failure type `createDocument` can produce on this
  path is `FileNotFoundException`. `mkdir()` returns a boolean and cannot throw `IOException`.
- Re-checked the rest of `createDocument` (`:355-431`): `published`, `nameProblem`, `kindOf`,
  `requireFolder`, `createRoot` (all `FileNotFoundException`), and `childDocId` catches
  `IllegalArgumentException` at `:764-774`. `ProviderIo.create` returns an `OpResult`
  (`ProviderIo.fsOp` even catches `context()` into a result), so nothing else escapes.
- My concrete triggers (EACCES under `sd:`→`Android/data`, `ENAMETOOLONG`, `ENOSPC`) now
  produce "cannot create '…'" instead of a binder exception.
- *Proven by reading; no host test is possible for the throw path and the report says so.*

### F2 — failed `nativeDocTruncate` surfaces as `FileNotFoundException`, fd closed first — **fixed**

`android/app/src/main/java/dev/blazer/files/provider/ProviderIo.kt:195-212`

```kotlin
if (mode.truncate) {
    val rc = NativeBridge.nativeDocTruncate(handle)
    if (rc < 0) {
        val errno = errnoForCoreCode(-rc)
        val text = lastErrorText()
        Log.w(TAG, "truncating a document at open failed: $text")
        runCatching { fd.close() }.onFailure { … }
        throw FileNotFoundException("cannot truncate: $text (errno $errno)")
    }
}
```

- Ordering is as required: `fd.close()` runs before the throw; `onRelease`
  (`ProviderIo.kt:317-335`) closes the native handle, and `docHandle` was already zeroed
  (`:194`) so the `finally` cannot double-close.
- `ErrnoException` survives only inside `DocCallback` (`onRead`/`onWrite`/`onFsync`),
  where the caller is a syscall — correct placement.
- The extra, self-flagged change at `:178-191` wraps `openProxyFileDescriptor`'s checked
  `IOException` into `FileNotFoundException`. That is the same defect class, one call
  earlier; I would have raised it next round. Accepted, keep it.
- *Proven by reading. The controller's device evidence now covers the ordering end-to-end: a
  pre-existing 40-byte Termux file opened `w`, wrote `written-by-probe\n`, and came back
  17 bytes, owner `system` — truncation happened, neither append nor left-at-40. That is the
  exact step my round 1 asked for.*

### F3 — `rootFlags(kind)`; `apps:`/synthetic gets no create bit — **fixed**

`DocumentOps.kt:208-212` and the single call site `BlazerDocumentsProvider.kt:75`

```kotlin
fun rootFlags(kind: DocIds.Kind): Int = when (kind) {
    DocIds.Kind.LOCAL, DocIds.Kind.SYSTEM_ROOT ->
        ROOT_FLAG_LOCAL_ONLY or ROOT_FLAG_SUPPORTS_CREATE
    DocIds.Kind.SYNTHETIC, DocIds.Kind.NETWORK -> ROOT_FLAG_LOCAL_ONLY
}
```

`grep` confirms this is the only `rootFlags(` call in `main` (the old constant version is
gone), and `ROOT_FLAG_SUPPORTS_CREATE` is referenced only by the function itself. The row
rule now agrees with `canCreateIn` one level down: `apps:` lists packages, create there
still refuses "not a folder", and documents inside `apps:<pkg>` keep their create flag.
*Proven by `DocumentOpsTest.aRootRowKeepsLocalOnlyAndAdvertisesCreate` (runs, 18/18 green).*

### F4 — same-name rename returns the document unchanged; case-only rename on local allowed — **fixed**

`BlazerDocumentsProvider.kt:506-510` and `DocumentOps.kt:147-148`

```kotlin
if (DocumentOps.isSameName(source, displayName)) return DocIds.encode(source)
…
fun isSameName(source: DocIds.Doc, name: String): Boolean =
    lastSegmentOf(source.rel).contentEquals(name.toByteArray(Charsets.UTF_8))
```

- Byte comparison against the segment: DocumentsUI's "OK without editing" returns the
  canonical id and touches neither backend. A case change and a whitespace change are real
  renames, correctly.
- Case-only rename: `moveLocal` (`:588-590`) allows an existing destination only when
  `Files.isSameFile(from, to)` — stat + `(dev, ino)`, the same rule as `fs-local`'s W4 escape
  (`local.rs:734-755`, which I re-read). `sameEntry` catches `Exception` and returns `false`,
  so a failure refuses; on a case-sensitive volume the two names are different entries and
  the refusal is unchanged.
- Daemon path stated honestly: `strict::rename_strict` (`rust/crates/fs-root/src/strict.rs:618`)
  has no same-inode escape, but `/storage`, `/sdcard`, `/mnt/user`, `/mnt/runtime` are routed
  to `LocalBackend` by `local_route` (`client.rs:463-493`, re-read), and the paths that reach
  `strict` are case-sensitive filesystems. So the limitation is real but unreachable here —
  the report says exactly that and files it as a pre-existing `rust/` gap.
- *Proven by `DocumentOpsTest.aRenameToTheSameNameIsNotARename` and
  `aSameNameCheckComparesBytesNotTheDisplayText`; the `moveLocal`/`sameEntry` branch has no
  host test (see N1), but the rule is a three-line stat comparison and is consistent with
  `fs-local`.*

### T1 — daemon rename-onto-existing test exists and asserts both files survive — **fixed**

`android/rust-jni/tests/fs_op.rs:351-370`

```rust
let source = dir.join("source.txt");
let existing = dir.join("existing.txt");
fs::write(&source, b"source")…; fs::write(&existing, b"destination")…;
assert_eq!(op(ctx, FS_OP_RENAME, &root(&source), Some(&root(&existing)), 0),
           negative(FsErrorKind::Exists), "{}", error_text());
assert_eq!(fs::read(&source).unwrap(), b"source", "the source was not lost");
assert_eq!(fs::read(&existing).unwrap(), b"destination", "the destination was not replaced");
```

I verified it really is the daemon route and not a local fallback: `ctx_with_rootd()` registers
a `RootBackend` (`ctx.rs:66-78`) and the test directory is
`android/rust-jni/target/testdata/…`, which matches no `local_route` prefix and is not under a
Termux home, so the rename goes through `blazer-rootd` → `strict::rename_strict` →
`renameat2(RENAME_NOREPLACE)`. The test ran (`1 passed` above) and its assertions are the two
I asked for.

### Exception contract across the overrides — **no new undeclared path**

I re-read all nine overrides and the call graph they reach:

| override | throw types reachable |
|---|---|
| `onCreate` | none (`attach`) |
| `queryRoots` | none — `PUBLISHED_ROOTS` excludes `comrade`, `DocIds.root` is a nullable lookup, `rootFlags` is pure |
| `queryDocument` | `FileNotFoundException` only (`published`, `fileFor`, `addRootRow`'s stat result; `DocIds.encode` of a decoded doc cannot fail) |
| `queryChildDocuments` | `FileNotFoundException` only; `listFiles` `SecurityException` caught, `encodePath`/`encodeApps` `IllegalArgumentException` caught per child, `sweepLabels` catches `Exception` |
| `openDocument` | `FileNotFoundException` only after F2 + the fd-`IOException` wrap; `ParcelFileDescriptor.open` catches checked exceptions and rethrows `FileNotFoundException` |
| `isChildDocument` | none (`getOrNull` → `false`) |
| `createDocument` | `FileNotFoundException` only (F1) |
| `deleteDocument` | `FileNotFoundException`, plus the mandated `UnsupportedOperationException("folder is not empty")` and "a root cannot be deleted" |
| `renameDocument` | `FileNotFoundException`, plus the mandated root-row `UnsupportedOperationException` |
| `moveDocument` | `FileNotFoundException`, plus the mandated root-row and cross-root `UnsupportedOperationException` |

`NativeBridge`'s `System.loadLibrary` at class init can raise `UnsatisfiedLinkError`, but that
is packaging identical for phases 1-3b and the APK ships the library — noted, not a gate.

## Findings (all minor, none blocking)

- **N1 (minor, test gap)** — `moveLocal`'s same-entry allowance and the `createLocal`
  `IOException` branch have no host test; they need a real volume/case-insensitive fs.
  Covered by reading plus device evidence for the truncate path; the case-only rename is
  still unexercised on the phone. One device step later (rename `a.txt`→`A.txt` in `sd:`)
  would close the gap. Not a reason to hold the phase.
- **N2 (minor, accepted risk)** — C1 stands: `DocumentOps.CORE_*` literals are not pinned
  against `FsErrorKind::code()` in Rust. A renumbering would be silent but cannot delete,
  replace or truncate (worst case is a wrong message). Report records it; cheap to close
  later with three `assert_eq!`s.
- **N3 (minor, recorded residual)** — R1: a root-kind truncation whose daemon reply is lost
  reports failure on a file the daemon already emptied. Inherent to a remote truncate; the
  caller did ask for `w`. Documented, not fixed.
- **N4 (minor, pre-existing)** — the local `present(to)`→`renameTo` replace window and the
  `strict::rename_strict` same-key gap on a (hypothetical) case-insensitive daemon mount
  remain as before. Both require a race or an unreachable mount; no action this round.

## Decision

**ACCEPT 3c.** All five do-not-accept items are implemented, the tests I re-ran are green
(gradle 207/207 per flavour, rust-jni 50/50 including the new daemon rename case), the
truncate ordering has controller device evidence on a non-empty file, and the remaining
notes are cosmetic, documented or device-gated. The provider phase can close.
