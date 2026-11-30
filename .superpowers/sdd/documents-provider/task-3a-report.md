# Task 3a report — positional `write_at` in the core

Status: **done**, with one honest deviation from the brief's premise (fs-root
unpacks below) and one flaky test observed once in the unrelated root daemon
suite (details at the end).

Project is not a git repository, so there are no commits; all changes are
working-tree edits under `/home/comrade/builds/android/blazer-documentsui`.

## Files changed

| File | Change |
| --- | --- |
| `rust/crates/fs-backend/src/traits.rs` | new `WriteHandle::write_at` (default `Unsupported`) |
| `rust/crates/fs-backend/src/tests.rs` | test that the default is `Unsupported` on `testutil::MemBackend` |
| `rust/crates/fs-types/src/error.rs` | `FsError::from_io` maps `io::ErrorKind::Unsupported` to `NotSupported` (was `Io { errno: 0 }`); test |
| `rust/crates/fs-local/src/local.rs` | `LocalWrite::write_at` via `FileExt::write_at` (pwrite); refuses when opened `O_APPEND` |
| `rust/crates/fs-local/src/tests.rs` | 3 tests (range overwrite + cursor, past-EOF gap, append refusal) |
| `rust/crates/fs-root/src/proto.rs` | `PROTOCOL_VERSION` 3 → 4; new `OP_WRITE_AT = 0x27` |
| `rust/crates/fs-root/src/server.rs` | `op_write_at` (`write_all_at`), dispatch arm, counted as a filesystem-changing op |
| `rust/crates/fs-root/src/client.rs` | `RootWrite::send_chunk` shared by `write`/`write_at`; `write_at` sends `OP_WRITE_AT`; append refusal |
| `rust/crates/fs-root/tests/root_backend.rs` | 2 tests against the real daemon (cursor + past EOF, append refusal) |
| `rust/crates/fs-net/src/sftp.rs` | `SftpWrite::write_at` using the crate's offset-addressed position |
| `rust/crates/fs-net/src/smb.rs` | `SmbWrite::write_at` using the crate's existing `write_at` |

No Android/Kotlin file was touched. Nothing was installed, no adb was used.

## The trait addition

`rust/crates/fs-backend/src/traits.rs`, `WriteHandle`:

```rust
/// Positional write at `offset`, mirroring [`ReadHandle::read_at`]: the
/// sequential cursor used by [`Write::write`] is not moved.  An offset
/// past the end extends the file (the gap reads as zeros).  A backend that
/// cannot write at an offset keeps this default.
fn write_at(&mut self, _offset: u64, _buf: &[u8]) -> io::Result<usize> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "positional write unsupported"))
}
```

`FsError::from_io` now maps an `Unsupported` `io::Error` (no raw errno) to
`FsErrorKind::NotSupported`, so the default reaches task 3b as
`NotSupported` rather than `Io { errno: 0 }`. This matches, at the core
level, the per-call mapping the JNI already had for `read_at`
(`android/rust-jni/src/doc.rs::read_error`).

## The fs-root deviation: `OP_WRITE` did **not** carry an offset

The brief says the protocol's `OP_WRITE` already carries the offset. It does
not. The current frame is `u32 handle | data` and the daemon does a plain
`write_all` on the file's cursor (`server.rs::op_write`); there is no seek op
and no other offset field. The client also had no cursor field at all.

Writing at an offset therefore required a protocol change. I chose the
**additive** form so the sequential path stays byte-for-byte identical:

- new `OP_WRITE_AT = 0x27`: `u32 handle | u64 offset | data`;
- `OP_WRITE` is untouched; `RootWrite::write` still sends exactly what it
  sent before (`send_chunk(OP_WRITE, None, buf)`), same accounting, same
  error mapping;
- `PROTOCOL_VERSION` 3 → 4. The `OP_HELLO` handshake compares the version for
  exact equality, so any protocol addition requires a bump; a v3 daemon and a
  v4 client now fail loudly at handshake instead of the client sending an
  opcode the daemon does not know. Client and daemon ship together (Gradle
  builds `libblazer_rootd.so` from the same tree), so this is a matched pair;
  the Android build below rebuilt both.

This is the one point a reviewer should weigh: if the intended design was to
extend `OP_WRITE` with an offset instead of adding an opcode, the wire
behaviour is equivalent but the sequential `write()` would then have to
maintain a client-side cursor (it currently does not).

## Per-backend semantics

