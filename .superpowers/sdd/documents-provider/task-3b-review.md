# Task 3b review — writable proxy fds in the provider

Reviewed: brief `.superpowers/sdd/documents-provider/task-3b-brief.md`, reports
`task-3b-report.md` and `task-3b-fix1-report.md`, diff `review-phase3b.diff`
(2423 lines, current tree vs `/tmp/opencode/snap-phase3b`). Read-only: I changed
nothing in the repo. My probes live in a throwaway copy under
`/tmp/opencode/cur` (see "probes" below) and were not added to the tree.

## Verdicts

- **Spec compliance: MET.** Every clause of the brief is present and I could
  falsify none of them: six modes, `nativeDocWrite` on 3a's `write_at`,
  `nativeDocFsync`, `finish()` on close, high-water `onGetSize`,
  `FLAG_SUPPORTS_WRITE` on files only, `FS_NET` refused before any resolve, the
  two 3a gap tests, and the fix round's `in_place` rule. Two deviations, both
  disclosed and justified (below).
- **Code quality: ACCEPTABLE.** One important edge-case destructor path (F1),
  one required test missing (F2), one red suite that is not this diff's fault
  (F3). I found no bug in the read/write/size/close contract the task is about.

**Decision: ACCEPT 3b.** F1 and F2 are recorded as carried items for 3c's round
(they touch the same truncate-order code 3c's `createDocument` will build on).
They do not block 3b's device acceptance: F1's trigger is not reachable on any
path this device uses today, and F2's behaviour is correct — I proved it with a
probe rather than taking the report's word for it.

I did not re-run the device probe (this review is read-only, no adb); I take the
controller's `OPEN_DOCUMENT` run as given, and it is consistent with the code:
`"w"` on a termux file, owner `system` afterwards, 17 bytes of content — that is
`open_write` with `Create::Never` + `in_place` and a truncating open, not a
create-and-rename.

## What I re-ran (my runs, not the reports')

Box load at the time: `03:38 up 6 days, load average: 41.85, 46.42, 38.34`
on 12 cores (the user's renderer + three `derive_stem_bands_lib.py`). This
explains F3.

### 1. `cd rust && nice -n 15 cargo test` — **red, one test**

```
$ cd rust && nice -n 15 cargo test
...
test result: FAILED. 47 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 31.73s
error: test failed, to rerun pass `-p fs-jobs --lib`

---- tests::c1_deep_tree_copy_and_delete_are_iterative stdout ----
thread 'tests::c1_deep_tree_copy_and_delete_are_iterative' panicked at crates/fs-jobs/src/tests.rs:57:5:
job did not reach the expected state, last: Some(2), error: None
```

Re-run with `--no-fail-fast`: same single failure, every other `test result: ok`
block green (42 blocks). The same test alone passes (`1 passed … finished in
37.73s`). It is a 30 s `wait_finished` timeout in a pre-existing test, not an
assertion about content (F3).

### 2. `cd android/rust-jni && nice -n 15 cargo test` — green

```
test result: ok. 7 passed; 0 failed; ...        # unittests src/lib.rs
     Running tests/doc.rs
test result: ok. 11 passed; 0 failed; ... finished in 0.80s
     Running tests/host_fixtures.rs
test result: ok. 9 passed; 0 failed; ... finished in 0.55s
test result: ok. 0 passed; 0 failed; ...        # doc-tests
```

27 tests, 0 failed — matches the fix report.

### 3. `cd android && nice -n 15 ./gradlew test --rerun-tasks` — green

```
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
> Task :app:test
BUILD SUCCESSFUL in 1m 56s
58 actionable tasks: 58 executed
```

Parsed from both flavors' JUnit XML: `file 26, tests 186, failures 0, errors 0,
skipped 1` per flavor (the env-gated `NetBridgeTest.liveLocalSshdIfAvailable`).
The new tests really ran: `ProviderWriteRulesTest` 8/8 ok, `DocBridgeTest` 5/5
ok including `writesPositionallyThroughTheJniGlue`, `DocumentRowValuesTest` 4/4.

### 4. Targeted re-runs of the tests this task is about

```
$ cargo test -p fs-root --test root_backend in_place
test an_in_place_write_dropped_without_finish_keeps_the_existing_file ... ok
test a_failed_in_place_finish_keeps_the_existing_file ... ok
test result: ok. 2 passed; 0 failed; ...

$ cargo test -p fs-root --test root_backend older_protocol
test a_daemon_that_speaks_an_older_protocol_is_refused_and_replaced ... ok
test result: ok. 1 passed; 0 failed; ...

$ cargo test -p fs-local --lib write_at_inside_longer
test tests::write_at_inside_longer_content_keeps_the_size_and_the_tail ... ok
test result: ok. 1 passed; 0 failed; ...
```

### 5. My probes (in `/tmp/opencode/cur`, a copy of the tree, not the repo)

```
$ cargo test --test probe_close
test close_without_writing_keeps_local_content ... ok
test close_without_writing_keeps_root_content_and_leaves_no_remove ... ok   # rw and wa
test root_rw_close_without_fsync_flushes_the_bytes ... ok
test root_truncating_open_then_close_is_zero_bytes ... ok
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.30s

$ cargo test --test probe_root_extra
test root_append_mode_writes_through_the_daemon ... ok
test root_rw_handle_reads_its_own_write ... ok
test result: ok. 2 passed; 0 failed; ...

$ cargo test --test probe_trunc_fail -- --nocapture
rwt open on a write-only file: handle=-6 error="access-denied: …/writeonly.txt" bytes-left=Ok(0)
```

## Findings

### F1 — important — a truncating open that fails afterwards empties the file

`android/rust-jni/src/doc.rs:158-190` (the write half is opened, and the file
truncated, before the read half and before the size is resolved);
`android/app/src/main/java/dev/blazer/files/provider/ProviderIo.kt:150-172` (the
proxy fd is created after the truncation, and `finally` closes/finishes on any
failure).

Concrete failing scenario: `openDocument(uri, "rwt")` on an existing 10-byte
root-kind file. `open_write` truncates it, then `open_read` fails — the daemon is
at `MAX_HANDLES = 256` (`fs-root/src/server.rs:376,515` replies `Busy`), or
`open_read_strict` refuses the node, or the path vanished. The caller gets an
error, the file is **0 bytes**. Same shape for `"w"`/`"wt"` and `"rw"`: whatever
fails after the truncation (the size resolution, or
`openProxyFileDescriptor` throwing) leaves the file emptied by an open that
reported failure. A kernel `open(O_TRUNC)` never does this: permissions and fd
table are checked before the truncation.

Proven by: **my probe**, not a repo test —
`rwt open on a write-only file: handle=-6 error="access-denied: …/writeonly.txt"
bytes-left=Ok(0)` (10-byte file, came back empty). Reachability is otherwise by
reading: `openLocal` for the LOCAL kind uses a real kernel fd, so today only the
daemon route (termux/root/tmp/apps) can reach the read-open failure, and the
daemon runs as uid 0, so in practice the trigger is the 256-handle cap or the fd
creation — narrow, hence "important", not "critical". The device evidence in the
ledger (`"w"` on a termux file) took the happy path and does not cover it.

One-line fix: in `DocHandle::open`, open the read half first and set the size to
`Some(0)` when `mode.truncate`, then open the truncating write half last; the
only remaining post-truncation failure is the fd creation in `ProviderIo`.

### F2 — minor — the brief's "A close without writes must not truncate anything" has no test

`android/rust-jni/tests/doc.rs` (new tests from line 229 on). The brief lists it
explicitly (brief lines 42-43); the tree tests the truncating close
(`closing_a_write_handle_twice_is_a_typed_error`) but never a `rw`/`wa` close
with zero writes on an existing file. Two more root halves of the same contract
are also only local-tested: read-after-write on a `rw` handle, and an append
write through the daemon.

Proven by: reading the test list; **behaviour is correct** — my probes pass for
local `rw`, root `rw`, root `wa` (content and existence kept) and root
`rw` write-without-fsync (bytes flushed by `finish` on close).

One-line fix: lift `probe_close.rs`'s `close_without_writing_keeps_root_content_and_leaves_no_remove`
and `probe_root_extra.rs`'s two tests into `android/rust-jni/tests/doc.rs`.

### F3 — minor, environmental (not this diff) — `cargo test` is red on this box

`rust/crates/fs-jobs/src/tests.rs:1283` (`c1_deep_tree_copy_and_delete_are_iterative`)
times out in the full binary (3/3 runs, 31.8/32.2/31.7 s against a 30 s
`wait_finished`), and passes alone. The diff's only touch in that crate is
`fs-jobs/src/engine.rs:1307` adding `in_place: false`, which is the value the old
`Default` already produced, and `fs-jobs/src/tests.rs` is byte-identical to the
snapshot. To prove it: I built the **pre-3b snapshot** separately
(`/tmp/opencode/presnap-rust`, vendor linked, own target dir) and it fails the
same way, same panic:

```
$ cd /tmp/opencode/presnap-rust && cargo test -p fs-jobs --lib
thread 'tests::c1_deep_tree_copy_and_delete_are_iterative' panicked at crates/fs-jobs/src/tests.rs:57:5:
job did not reach the expected state, last: Some(2), error: None
test result: FAILED. 47 passed; 1 failed; ... finished in 31.57s
```

So: not caused by 3b, and the report's "0 failed" is true of a quieter box, not
of this one. Nothing to fix in 3b; the test wants a load-independent timeout or a
smaller depth.

## The attack list, item by item

- **Lifetime (`rw`: write handle + read handle; `onRelease` once; `finish()` on
  close even with no writes; close-without-write must not truncate or remove).**
  `doc.rs:363-382` takes the writer out of its `Mutex<Option<…>>` so `finish`
  runs exactly once, then drops the read handle; `ProviderIo.kt:271-289` zeroes
  the handle before closing, so a second `onRelease` is a no-op and the first one
  finishes the write handle. `LocalWrite::finish` is one `fsync` and the daemon's
  `OP_FINISH` (`fs-root/src/server.rs:534`) is `sync_all` + counters — neither
  truncates. Close-without-write keeps content and the file: proven by probe
  (local `rw`, root `rw`, root `wa`).
- **`in_place` on every provider write path; new-name/abort contract intact.**
  One construction site (`DocMode::write_opts`, `doc.rs:88-97`), always
  `in_place: true`, `Create::Never`; pinned by
  `provider_write_modes_are_in_place_and_never_create`. The engine path is
  untouched and its contract is still pinned by
  `write_without_finish_leaves_no_partial_target` (passes). `fs-root` skips both
  destructive routes for an in-place handle: the `Drop` `OP_REMOVE`
  (`client.rs:1777`) and registration in `Conn::unfinished`
  (`client.rs:1157`), the latter being what a restarted session would have used.
- **Other backends that remove on drop.** Read: fs-local has no `Drop` on
  `LocalWrite` (`local.rs:1074-1093`); fs-net SFTP `finish` only syncs/shuts down
  (`sftp.rs:1465`), SMB's `FileGuard::drop` only closes (`smb.rs:209-219`);
  fs-archive refuses writes; `MemWrite` writes in `finish`. `fs-root` was the
  only one, and it now honours the flag.
- **Partial writes and errors.** `DocHandle::write_at` (`doc.rs:297-336`) loops
  at `offset + done`, treats a 0-byte backend answer as a typed error, and
  returns either the whole buffer or an error. `onWrite` (`ProviderIo.kt:242-263`)
  throws the mapped errno on `n < 0` and `EIO` on `n != want` — never a short
  write reported as success. `reportedSize` is only raised after a full success,
  so the size cannot exceed the file; an error mid-stream leaves it *under*-reporting
  (documented in `DocCallback`/`grownSize`). Append uses `write_all` and grows by
  `written`; positional uses `max(size, offset + n)`; both saturate at
  `Long.MAX_VALUE`. A shrink by another writer is the only over-report path, and
  it is documented.
- **Truncating modes.** `w`/`wt`/`rwt` truncate exactly once, in the core at
  open; the proxy fd is opened without `MODE_TRUNCATE` (`ProviderIo.kt:175-186`)
  so it cannot truncate twice. A failed *write* never deletes (in_place). A
  failed *open* after the truncation does empty the file — that is F1.
- **`FLAG_SUPPORTS_WRITE` truthfulness.** `documentFlags` returns 512 for a
  non-directory LOCAL/SYSTEM_ROOT/SYNTHETIC and 0 for NETWORK, 0 for every
  directory (`OpenMode.kt:79-86`); the provider passes
  `isDirectory = mime == MIME_TYPE_DIR` (`BlazerDocumentsProvider.kt:561`). No
  create flag anywhere (`FLAG_DIR_SUPPORTS_CREATE` appears only in comments;
  root rows keep the pre-existing `Root.FLAG_LOCAL_ONLY`). The local half is
  genuine — the manifest holds `MANAGE_EXTERNAL_STORAGE`.
- **`FS_NET` before any connection.** The refusal is the first statement of
  `DocHandle::open`, before `ctx.registry.resolve` (`doc.rs:141-155`), so no
  session is opened; the test uses an `.invalid` host, and the message names the
  network and the operation.
- **The two 3a gap tests.** Both real. `write_at_inside_longer_content_keeps_the_size_and_the_tail`
  would fail a "write then truncate at the end of the write" implementation
  (size 4 instead of 10) — the other tests all overwrite from 0 or extend past
  EOF, so they would not. `a_daemon_that_speaks_an_older_protocol_is_refused_and_replaced`
  drives the production version check (`client.rs:683-695`), asserts
  `FsErrorKind::Protocol`, the "version" text, `daemon_pid() == None`, and a
  generation change on the retry — not a vacuous "it errored" assertion.

## Deviations from the brief (both accepted)

1. **A fifth mode code (4 = read+write+truncate).** The brief's note lists 0-3,
   but `"rwt"` is read+write *and* truncating and no combination of 0-3 says it.
   Codes 0-3 mean exactly what the note says; 4 is documented at `abi.rs:964-977`
   and in `OpenMode`, and pinned by `mode_codes_are_the_bridge_contract`.
2. **Core production edits in the fix round** (`fs-backend/src/traits.rs`,
   `fs-root/src/client.rs`, `fs-root/src/proto.rs`), where the brief said "do not
   touch the core". The destructive-abort hazard cannot be fixed provider-side:
   `RootWrite::drop` removes the target. The controller's fix dispatch ordered
   exactly this change, it is disclosed with both directions tested, and
   `in_place` is deliberately not on the wire (no protocol bump; the daemon never
   removes on drop). This must stay recorded in the ledger as a sanctioned
   `rust/` edit, as 2a's were.

## Residual risks to carry into the device check (not findings)

- Only `"w"` on a root kind has run on the device (ledger 03:21). `"rw"`,
  `"wa"`, `"rwt"` and the whole LOCAL (`sd`/`dl`) write path have never been
  exercised on the phone; `openProxyFileDescriptor` write modes are the report's
  own concern #4 and cannot be covered by host tests.
- The provider's log line on a failed close (`ProviderIo.kt:282`) is the only
  channel for a failed `finish`; if the device check wants to see it, grep
  `BlazerProvider` in logcat rather than trusting silence.
- `fs-jobs`' 30 s timeout (F3) will keep making `cargo test` red on a loaded box;
  quote the box's load with any future "all green" claim.
