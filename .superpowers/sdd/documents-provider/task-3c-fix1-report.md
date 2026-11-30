# Task 3c fix round 1 — truncation last, no move flag

Status: **done on the tree, all four brief commands run, no install, no adb.** Not a
git repository, so no commits. Diff base: `/tmp/opencode/snap-phase3c` (same base as
3c, so the reviewer sees 3c + this round together; the round's own changes are the
`truncate` additions, the `ProviderIo.open` ordering, and the flag removal).

Two items, both from my own 3c report:

1. **The last F1 window is closed**: truncation is now the *last* step of a provider
   `w`/`wt`/`rwt` open, after the proxy fd exists, so a refused fd costs nothing.
2. **`FLAG_SUPPORTS_MOVE` is gone** from every row while a cross-root move throws.

No `rust/` edits (unchanged again: `diff -rq rust/crates
/tmp/opencode/snap-phase3c/rust/crates` → only `fs-root/target`).

## Part 1 — the new ordering

### What the provider does for `w` / `wt` / `rwt` now

```
1. nativeDocOpen(mode)            core opens the read and/or write handle, NEVER truncating
2. size = 0                       what onGetSize must answer at handoff; no nativeDocSize call
3. openProxyFileDescriptor(...)   the callback takes the handle
4. nativeDocTruncate(handle)      the only destructive step, and the last one
5. return fd
```

Every failure before step 4 leaves the file exactly as it was:

| failure | what happens | file |
| --- | --- | --- |
| open (`NotFound`, `AccessDenied`, `Busy`, session loss) | `FileNotFoundException` | untouched (the open never truncates) |
| the size (not asked for a truncating mode) | n/a | untouched |
| **`openProxyFileDescriptor` throws** | `finally` calls `nativeDocClose` (finishes the write handle, drops both) | **untouched — this is the window 3c left open** |
| `nativeDocTruncate` fails | log the typed text, `fd.close()` (its `onRelease` closes the handle), `throw ErrnoException("truncate", errno)` | untouched: a failed `open(O_TRUNC)` truncates nothing |
| everything succeeds | fd handed out, `onGetSize` = 0 | empty, as the mode asked |

`rw` and `wa` are unchanged: `mode.truncate` is false for them, so steps 2 and 4 do
not run and the size still comes from `nativeDocSize`/the stat fallback.

The local (`sd`/`dl`) path is unchanged: a real kernel fd with `MODE_TRUNCATE`, where
the kernel checks permission before truncating and the fd either exists or nothing
happened — there was never a window there.

### New bridge call

```
nativeDocTruncate(handle: Long) -> Int      // 0, or a negative typed code
  C ABI: blazer_doc_truncate(handle: i64) -> i32   (guarded, same error-channel conventions)
  JNI:   Java_dev_blazer_files_NativeBridge_nativeDocTruncate
```

Registered handle or `-NotFound`; a read-only handle is `-NotSupported`; a core
failure is `-code` with the text in `nativeLastError`.

### How the core truncates, per backend

`DocHandle::truncate` (`android/rust-jni/src/doc.rs`) does **not** need a new
`WriteHandle` trait method. The smallest honest implementation is a **fresh
truncating in-place open, immediately dropped**:

```rust
let opts = WriteOpts { create: Create::Never, truncate: true, append: false,
                       mode: None, in_place: true };
let truncated = self.backend.open_write(&self.path, opts, &cx)?;
drop(truncated);                     // the open *is* the truncation
self.size.store(0, Ordering::Relaxed);
```

Why this is the right shape: the truncation is the kernel's own `open(O_TRUNC)`, so it
happens completely or the open fails before touching the file. There is no
"truncate, then fail" step, which is exactly the property the whole fix is about.
Dropping (not `finish`) is deliberate: `finish` is the "content is complete"
verification, would add a second failure point after the truncation, and has nothing
to verify (0 bytes were written).