| Backend | Implemented | Offset / short-write semantics |
| --- | --- | --- |
| fs-local | yes | `FileExt::write_at` = `pwrite`. Cursor untouched; offset past EOF zero-fills the gap; returns the kernel's byte count (may be short; callers loop). Refused with `Unsupported` if the handle was opened with `O_APPEND`, because Linux `pwrite` appends on such an fd regardless of the offset — faking it would be a lie. |
| fs-root | yes | New `OP_WRITE_AT`; the daemon uses `write_all_at` (all bytes or an error), matching `OP_WRITE`'s `write_all`. Offset past EOF extends with zeros; the daemon's sequential file cursor is not moved. `finish`'s size/hash check still counts **bytes sent**, in send order, on both sides, so overlapping/positional writes verify consistently (the reported "size" is bytes written, not final file size; that was already the case for the sequential path). Refused with `Unsupported` for append handles for the same Linux `O_APPEND`+`pwrite` reason. |
| fs-net SFTP | yes | `russh-sftp`'s `File` is offset-addressed (`SSH_FXP_WRITE` carries the offset; `File` keeps it in a local position field and `AsyncSeek::Start` is a local assignment, no round trip). `write_at` saves the position, seeks to the offset, writes one chunk, restores the position. Writes already queued by `poll_write` captured their offsets, so the restore cannot move them. Returns the crate's chunk count (may be short). A failed positional write aborts the handle, like a failed sequential write. |
| fs-net SMB | yes | The `smb` crate already exposes positional `File::write_at` (the sequential impl uses it with its own `pos`). `write_at` calls it directly with the requested offset; `pos` is untouched. Chunked at `SMB_CHUNK`, may return short. |
| fs-archive | no (by nature) | `open_write` fails with `ReadOnly`; there is no writable handle to extend. Default left in place. |
| testutil `MemWrite` | no, on purpose | It is the backend used to prove the default answers `Unsupported`; implementing it would remove that proof. |

## Tests added

- `fs-backend`: `tests::write_at_default_is_unsupported_on_a_backend_without_it`
  — `MemBackend`/`MemWrite` keeps the default; error kind is `Unsupported`.
- `fs-types`: `error::tests::an_unsupported_io_error_is_not_supported_not_errno_zero`
  — `from_io` gives `NotSupported`, and a real errno (95) still does.
- `fs-local`:
  - `tests::write_at_overwrites_a_range_and_keeps_the_sequential_cursor`
    — sequential `hello`, positional `HELLO` at 0, positional `XY` at 10,
    sequential `!` lands at cursor 5, `finish` persists
    `HELLO!\0\0\0\0XY` (12 bytes);
  - `tests::write_at_past_eof_fills_the_gap_with_zeros` — offset 8 from an
    empty handle gives a 12-byte file, 8 zeros then `tail`;
  - `tests::write_at_on_an_append_handle_is_unsupported`.
- `fs-root` (against the real `blazer-rootd`, `RootBackend::direct` harness
  the crate already uses, no `su`):
  - `positional_write_keeps_the_cursor_and_grows_past_eof` — same three-case
    sequence as fs-local plus the positional-only past-EOF file;
  - `positional_write_on_an_append_handle_is_unsupported`.
- SFTP/SMB: implemented, but **no automated test added**. There is no hermetic
  SFTP or SMB server in the tree; the only suites are env-gated live tests
  (`sftp_live.rs`, `sftp_phone.rs`, `sftp_real.rs`, `smb_real.rs`), all of
  which skip here. Per scope (core only, no device work) I did not add a live
  test that I cannot run. This is the remaining verification gap.

## Quoted commands

### 1. Core workspace

```
$ cd /home/comrade/builds/android/blazer-documentsui/rust && nice -n 15 cargo test
...
     Running unittests src/lib.rs (target/debug/deps/fs_backend-...)
test result: ok. 40 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.06s
     Running unittests src/lib.rs (target/debug/deps/fs_local-...)
test result: ok. 47 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 4.39s
     Running unittests src/lib.rs (target/debug/deps/fs_net-...)
test result: ok. 26 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
     Running tests/root_backend.rs (target/debug/deps/root_backend-...)
test result: ok. 21 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.69s
     Running tests/review14.rs (target/debug/deps/review14-...)
test result: ok. 12 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 4.92s
     Running unittests src/lib.rs (target/debug/deps/fs_types-...)
test result: ok. 22 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
...
exit=0   (42 `test result: ok` blocks, 0 failed)
```

The full run was executed twice; the second run is the one quoted above
(`/tmp/opencode/rust-test2.log`, exit 0). The first run had one failure in an
unrelated flaky test, documented under "Concerns".

Targeted confirmation of the new tests:

```
test tests::write_at_default_is_unsupported_on_a_backend_without_it ... ok
test tests::write_at_on_an_append_handle_is_unsupported ... ok
test tests::write_at_overwrites_a_range_and_keeps_the_sequential_cursor ... ok
test tests::write_at_past_eof_fills_the_gap_with_zeros ... ok
test error::tests::an_unsupported_io_error_is_not_supported_not_errno_zero ... ok
test positional_write_on_an_append_handle_is_unsupported ... ok
test positional_write_keeps_the_cursor_and_grows_past_eof ... ok
```

### 2. JNI crate

```
$ cd /home/comrade/builds/android/blazer-documentsui/android/rust-jni && nice -n 15 cargo test
     Running unittests src/lib.rs (target/debug/deps/blazer_fs_core-...)
test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
     Running tests/doc.rs (target/debug/deps/doc-...)
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.52s
     Running tests/host_fixtures.rs (target/debug/deps/host_fixtures-...)
test result: ok. 9 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.44s
exit=0
```

