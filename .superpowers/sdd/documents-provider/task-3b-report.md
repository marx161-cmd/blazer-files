# Task 3b report — writable proxy fds in the provider

Status: **done**. All four brief commands pass; no install, no adb. The project is
not a git repository, so there are no commits — all changes are working-tree edits
under `/home/comrade/builds/android/blazer-documentsui`.

Scope delivered: writable, seekable fds for our published documents (local roots get
a real kernel fd, root kinds get a proxy fd over the core's `WriteHandle`), read/write
modes, `FLAG_SUPPORTS_WRITE` where a write can be served, `FS_NET` refused, and the
two review-3a test gaps closed. No create/delete/rename/move, no directory create
flags, no picker changes, no core (`rust/`) *behaviour* change (two `rust/` test files
+ the fake-daemon fixture were added to, see "Concerns" #2).

## Files changed

| File | Change |
| --- | --- |
| `android/rust-jni/src/doc.rs` | rewritten: `DocMode`, writable `DocHandle` (read + write mutexes), `write_at` with short-write loop, append via the sequential path, `sync`, `close`→`finish`, `FS_NET` refusal, `read_error` special case removed (review 3a F4) |
| `android/rust-jni/src/abi.rs` | `DOC_MODE_*` constants; `blazer_doc_open` takes `mode: i32`; new `blazer_doc_write`, `blazer_doc_fsync`; `blazer_doc_close` now finishes the write handle (and is guarded) |
| `android/rust-jni/src/jni_bridge.rs` | `nativeDocOpen(…, mode: jint)`, new `nativeDocWrite`, `nativeDocFsync` |
| `android/rust-jni/tests/doc.rs` | 11 tests (was 4): write/truncate/past-EOF/fsync/re-read, read+write interior overwrite, append, no-create, double close, net refusal, root write persists on close |
| `android/app/src/main/java/dev/blazer/files/NativeBridge.kt` | mode `Int`, `nativeDocWrite`, `nativeDocFsync`, doc comments |
| `android/app/src/main/java/dev/blazer/files/provider/OpenMode.kt` | **new** pure Kotlin: mode table, `documentFlags`, `grownSize` (high-water), `errnoForCoreCode` |
| `android/app/src/main/java/dev/blazer/files/provider/ProviderIo.kt` | `open(location, mode)` (was `openRead`), `proxyMode`, callback serves `onRead`/`onWrite`/`onFsync`, high-water size, typed errnos, logged close failure |
| `android/app/src/main/java/dev/blazer/files/provider/BlazerDocumentsProvider.kt` | `openDocument` accepts the six modes, local fd with matching flags, root proxy fd, `FLAG_SUPPORTS_WRITE` in the row |
| `android/app/src/test/java/dev/blazer/files/provider/ProviderWriteRulesTest.kt` | **new** 8 host tests (mode table, flags, high-water, errno map) |
| `android/app/src/test/java/dev/blazer/files/provider/DocumentRowValuesTest.kt` | `flags` parameter + a flags-slot test |
| `android/app/src/test/java/dev/blazer/files/DocBridgeTest.kt` | write round-trip through the JNI glue; read-only refusal |
| `rust/crates/fs-local/src/tests.rs` | **review 3a F2**: `write_at_inside_longer_content_keeps_the_size_and_the_tail` |
| `rust/crates/fs-root/src/bin/fake_rootd.rs` | `wrong_hello` mode (answers HELLO with `PROTOCOL_VERSION - 1`) |
| `rust/crates/fs-root/tests/root_backend.rs` | **review 3a F2/F3**: root interior-overwrite test and `a_daemon_that_speaks_an_older_protocol_is_refused_and_replaced` |

## Mode mapping

`openDocument` modes → the bridge code → what the core opens:

| `openDocument` | read | write | truncate | append | bridge code | local fd flags | root/proxy fd |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `"r"` | yes | no | no | no | 0 | `READ_ONLY` | `MODE_READ_ONLY` |
| `"w"` | no | yes | yes | no | 1 | `WRITE_ONLY\|TRUNCATE` | `MODE_WRITE_ONLY` |
| `"wt"` | no | yes | yes | no | 1 | same | same |
| `"rw"` | yes | yes | no | no | 2 | `READ_WRITE` | `MODE_READ_WRITE` |
| `"wa"` | no | yes | no | yes | 3 | `WRITE_ONLY\|APPEND` | `MODE_WRITE_ONLY` (append is the handle's) |
| `"rwt"` | yes | yes | yes | no | **4** | `READ_WRITE\|TRUNCATE` | `MODE_READ_WRITE` |

Anything else → `FileNotFoundException("unsupported mode: …")`. No `MODE_CREATE`
on the local fd: the document must already exist; creating it is `createDocument`
(3c). The proxy fd never gets `MODE_TRUNCATE` (the core truncated at open) or
`MODE_APPEND` (FUSE append handling would fight the handle's own `O_APPEND`
semantics); truncation happens exactly once, inside `open_write`.

**The one place this task extends the brief's interface note:** the note lists codes
0-3 only, but `rwt` is read+write *and* truncating, and neither 1 (write+truncate,
no read) nor 2 (read+write, no truncate) expresses it. Code **4**
(`DOC_MODE_READ_WRITE_TRUNCATE`) is the extra value; 0-3 mean exactly what the note
says. It is documented at `abi.rs` and in `OpenMode`.

## The fd callback: read / write / size / close

All callbacks run on the single `blazer-provider-io` handler thread.

- `onGetSize` — the size at open (after any truncation, so `0` for `w`/`wt`/`rwt`),
  raised to the **high-water mark**: `max(size, offset + written)` for positional
  writes, `size + written` for append (the offset is ignored). An interior or partial
  overwrite is *not* visible, and a shrink is never visible through `onGetSize` until
  the document is reopened — documented at `DocCallback` and `grownSize`, and pinned
  by host tests.
- `onRead` — unchanged from 2a (positional `read_at`, short read allowed, negative →
  `EIO`), plus `EBADF` when the handle was not opened for reading.
- `onWrite` — one `nativeDocWrite` call (the array is copied only when the framework
  handed a bigger one than it asked to fill). `n < 0` → `ErrnoException` with the
  mapped errno; `n != want` → `EIO` ("never a short write reported as success" — and
  the C ABI already loops over backend chunks, so this cannot be a legitimate short
  write). On success the high-water size is raised. `EBADF` if not opened for write.
- `onFsync` — `nativeDocFsync` (`WriteHandle::sync`), errno-mapped; `EBADF` if
  read-only.
- `onRelease` — closes exactly once (guarded by a volatile handle reset). The close is
  a **finish** for a write handle: the core's "content is complete" contract. A
  `finish` that fails has nobody left to tell (the fd is already released), so it is
  logged (`BlazerProvider`) rather than swallowed silently.
- `nativeDocClose` on a read-only handle finishes nothing and truncates nothing.

## Partial write / error mid-stream

- **Short backend write** (`pwrite` and the network handles may return less than the
  buffer): `DocHandle::write_at` loops at `offset + written` until the buffer is
  consumed, then reports the full count. A backend that reports `0` would loop
  forever, so that is a typed error, not a retry. Root is all-or-error
  (`write_all_at`), so it loops once.
- **Error mid-stream**: the call returns `-code` immediately. Bytes already written by
  earlier iterations are on disk (that is what a partial write means), but the
  provider returns an error and does not advance its high-water mark, so the caller
  never believes the whole buffer landed. The handle stays open — a later write or
  `fsync` still works, and `onRelease` still finishes it.
- **No retry across a lost session** for writes (a write may already have landed);
  reads keep the 2a reopen-once behaviour.
- **Error before the fd is handed out** (size unknown, `openProxyFileDescriptor`
  throwing): `finally` calls `nativeDocClose`, which finishes the write handle, so a
  refused open does not leave an unfinished root handle behind.

## The refused network case (review 3a F1)

`DocMode.write` + `RootSpec::Sftp | RootSpec::Smb` → `NotSupported` with

> `writing to a network place is not enabled yet: the positional write path has
> never run against a server`

returned **before `registry.resolve`**, so no connection is attempted. `FS_NET`
documents also never advertise `FLAG_SUPPORTS_WRITE`. Test:
`a_write_open_on_a_network_place_is_refused_before_connecting` (tag-3 location with
an `.invalid` host, so a connection attempt would be visible).

## Quoted verification (the four brief commands)

### 1. Core workspace

```
$ cd /home/comrade/builds/android/blazer-documentsui/rust && nice -n 15 cargo test
...
     Running tests/root_backend.rs (target/debug/deps/root_backend-...)
test positional_write_inside_longer_content_keeps_the_size_and_tail ... ok
test a_daemon_that_speaks_an_older_protocol_is_refused_and_replaced ... ok
...
test result: ok. 0 passed; 0 failed; ... (doc-tests)

EXIT=0    (42 `test result: ok` blocks, 363 tests passed, 0 failed)
$ grep -c 'test result: FAILED' → 0
```

### 2. JNI crate

```
$ cd /home/comrade/builds/android/blazer-documentsui/android/rust-jni && nice -n 15 cargo test
     Running unittests src/lib.rs
test result: ok. 5 passed; 0 failed; ...
     Running tests/doc.rs
test result: ok. 11 passed; 0 failed; ... finished in 0.52s
     Running tests/host_fixtures.rs
test result: ok. 9 passed; 0 failed; ...
EXIT=0    (25 tests)
```

The 11 `doc.rs` tests include: `a_write_handle_truncates_at_open_and_writes_positionally`,
`read_write_mode_overwrites_inside_the_file_without_truncating`,
`append_mode_writes_at_the_end_whatever_the_offset_is`,
`a_write_open_on_a_network_place_is_refused_before_connecting`,
`root_write_mode_persists_its_bytes_when_it_is_closed`,
`closing_a_write_handle_twice_is_a_typed_error`,
`a_read_write_open_of_a_missing_document_creates_nothing`.

### 3. Android unit tests

```
$ cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
> Task :app:test
BUILD SUCCESSFUL in 29s
58 actionable tasks: 58 executed
EXIT=0
```

Parsed from both flavors' JUnit XML: **372 tests, 0 failed, 2 skipped**. The two
skips are the pre-existing env-gated live SFTP test
(`NetBridgeTest.liveLocalSshdIfAvailable`, "set BLAZER_NET_TESTS=1"), one per flavor —
not this task.

### 4. System build

```
$ cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew assembleSystem
> Task :app:lintVitalSystemRelease
> Task :app:packageSystemRelease
> Task :app:assembleSystemRelease
> Task :app:assembleSystem
BUILD SUCCESSFUL in 25s
94 actionable tasks: 12 executed, 82 up-to-date
EXIT=0
```

(The arm64 core + `libblazer_rootd.so` were cross-built earlier in the same chain and
are up to date; `assembleSystem` still built this tree's JNI library, now with
`nativeDocWrite`/`nativeDocFsync`.)

### Red runs (TDD)

- `cargo test --test doc` before the implementation: 30 compile errors — missing
  `blazer_doc_write`/`blazer_doc_fsync`, the `DOC_MODE_*` constants, and the old
  `read_only: bool` signature.
- `./gradlew :app:testDevDebugUnitTest --tests …ProviderWriteRulesTest*`
  before `OpenMode.kt`: `Unresolved reference 'grownSize' / 'errnoForCoreCode' …`.
  (First green attempt also failed one assertion of *my test*: the unit-test
  android.jar zeroes static fields, so `assertEquals(Document.FLAG_SUPPORTS_WRITE, …)`
  compared 0 == 0; the test now restates 512 with the reason.)

## Ownership: what to expect on the device

The provider process runs as the app's uid (**10251** on the installed system
flavor), not 1000; writes into Termux home go through `blazer-rootd` as uid 0 for the
`termux` root (a `SYSTEM_ROOT` kind), and directly as 10251 for `sd`/`dl`.

| Case | Expected owner/mode |
| --- | --- |
| Existing Termux file written in place | **unchanged** — the owner does not change and no create happens. `fs-local`'s `openat` + `O_WRONLY` doesn't touch ownership; `fs-root`'s daemon opens the same path. User/Termux (1000) must still be able to read and write it after our close. |
| Existing `sd`/`dl` file written in place | unchanged (the app has legacy storage access; the kernel fd is the app's own uid but the file's owner stays whatever it was). |
| A *new* file under `fs-root` | not reachable in this task: every write open uses `Create::Never`, so the provider cannot create one. That is 3c's job, and `fs-root`'s inherit rule (owner/mode inherited from the parent directory) is what must make it uid 1000. |
| A *new* file under `sd`/`dl` | also not reachable: `openDocument` does not create, and the local fd has no `MODE_CREATE`. |

So for 3b the only ownership claim that needs checking is "an existing file keeps its
owner", which is what the device test below verifies.

## Device test (next, not run here)

No install and no adb in this task; the probe app should:

1. Pick an **existing** Termux-home file through our provider (Markor open, or the
   probe app with a granted URI) and open it `"rw"`; read it, then write an interior
   slice (`pwrite`-style) through the fd.
2. Ask for `onGetSize` after a write past EOF: it must show the new end; after only an
   interior write it must still show the open size (documented limitation).
3. `fsync`, then close. Check the bytes with a **second** read open of the same
   document, and from Termux (`ssh system@100.69.13.12:8022` — uid 1000): `cat` the
   file and `stat -c '%u %g %a'` it; the owner must be 1000 (existing file) and the
   bytes must match.
4. Kill the consumer between write and close: the fd release path must still finish
   the handle, so the bytes are on disk and the file still exists (this is the
   check for the `fs-root` drop caveat below).
5. Repeat 1 on `sd` (`/storage/emulated/0`) and on `tmp` (`/data/local/tmp`) — the
   latter is a `SYSTEM_ROOT` kind through the daemon as uid 0.
6. A `"w"` (truncating) open on a scratch copy must leave 0 bytes reported and then
   the written content; `"rwt"` must do the same while still readable.
7. The picker must show a file as writable (Save/Edit enabled) for local and root
   kinds, and the provider must **not** offer "New folder"/"New file" anywhere.

## Concerns

1. ~~**`fs-root` deletes an unfinished in-place write.**~~ **Closed by fix round 1**
   (`task-3b-fix1-report.md`): `WriteOpts::in_place` is set by every provider write
   mode, and `fs-root` no longer removes the target of an unfinished or failed
   in-place handle (nor records it as a leftover temp). The job-engine's
   "abort of a new name leaves nothing" contract is unchanged and still tested.
2. **`rust/` edits are tests only, but they are real edits.** The dispatch said "no
   `rust/` edits"; the brief requires the two review-3a gaps, whose fixes live in
   `fs-local/src/tests.rs`, `fs-root/tests/root_backend.rs` and the
   `fake_rootd.rs` fixture. I added only tests/fixtures — no production code, no
   protocol change. Flagging the conflict so the ledger records it.
3. **SFTP/SMB `write_at` is still unexecuted.** The refusal protects 3b, but the
   condition from review 3a F1 stands: one env-gated round-trip (interior overwrite,
   past EOF, cursor after) should run against the Pixel SFTP endpoint or a real share
   before any network root serves write modes.
4. **Proxy-fd modes are device-unverified.** `MODE_WRITE_ONLY`/`MODE_READ_WRITE` on
   `openProxyFileDescriptor` are the documented API, but only `MODE_READ_ONLY` has
   ever run on this phone (2a). If FUSE rejects a write mode or `onWrite`'s offsets
   are not what the docs say, the device test in this report is what finds it — the
   host tests cannot.
5. **Append is emulated by the handle, not by the fd.** A proxy fd opened `"wa"` is
   `MODE_WRITE_ONLY`; every write appends because the native handle was opened
   `O_APPEND` and `write_at` uses the sequential path for it. A caller that seeks and
   rewrites on a `"wa"` fd gets append semantics (as `O_APPEND` would), which is
   correct, but it is a difference from a kernel fd: `lseek` + `write` on a real
   `O_APPEND` fd also appends, so the two agree.
6. **`nativeDocSize` does not grow.** By design it is the size at open; a caller that
   uses `fstat` on the fd gets `onGetSize`'s high-water value, while
   `nativeDocSize`-based checks (none in this code) would see the open size.
7. **Review 3a F4** was simplified rather than kept: `read_error`'s special
   `Unsupported` arm is gone; `FsError::from_io` already maps it to `NotSupported`
   with the trait's own message ("positional read/write unsupported").
