# Task 3b fix round 1 — in-place writes must never remove the file

Status: **done**. All four brief commands pass; no install, no adb. No commits (the
project is not a git repository); working-tree edits only.

## The hazard, restated

`fs-root` implements "drop without `finish` = abort leaves nothing":
`RootWrite::drop` queues `OP_CLOSE_WRITE` **and** `OP_REMOVE` for the handle's path
(`client.rs`), and a *failed* `finish` also ends in `Drop`. The client additionally
records every open write path in `Conn::unfinished` and removes those paths when a
new session starts ("drop temp files a previous session left behind").

That is correct for the job engine, which writes a copy under a **new** name. Task
3b's provider opens **existing** documents in place, so either path would delete the
user's file. Both are now closed.

## The API change

`fs-backend/src/traits.rs`, `WriteOpts`:

```rust
pub struct WriteOpts {
    pub create: Create,
    pub truncate: bool,
    pub append: bool,
    pub mode: Option<u32>,
    /// The target already existed and is being modified **in place**, so an
    /// unfinished handle must never remove it.
    pub in_place: bool,
}
```

- `Default`, `create_new()`, `truncate_existing()` set `in_place: false` (the
  job-engine contract is unchanged).
- New helper `WriteOpts::in_place_existing()`: `Create::Never`, no truncate, no
  append, `in_place: true` — the shape a provider open uses.
- The flag is **client-side only**: `proto::encode_write_opts` does not put it on
  the wire and `decode_write_opts` yields `in_place: false`. The daemon's
  create/truncate/append behaviour is identical; encoding it would need a protocol
  bump for no gain. Documented at both functions.
- Every `WriteOpts { … }` literal in the workspace (13 files: fs-jobs engine,
  fs-local/fs-root/fs-archive/fs-net tests, archive example, transfer helper,
  fs-root copy helper) now states `in_place: false` explicitly, so a future reader
  sees the choice rather than a default.

## Which backends changed

| Backend | Removes on abort? | Change |
| --- | --- | --- |
| **fs-root** (`client.rs`) | yes — `Drop` queues `OP_REMOVE`, and new sessions remove paths from `Conn::unfinished` | **Fixed twice**: `open_write` does **not** push an in-place path into `unfinished` (so a session restart cannot delete it), and `RootWrite::drop` only queues `OP_REMOVE` when `!self.finished && !self.in_place`. `finish()` is untouched (same flush/verify/close). |
| **fs-local** (`local.rs`) | **no** — `LocalWrite` has no `Drop`; aborting just closes the fd and leaves the bytes already written | nothing to do |
| **fs-net** SFTP (`sftp.rs`) | **no** — `SftpWrite` aborts the *handle* on error, never deletes the target; `finish` syncs and shuts down | nothing to do |
| **fs-net** SMB (`smb.rs`) | **no** — `SmbWrite` closes a `FileGuard`; a failed `finish` returns without deleting | nothing to do |
| **fs-archive** | `open_write` fails `ReadOnly` | nothing to do |
| **testutil `MemWrite`** | no — writes land only in `finish` | nothing to do |

## The provider passes `in_place = true`

`android/rust-jni/src/doc.rs`: the previously inline `WriteOpts` is now
`DocMode::write_opts()`, which always sets `in_place: true` and `Create::Never` (a
provider open names a document that exists; creating one is `createDocument`, 3c).
Every provider write mode goes through it: `w`, `wt`, `rw`, `wa`, and also `rwt`
(the dispatch named four; `rwt` is the same in-place open with truncation, so it
must carry the flag too — it would otherwise truncate the file and then delete it on
a close failure).

No Kotlin change was needed: the provider still calls `nativeDocOpen` with the same
mode codes, and the flag is decided where the handle is built.

## The tests

`rust/crates/fs-root/tests/root_backend.rs`, against the real daemon
(`RootBackend::direct(CARGO_BIN_EXE_blazer-rootd)`):

1. **`an_in_place_write_dropped_without_finish_keeps_the_existing_file`** — existing
   `0123456789`, `in_place: true`, `write_at(2, "LL")`, drop without `finish`. A
   follow-up `stat` flushes the drop's pending queue (so a stray `OP_REMOVE` would
   run before the reply — deterministic, no sleep), then asserts the file exists with
   `01LL456789`.
2. **`a_failed_in_place_finish_keeps_the_existing_file`** — the failed-`finish` path,
   forced cheaply with a cancelled token: `write_at(0, "ab")` lands, `cancel()` makes
   `wait_frame` return `Interrupted` from `finish`, so the box is dropped with
   `finished == false`. The file must still exist with `ab23456789`.