### 3. Android unit tests

```
$ cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
> Task :app:cargoNdkArm64
   Compiling fs-root v0.1.0 (/home/comrade/builds/android/blazer-documentsui/rust/crates/fs-root)
   Compiling blazer-fs-jni v0.1.0 (/home/comrade/builds/android/blazer-documentsui/android/rust-jni)
    Finished `release` profile [optimized + debuginfo] target(s) in 20.77s
...
> Task :app:test
BUILD SUCCESSFUL in 59s
58 actionable tasks: 58 executed
```

### 4. System build

```
$ cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew assembleSystem
> Task :app:cargoNdkArm64
    Finished `release` profile [optimized + debuginfo] target(s) in 0.46s
     Copying libraries to /home/comrade/builds/android/blazer-documentsui/android/app/build/rustJniLibs
...
> Task :app:assembleSystem
BUILD SUCCESSFUL in 4s
94 actionable tasks: 12 executed, 82 up-to-date
```

`app/build/rustJniLibs/arm64-v8a/libblazer_rootd.so` was regenerated
(02:39), so the shipped daemon speaks protocol v4. Nothing was installed.

## For the reviewer: the cases most likely to be wrong

1. **Offset past EOF.**
   - fs-local: `pwrite` extends and zero-fills; asserted (size 12, 8 zeros,
     `tail`), plus the explicit size check before `finish`.
   - fs-root: the daemon uses `write_all_at` on the same fd; asserted
     through the real daemon. Watch the `finish` hash/size check: it counts
     bytes, not file size, so a positional write inside the file makes the
     daemon's "size" larger than the file. Both sides compute the same
     number, so `finish` passes; do not read that reply as the file size.
   - SFTP: server-side extension on write past EOF is SFTP-server behaviour
     (most zero-fill); **not executed here**.
   - SMB: server extends on write past EOF; **not executed here**.

2. **Concurrent sequential cursor.**
   - Local: `pwrite` never moves the fd offset; asserted by the sequential
     `!` landing at 5 after two positional writes.
   - Root: the daemon's file cursor is not touched by `write_all_at`; same
     assertion through the daemon.
   - SFTP: the cursor is restored around a single `poll_write`; writes
     already queued carry their offsets. Not executed against a server; the
     risk is a future crate change that makes `poll_write` read `pos` at
     ack time instead of call time.
   - SMB: `SmbWrite::pos` is only touched by `write`; `write_at` uses the
     crate's offset parameter directly.
   - Append handles are refused rather than silently appending (local and
     root), because Linux `pwrite` ignores the offset on an `O_APPEND` fd.

3. **`finish` after positional writes.**
   - Root: `finish` still compares `written` and the blake3 hash accumulated
     in call order on both sides. Positional writes to *different* offsets
     keep the same order on the wire, so the hash matches; overlapping writes
     hash both payloads in order and both sides count them. `sync()` is
     unchanged.
   - Local: `finish` is still `fsync`; positional writes are on the same fd,
     so they are included.
   - SFTP: `finish` drains the pipelined acks and syncs; a positional write
     that failed is reported there, as with sequential writes.

4. **Daemon short writes.**
   - `OP_WRITE_AT` uses `write_all_at`, so a short kernel write is retried
     by the daemon; the client accepts the full chunk. This matches
     `OP_WRITE`'s `write_all`. If the daemon ever has to switch to a raw
     `write_at`, the reply must carry the true count and the client must stop
     assuming `min(len, CHUNK)`.
   - fs-local and the SFTP/SMB handles do return short counts, per
     `write_at`'s contract; task 3b must loop (`write_all`-style) or retry,
     not assume the whole buffer was written.

## Concerns / notes

- **Protocol version bump**: see the deviation section. Client and daemon
  must be updated together; the version check makes a mismatch a typed
  protocol error rather than silent misbehaviour. `assembleSystem` rebuilt
  both from this tree.
- **Flaky existing test**: the first full `cargo test` run failed
  `fs-root tests/review14.rs::a_daemon_whose_output_closed_is_restarted`
  (`four calls were all served by one daemon whose output is closed`).
  It passed in the earlier `cargo test -p fs-root` run, three isolated
  reruns, and the second full run quoted above. It exercises the fake
  daemon's closed-stdout restart, touches no write handle and no protocol
  constant, so it is not caused by this task; recorded because it was red in
  a run.
- SFTP/SMB were implemented against the crates but are unexercised by this
  task's tests (no hermetic server; live suites env-gated). A follow-up with
  the Pixel SFTP endpoint or a real SMB share should round-trip one file
  with an interior overwrite and a past-EOF write before task 3b relies on
  them.
- `FsError::from_io`'s new `Unsupported → NotSupported` branch is broader
  than write_at; it is the core-level version of what the JNI did only for
  `read_at`. No test or caller depended on `Unsupported` becoming
  `Io { errno: 0 }`.