| backend | what `truncate()` does |
| --- | --- |
| `fs-local` (local roots) | `openat(O_WRONLY|O_TRUNC|O_NOFOLLOW|O_CLOEXEC)` as this process, closed on drop. The already-open write/read descriptors see the new size through the inode. The mode bits are only used when creating (`O_CREAT` is absent), so they do not leak onto the file. |
| `fs-root` (termux / root / tmp / apps) | `OP_OPEN_WRITE` with `truncate = 1`; the daemon serves `strict::open_write_strict(..., truncate = true, ...)` as uid 0, i.e. the same `openat(O_WRONLY|O_TRUNC)`. `in_place = true`, so the drop queues only `OP_CLOSE_WRITE` — no `OP_REMOVE`, no leftover-temp registration (`client.rs:1768-1795`), and no owner-inherit, because inherit only runs when the open *created* the node and `create = Never` here. |
| `fs-net` (Sftp/Smb) | unreachable: `DocHandle::open` refuses every write mode for a network place before the registry resolves it, and the provider never has a writable network handle. |
| `fs-archive` | unreachable: it serves no writable handle at all. |
| `Host` (SAF) | not created by this provider. |

Cost: one extra open/close per truncating provider open (a local `openat`, or one
daemon round trip), on a path that already does an open. It is taken before the fd is
handed out, so it is inside the caller's `openDocument` latency, not a background cost.

### The reported size

- `DocHandle` stores the size as `AtomicI64` (`-1` = unknown): the size at open, and
  `truncate` lowers it to 0 because a truncation really does make the file that small.
  `blazer_doc_size` is therefore never stale with respect to truncation.
- The provider does not use that figure for a truncating mode: it reports **0 at
  handoff** (step 2), because the truncation has not run yet at that point and the
  value the caller must see is the post-truncation one. Nothing can observe the old
  size in between — the fd is not handed out until step 5.

### `w` no longer truncates in the core at all

`DocMode::write_opts` now always passes `truncate: false`. `DocMode.truncate` remains
the mode's **intent** (and is what the provider turns into `nativeDocTruncate`); the
pin is `provider_write_modes_are_in_place_and_never_create_or_truncate` in `doc.rs`,
which asserts both that no provider open truncates and that `w`/`rwt` still *ask* for
it. `OpenMode` and `nativeDocOpen`'s docs say the same on the Kotlin side.

## The test for the failure window

The proxy-fd step is a `StorageManager`/`SystemService` call: nothing at the JNI or
host-test level can be made to fail it, so the test reproduces **the provider's exact
sequence with the handoff abandoned**, which is the state the old code could not
reach safely:

`android/rust-jni/tests/doc.rs::a_write_open_and_close_without_truncating_leaves_the_content`

- local and root; root for both `DOC_MODE_WRITE` and `DOC_MODE_READ_WRITE_TRUNCATE`;
- open → assert `blazer_doc_size == 10` (the open did not truncate) → assert the file
  on disk is still `0123456789` → `blazer_doc_close` (what `ProviderIo`'s `finally`
  does when the fd cannot be created) → assert the bytes are **still there**.

Before this round that sequence emptied the file, because the open truncated. The test
is the regression pin: if anyone moves truncation back into the open, it fails.

Supporting tests in the same file:

- `truncating_a_write_handle_empties_it_and_then_writes_land` — the success path:
  truncate ⇒ size 0, file empty, then writes/gaps/fsync/close as before.
- `a_failed_truncation_is_typed_and_empties_nothing` — the document disappears between
  the open and the truncate: `-NotFound`, nothing created, the handle still closes.
- `a_read_only_handle_refuses_truncate` — `-NotSupported`, content untouched, and a
  stale handle id is `-NotFound`.
- `truncating_an_existing_file_yields_zero_bytes`, `root_write_mode_persists_its_bytes_when_it_is_closed`
  and `append_mode_writes_at_the_end_whatever_the_offset_is` — updated to the new
  contract (open keeps the bytes, truncate empties them; verified local **and** root).
- `DocBridgeTest.writesPositionallyThroughTheJniGlue` (host, through `NativeBridge`):
  same sequence on the local backend — open `w` leaves `0123456789`, truncate empties
  it, the writes then land as before; `aReadOnlyHandleRefusesWrites` now also pins
  `nativeDocTruncate` refusing a read-only handle.

## Part 2 — the move flag

