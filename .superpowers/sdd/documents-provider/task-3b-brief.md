# Task 3b brief — writable proxy fds in the provider

Project: `/home/comrade/builds/android/blazer-documentsui` (not git).
Plan: `docs/superpowers/plans/2026-11-29-documents-provider.md`, phase 3.
Accepted: 2a (read-only roots + proxy fds), 2b (picker URIs), 3a (core `write_at`,
`OP_WRITE_AT`, protocol v4).

## Goal

`openDocument` returns a writable, seekable `ParcelFileDescriptor` for our published
documents, so another app can write through the provider. This task is the fd only:
no create/delete/rename/move, no picker CREATE, no directory create flags — those are 3c.

## Files (expected)

- `android/rust-jni/src/doc.rs` (+ `src/abi.rs`, `src/jni_bridge.rs`, `NativeBridge.kt`)
- `android/app/src/main/java/dev/blazer/files/provider/ProviderIo.kt`
- `android/app/src/main/java/dev/blazer/files/provider/BlazerDocumentsProvider.kt`
- tests in `android/rust-jni/tests/doc.rs` and any host-testable provider helper

Do not touch the picker, `DocIds`, `DocUri`, the manifest, or the core (`rust/`) in this
task.

## JNI surface (extend, do not break)

```
nativeDocOpen(ctx, location, mode: Int) -> Long   // 0 read, 1 write(truncate), 2 read+write, 3 append
nativeDocRead(handle, offset, buf) -> Int          // unchanged
nativeDocWrite(handle, offset, buf) -> Int         // new: bytes written, <0 = error
nativeDocSize(handle) -> Long                      // for writes: current size at open
nativeDocFsync(handle) -> Int                      // new: flushes without closing
nativeDocClose(handle) -> Int                      // must finish()/close the write handle
```

- `nativeDocOpen` with a write mode opens the backend's `WriteHandle` (`WriteOpts` with
  the matching `Create`/`truncate`/`append`), read+write opens **both** handles.
- `nativeDocWrite` uses `WriteHandle::write_at` (3a). A backend that does not support it
  must surface `NotSupported` — and, per review 3a F1, **`FS_NET` must be refused for
  write modes in this task** (its `write_at` has never been executed against a server),
  with a clear message.
- `nativeDocClose` calls `finish()` on a write handle (the core's "content is complete"
  contract: fsync/upload completion) and closes the read handle. A close without writes
  must not truncate anything.
- No panic across FFI; same `guard`/error conventions as the existing functions.

## Provider

- `openDocument` accepts `"r"`, `"w"`, `"wt"`, `"rw"`, `"wa"`, `"rwt"`:
  - local roots keep real `ParcelFileDescriptor.open` fds with the matching mode;
  - root roots use `ProviderIo.open(location, mode)` → proxy fd with a callback that
    implements `onRead` **and** `onWrite`/`onFsync` for the modes that allow them.
- `onGetSize` for a writable fd: the size at open, raised to the high-water mark when a
  write extends past it (`max(openSize, offset + written)`), so a caller that appends and
  asks for the size sees the growth. Document that a *shrink* or a partial overwrite is
  not visible through `onGetSize` until reopen.
- Errors from `onWrite` must reach the caller: throw `ErrnoException(EIO)` (or the errno
  from the typed core error when it maps cleanly) — never swallow and never report a
  short write as success.
- `onRelease` closes exactly once (write handle finished, read handle closed). A caller
  that crashes must still leave the file flushed by `finish`.
- Flags: files get `Document.FLAG_SUPPORTS_WRITE` **only when the provider can actually
  serve a write** (local + root kinds; not `FS_NET`). Do **not** advertise
  `FLAG_DIR_SUPPORTS_CREATE` yet — 3c adds create and the flag together.
- Keep the read-only paths behaving exactly as today.

## Ownership (device check, not code)

Writing through the provider into Termux home must leave the file usable by Termux
(uid 1000): an existing file keeps its owner; `fs-root`'s inherit rule is what makes a
*new* file right, which is 3c's problem. Say in the report what you expect for each case.

## Tests

- `android/rust-jni/tests/doc.rs`: open-write / write_at / fsync / close over local
  (create a temp file, write at 0 and past EOF, read it back through a read handle);
  read+write mode on the same file; write mode refused for `FS_NET`; close after writes
  leaves the content flushed; double close is a typed error.
- Provider-side pure logic (mode mapping, flags, high-water size) in a host-testable
  helper with tests.
- Also close the two minor gaps from review 3a: a local `write_at(2, "LL")` inside a
  longer file (size and tail unchanged) and a fake-daemon `wrong_hello` test asserting a
  v3 daemon is refused with a `Protocol` error and the session torn down. (F4: the
  `Unsupported` arm in `doc.rs::read_error` may be simplified.)

## Verify and quote

```
cd /home/comrade/builds/android/blazer-documentsui/rust && nice -n 15 cargo test
cd /home/comrade/builds/android/blazer-documentsui/android/rust-jni && nice -n 15 cargo test
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew assembleSystem
```

No install, no adb.

## Report

`.superpowers/sdd/documents-provider/task-3b-report.md`: the mode mapping table, the fd
callback's read/write/size/close semantics, what happens on a partial write or an error
mid-stream, the refused net case, quoted results, and what the device test should try
(write to an existing Termux file from the probe app, read it back, check the owner).