3. **`write_without_finish_leaves_no_partial_target`** (pre-existing, unchanged) still
   proves the other direction: a `create_new()` handle dropped without `finish` on a
   *new* name is removed — the job-engine contract.
4. `android/rust-jni/src/doc.rs` unit test
   **`provider_write_modes_are_in_place_and_never_create`** pins that every provider
   write mode yields `in_place: true` and `Create::Never`, so a later refactor cannot
   drop the flag silently. Also `mode_codes_are_the_bridge_contract` for 0-4 and the
   unknown-code refusal.

Why no fs-local failed-finish test: `LocalWrite::finish` is one `fsync`; forcing it to
fail needs an injected fault that the crate does not have, and there is no removal
path there to exercise in the first place.

## Quoted results

### 1. Core workspace

```
$ cd /home/comrade/builds/android/blazer-documentsui/rust && nice -n 15 cargo test
...
     Running tests/root_backend.rs (target/debug/deps/root_backend-...)
running 25 tests
test an_in_place_write_dropped_without_finish_keeps_the_existing_file ... ok
test a_failed_in_place_finish_keeps_the_existing_file ... ok
test write_without_finish_leaves_no_partial_target ... ok
...
test result: ok. 25 passed; 0 failed; 0 ignored; ... finished in 3.07s

EXIT=0    (42 `test result: ok` blocks, 365 tests passed, 0 failed)
```

### 2. JNI crate

```
$ cd /home/comrade/builds/android/blazer-documentsui/android/rust-jni && nice -n 15 cargo test
     Running unittests src/lib.rs
test result: ok. 7 passed; 0 failed; 0 ignored; ...      # +2: doc.rs unit tests
     Running tests/doc.rs
test result: ok. 11 passed; 0 failed; 0 ignored; ... finished in 0.53s
     Running tests/host_fixtures.rs
test result: ok. 9 passed; 0 failed; 0 ignored; ...
EXIT=0    (27 tests)
```

### 3. Android unit tests

```
$ cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
> Task :app:cargoNdkArm64
   Compiling blazer-fs-jni v0.1.0 (...)
    Finished `release` profile [optimized + debuginfo] target(s) in 4.79s
     Copying libraries to .../android/app/build/rustJniLibs
...
> Task :app:test
BUILD SUCCESSFUL in 28s
58 actionable tasks: 58 executed
EXIT=0
```

JUnit XML, both flavors: **372 tests, 0 failed, 2 skipped** (the pre-existing
env-gated live-SFTP test, one per flavor). The earlier run in this round compiled the
whole core for arm64 (`fs-backend`, `fs-archive`, `fs-local`, `fs-net`, `fs-query`,
`fs-root`, `fs-jobs`) and rebuilt `libblazer_rootd.so`, so the shipped daemon carries
the fix.

### 4. System build

```
$ cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew assembleSystem
> Task :app:cargoNdkArm64
    Finished `release` profile [optimized + debuginfo] target(s) in 0.48s
     Copying libraries to .../android/app/build/rustJniLibs
> Task :app:assembleSystem
BUILD SUCCESSFUL in 16s
94 actionable tasks: 13 executed, 81 up-to-date
EXIT=0
```

## Remaining paths where an in-place write could still destroy the file

Enumerated and checked; none is silent deletion by the core:

1. **`"w"` / `"wt"` / `"rwt"` truncate at open — by request.** If the consumer dies
   right after opening, the file is 0 bytes. That is the mode it asked for (the same
   as `O_TRUNC` on a kernel fd), not an abort rule; `"rw"`/`"wa"` do not truncate. The
   provider never opens `MODE_TRUNCATE` on the proxy fd, so there is exactly one
   truncation, in `open_write`.
2. **A backend that removes on abort and does not honour `in_place`.** Only `fs-root`
   has such a rule today, and it now honours the flag on both paths (`Drop` and
   `unfinished` on restart). Any future backend with the same rule must read the flag
   — it is documented on the field, which is the enforcement this type can offer.
3. **The provider process being killed.** Nothing in the process runs then, so nothing
   removes the file: the daemon pipe closes, the daemon exits, and (because the path
   was never registered as unfinished) a later session in a new provider process does
   not remove it either. The last writes may not be `finish`ed, so the content is
   whatever reached the daemon — it is not deleted.
4. **A *create* flow (phase 3c)** will create the file first and then open it for
   write; that write is still an in-place write of a file the caller now owns, so it
   must keep `in_place: true`. If 3c ever writes a temp name and renames, the temp
   handle is *not* in place and the job-engine rule applies to it instead.

The main 3b report's concern #1 is closed by this round.