`DocumentOps.FLAG_SUPPORTS_MOVE` is no longer advertised. The constant is kept under
the honest name `FLAG_SUPPORTS_MOVE_NOT_ADVERTISED = 0x40` (Document.FLAG_SUPPORTS_MOVE,
1 << 6) so the decision is greppable, and `DocumentOpsTest.noRowAdvertisesMove` walks
every `(kind, isDirectory, isRoot, canCreate)` combination and asserts the bit is clear.
Files and directories keep `FLAG_SUPPORTS_DELETE` and `FLAG_SUPPORTS_RENAME`; roots
keep only the create bit; network stays 0. `moveDocument` itself is unchanged (still
implemented inside one root, still `UnsupportedOperationException` across roots) — it
is simply no longer offered by the UI, so DocumentsUI will not show "Move to…" for our
documents.

## Quoted verification (the four brief commands)

### 1. `cd .../rust && nice -n 15 cargo test`

```
$ cd /home/comrade/builds/android/blazer-documentsui/rust && nice -n 15 cargo test
…
test tests::pause_stops_progress_and_resume_finishes ... ok
test tests::c1_deep_tree_copy_and_delete_are_iterative ... ok
…
EXIT=0    (42 × "test result: ok", 0 × "test result: FAILED", 365 tests passed;
           one pre-existing warning: unused `cx` in fs-root/tests/root_backend.rs:323,
           a 3b test this round does not touch)
```

`rust/` is byte-identical to the pre-3c snapshot, which is what makes the two earlier
runs on a loaded box readable as environment, not regression:

- 04:01 (`load average: 56` on 12 cores): `fs-jobs` failed two of its *timing* tests —
  `c1_deep_tree_copy_and_delete_are_iterative` (the 30 s `wait_finished` timeout, 3b's
  F3) and `pause_stops_progress_and_resume_finishes` (an exact-byte assertion while the
  box was ~4.7× oversubscribed). Single-threaded, only `c1` fails; both pass in the
  green run above.
- 04:15, still at load ~56: the `fs-archive` `review_step2` binary was found deadlocked
  an hour later (all threads in `futex_do_wait`, 0 % CPU). It passes alone in 11.45 s
  (`cargo test -p fs-archive --test review_step2` → 8 passed) and in the full run above.

Neither crate is touched by this round (its Rust changes are all in
`android/rust-jni/`), and both are byte-identical to the snapshot. If those two flakes
matter beyond this task, they need their own fix round in `rust/`.

### 2. `cd .../android/rust-jni && nice -n 15 cargo test`

```
     Running unittests src/lib.rs
test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.03s
     Running tests/doc.rs
test result: ok. 21 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.82s
     Running tests/fs_op.rs
test result: ok. 13 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.21s
     Running tests/host_fixtures.rs
test result: ok. 9 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.06s
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
EXIT=0    (50 tests, 0 failed, no warnings)
```

### 3. `cd .../android && nice -n 15 ./gradlew test --rerun-tasks`

```
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
> Task :app:test
BUILD SUCCESSFUL in 34s
58 actionable tasks: 58 executed
EXIT=0
```

Parsed from both flavors' JUnit XML: **205 tests, 0 failures, 0 errors, 1 skipped**
each (the pre-existing env-gated `NetBridgeTest.liveLocalSshdIfAvailable`). 204 + 1
(`DocumentOpsTest.noRowAdvertisesMove`).

### 4. `cd .../android && nice -n 15 ./gradlew assembleSystem`

```
> Task :app:assembleSystemRelease
> Task :app:assembleSystem
BUILD SUCCESSFUL in 53s
94 actionable tasks: 20 executed, 74 up-to-date
EXIT=0
app-system-release.apk  15,030,077 B  md5 3e82fd12903b335dd1b623809064fd0c
```

The new entry point is in the packaged library (checked, not assumed):

```
$ unzip -p …/app-system-release.apk lib/arm64-v8a/libblazer_fs_core.so > /tmp/opencode/apk3cf1.so
$ nm -D --defined-only /tmp/opencode/apk3cf1.so | grep -E "doc_truncate|DocTruncate|nativeFsOp"
000000000017d938 T blazer_doc_truncate
00000000001745c0 T Java_dev_blazer_files_NativeBridge_nativeDocTruncate
00000000001745d0 T Java_dev_blazer_files_NativeBridge_nativeFsOp
```

