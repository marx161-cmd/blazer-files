# Task 3a brief — positional `write_at` in the core

Project: `/home/comrade/builds/android/blazer-documentsui` (not git; do not initialise).
Plan: `docs/superpowers/plans/2026-11-29-documents-provider.md`, phase 3.
Prerequisite accepted: 2a (roots + proxy fds, read-only) and 2b (picker returns our URIs).

## Why

A `DocumentsProvider` hands out `ParcelFileDescriptor`s; with
`StorageManager.openProxyFileDescriptor` the callback receives `onWrite(offset, size, data)`.
The core's `WriteHandle` is sequential (`Write + finish/sync`) with no positional write, so
a writable proxy fd cannot be built honestly. This task adds the positional write to the
core and nothing else. The provider side (writable proxy fd, create/delete/rename/move,
picker CREATE) is task 3b.

## The change

`rust/crates/fs-backend/src/traits.rs`, `WriteHandle`:

```rust
/// Positional write at `offset`.  Default: unsupported.
fn write_at(&mut self, _offset: u64, _buf: &[u8]) -> std::io::Result<usize> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "positional write unsupported"))
}
```

Mirrors `ReadHandle::read_at`, including the doc comment explaining that the sequential
cursor is untouched by a positional write.

Implement it for every backend that can:

1. **fs-local** (`local.rs`): the write handle owns the file; use `pwrite` (`FileExt`) or
   seek+write with the cursor restored. Must not disturb the sequential cursor, and must
   grow the file correctly when offset > current length.
2. **fs-root** (`client.rs`): the protocol's `OP_WRITE` already carries the offset; the
   client write handle currently advances an internal cursor. Implement `write_at` by
   sending `OP_WRITE` with the requested offset (check what the server does with a
   short/zero write and match the existing error mapping).
3. **fs-net SFTP** (`sftp.rs`) and **SMB** (`smb.rs`): implement if the underlying crate
   offers offset writes; if it does not, leave the default and say so in the report with
   the reason (do not fake it by seeking a sequential stream).
4. **fs-archive**: read-only by nature; leave the default, note it.

No behaviour change to the sequential path: `write()` must keep working exactly as today
(the job engine and `fs-jobs` rely on it).

## Tests

- Trait-level: a backend that does not implement it returns `Unsupported` (use
  `testutil`), proving the default.
- fs-local: write at 0, then at an offset past EOF (gap filled with zeros, size correct),
  then sequential `write()` afterwards still appends at its own cursor, and `finish`
  persists. Also a write at an offset inside existing content overwrites exactly that
  range.
- fs-root: same three cases against the real daemon (`BLAZER_ROOTD_NO_SU` harness the
  crate already uses).
- SFTP/SMB: only if implemented; otherwise no test, with the reason recorded.

## Constraints

- No Android/Kotlin changes at all.
- Do not change `finish`/`sync` semantics, the job engine, or any provider-facing wire
  format.
- Keep the reviewed error mapping (`FsError` voice: `not-found`, `busy`, …); an
  `Unsupported` from a backend must surface as `NotSupported`, not `Io{errno:0}`.

## Verify and quote

```
cd /home/comrade/builds/android/blazer-documentsui/rust && nice -n 15 cargo test
cd /home/comrade/builds/android/blazer-documentsui/android/rust-jni && nice -n 15 cargo test
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew assembleSystem
```

No install, no adb.

## Report

`.superpowers/sdd/documents-provider/task-3a-report.md`: the trait addition, which
backends implement it and which do not (with reasons), the offset/short-write semantics
you ended up with per backend, quoted command output, and — for the reviewer — the cases
most likely to be wrong (offset past EOF, concurrent sequential cursor, `finish` after
positional writes, daemon short writes).