### Red runs

- `cargo test --test doc` with only the new tests written: `cannot find function
  blazer_doc_truncate` (the tests could not be satisfied before the implementation).
- Gradle first run after the flag change: my own `DocumentOpsTest` expectations still
  listed the move bit and failed; fixed, then green.
- **Disclosure**: the ordering in `ProviderIo` itself has no host test — it needs a
  `StorageManager` and a real fd. The JNI-level test above is the closest honest pin;
  the rest is device-gated (item 1 of the device list in the 3c report).

## Windows that still exist

1. **A root-kind truncation is path-based.** `truncate()` re-opens the document by
   path. If the name is unlinked and a *different* file is created at that name between
   the open and the truncate (milliseconds, before the fd is handed out), the truncation
   would empty the new file. A kernel `open(O_TRUNC)` by path has the same window; so
   does this. It needs a concurrent writer inside the same root directory in that exact
   window.
2. **`ErrnoException` is a `RuntimeException`.** The brief asked for it, and it only
   fires when a truncation fails after a successful open (daemon gone, `MAX_HANDLES`,
   file vanished). A document client that catches only `IOException` around
   `openFileDescriptor` would see it as an unchecked exception. `DocumentsProvider`'s
   contract is `FileNotFoundException`; if that matters on the device, wrapping it in
   `FileNotFoundException("truncate: …")` is a one-line change — say which you prefer.
3. **A failed `fd.close()` in the truncate-failure path leaks the handle** until the
   daemon's idle shutdown: `onRelease` is what closes it, and if the release never runs
   the handle stays. Nothing is lost (the file was never truncated); it is one leaked
   handle per such failure, and the failure itself is `Log.w`-ed.
4. **Two handles exist briefly for a truncating root open** (the write handle and the
   truncating one). `MAX_HANDLES = 256` per daemon; the second is closed immediately. A
   daemon at the cap fails the *truncation* (typed error, file intact) rather than
   silently corrupting anything.
5. **`moveDocument` is still implemented but unadvertised.** A caller that knows the API
   can still call it (same-root works, cross-root throws
   `UnsupportedOperationException`); the UI just no longer offers it.
6. **`blazer_doc_size` for a truncating handle now reports the size at open until
   `nativeDocTruncate` runs.** The provider ignores it (it reports 0), and the only
   other user is a test. It is the honest answer for "the size at open".

## Files changed in this round

| File | Change |
| --- | --- |
| `android/rust-jni/src/doc.rs` | `truncate()` (fresh truncating in-place open, drop); `write_opts` never truncates; `open` no longer truncates and no longer fakes a 0 size; `size` is `AtomicI64` (+`encoded_size`) so a truncation lowers it; docs; unit test pin |
| `android/rust-jni/src/abi.rs` | `blazer_doc_truncate`; `blazer_doc_size` doc |
| `android/rust-jni/src/jni_bridge.rs` | `nativeDocTruncate` |
| `android/rust-jni/tests/doc.rs` | 3 new tests (open-without-truncating local+root, a failed truncation, a read-only refusal), 3 rewritten to the two-step contract (18 → 21) |
| `android/app/.../NativeBridge.kt` | `nativeDocTruncate` |
| `android/app/.../provider/ProviderIo.kt` | the `open` ordering (size 0 at handoff, fd, then truncate; `ErrnoException` on a failed truncate); `proxyMode` doc |
| `android/app/.../provider/OpenMode.kt` | `truncate` is the mode's intent, served after the fd exists |
| `android/app/.../provider/DocumentOps.kt` | `FLAG_SUPPORTS_MOVE` no longer set; constant renamed `…_NOT_ADVERTISED`; `documentFlags` doc |
| `android/app/.../provider/BlazerDocumentsProvider.kt` | row doc (no move) |
| `android/app/src/test/.../DocumentOpsTest.kt` | flag expectations; `noRowAdvertisesMove` |
| `android/app/src/test/.../DocBridgeTest.kt` | the two-step `w` flow; read-only truncate refusal |
