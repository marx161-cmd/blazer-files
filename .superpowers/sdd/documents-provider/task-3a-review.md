# Task 3a review — positional `write_at` in the core

Reviewer: independent task review (diff `review-phase3a.diff`, brief `task-3a-brief.md`,
report `task-3a-report.md`). Read-only; no adb, nothing installed.

## Verdicts

**Spec compliance: PASS (with one recorded, justified deviation).**
Everything the brief asked for in the core is present and behaves as specified:
the trait default, the local `pwrite` path with the cursor untouched and the gap
zero-filled, the root path, the SFTP/SMB implementations, the archive default, the
`Unsupported → NotSupported` mapping, and tests for offset 0 / past EOF / sequential
cursor / the trait default for local and root. The brief's premise for fs-root was
factually wrong (`OP_WRITE` carries no offset) and the implementer said so instead of
faking a cursor; the substitute design is the correct one (judged below). The only
brief clause not met as written is "SFTP/SMB: only if implemented; otherwise no test,
with the reason recorded" (brief line 57): they *are* implemented, so the brief wanted a
test, and there is none — no hermetic server exists, and the gap is recorded honestly
(finding F1).

**Code quality: ACCEPT.** No critical or important defect in the delivered code. One
important *gating condition* for task 3b (F1) and three minors (F2–F4), none of which
change any behaviour reachable by the current app.

**Decision: ACCEPT 3a.** F1 becomes a condition on 3b, not a blocker here.

## Tests I re-ran myself (not the report's numbers)

```
$ cd rust && nice -n 15 cargo test            # run twice
test result: ok. … (x42 result blocks, 0 failed; 360 tests passed summed)
exit=0
warning: unused variable: `cx`  --> crates/fs-root/tests/root_backend.rs:323:9   # pre-existing, not this diff
```

```
$ cargo test -p fs-root --test root_backend positional_write
test positional_write_on_an_append_handle_is_unsupported ... ok
test positional_write_keeps_the_cursor_and_grows_past_eof ... ok
test result: ok. 2 passed; 0 failed; … 19 filtered out

$ cargo test -p fs-types unsupported
test error::tests::an_unsupported_io_error_is_not_supported_not_errno_zero ... ok
test result: ok. 1 passed; 0 failed

$ cargo test write_at            # fs-backend + fs-local halves
test tests::write_at_default_is_unsupported_on_a_backend_without_it ... ok
test tests::write_at_on_an_append_handle_is_unsupported ... ok
test tests::write_at_overwrites_a_range_and_keeps_the_sequential_cursor ... ok
test tests::write_at_past_eof_fills_the_gap_with_zeros ... ok
```

```
$ cd android/rust-jni && nice -n 15 cargo test
test result: ok. 5 passed … / 4 passed … / 9 passed … / 0 passed      exit=0
$ cd android && nice -n 15 ./gradlew test --rerun-tasks
BUILD SUCCESSFUL in 23s       58 actionable tasks: 58 executed      EXIT=0
$ cd android && nice -n 15 ./gradlew assembleSystem
BUILD SUCCESSFUL in 3s        EXIT=0     (aarch64 daemon + JNI cross-build ok)
```

The root suite is not a mock: `root_backend.rs` runs `RootBackend::direct(CARGO_BIN_EXE_blazer-rootd)`
(`rust/crates/fs-root/tests/root_backend.rs:26-30`), i.e. the real daemon over the real
pipe protocol, so the new opcode is genuinely exercised on both ends (2 tests, 0.04 s).

I also drove the daemon by hand (`/tmp/opencode/probe*.py`, host `rust/target/debug/blazer-rootd`,
raw frames) to check what the tests do not:

```
hello v4 -> op=0x81 ver= 4 chunk= 262144
hello v3 -> op=0x7f msg=b'version mismatch'
  after bad hello, OP_STAT -> op=0x7f msg=b'hello first'
write_at short offset      -> op=0x7f msg=b'write_at offset'
write_at 256KiB+1          -> op=0x7f msg=b'write_at len'
```

and a full positional round-trip on a pre-existing 10-byte file `0123456789`:

```
handle 750398203
daemon finish: bytes=12 (file size will differ)
file: b'XYab456789\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00TAILTAIL'   # 28 bytes
```

(interior `write_at(2,"ab")` kept the tail; `write_at(20,"TAILTAIL")` zero-filled 10..20;
`write_at(99,"")` did **not** extend; the later sequential `OP_WRITE "XY"` landed at 0,
proving the positional writes never moved the daemon's cursor; `finish` reported 12 = bytes
sent, not file size, exactly as the report says.)

## The fs-root design: additive `OP_WRITE_AT` + version bump

Checked the premise myself: `server.rs:871-890` `op_write` is `u32 handle | data` with a
plain `write_all`, and the client had no cursor field. The brief was wrong.

The chosen design is right, and better than the brief's implied one:

- `OP_WRITE` stays byte-identical (`send_chunk(OP_WRITE, None, buf)` appends nothing), so
  the job engine, `fs-jobs` and the sequential path are untouched. A variant that put the
  offset into `OP_WRITE` would have forced a client-side cursor into the sequential path and
  changed every existing frame for no gain.
- A seek op instead would also have needed a bump and would have made "cursor" a thing the
  client has to own; `pwrite` semantics on the daemon are simpler and match `read_at`.
- The bump is required (the opcode set changed and `OP_HELLO` compares exactly). Mismatch is
  loud on both halves — proven above on the daemon side; the client half is
  `client.rs:686-692` (teardown + `Protocol` error).
- A mixed pair is not a realistic deployment risk: `RootSupport.kt:66-74` extracts the daemon
  from *this APK* per `lastUpdateTime` and CRC-verifies it against the APK entry before
  running it, so client and daemon are always one build. The shipped daemon is a different
  `main` (`android/rust-jni/src/bin/blazer_rootd.rs`) but calls the same `fs_root::serve`.

Sharp edges asked about, each checked:

| Edge | Result |
| --- | --- |
| malformed / truncated offset | `Body::u64` is bounds-checked (`proto.rs:139`), `op_write_at` → `protocol("write_at offset")` (proved by probe) |
| oversized chunk | `data.len() > CHUNK` → `protocol("write_at len")` (proved by probe); frame reader rejects `> MAX_FRAME` before allocating (`proto.rs:88-100`) |
| offset near `u64::MAX` | no offset arithmetic on the new paths; `pwrite` returns `EINVAL` (`InvalidInput`, errno 22) — no panic (proved with a local `FileExt::write_at(buf, u64::MAX)` probe). The only `pos += len` is inside russh-sftp, debug-build only, unreachable from real file offsets |
| zero-length write | daemon `write_all_at(&[], off)` → Ok(0); local pwrite → 0 and does *not* extend (probed: `write_at(b"", 100)` on an empty file leaves it 0 bytes) |
| short write | daemon is all-or-error (`write_all_at`), reply is ignored (`client.rs:1589-1594` documents it) and the client returns bytes sent — same as `OP_WRITE`; if that ever changes, both the reply count and the client's hash/written accounting must change together |
| append handles | local (`local.rs:1084`) and root (`client.rs:1656`) refuse with `Unsupported`; the rationale is real — I probed Linux: `pwrite("XX", 0)` on an `O_APPEND` fd produced `helloXX` |

## Findings

### F1 — important (gating for 3b) — SFTP/SMB `write_at` is shipped unexecuted
`rust/crates/fs-net/src/sftp.rs:1437`, `rust/crates/fs-net/src/smb.rs:1008`.

Concrete scenario: task 3b routes a writable proxy fd to an SFTP or SMB place; the first
`onWrite(offset, …)` hits a `write_at` that has never run once. A defect there (e.g. the
saved/restored SFTP position, or the 256 KiB `chunk_limit` in SMB) is invisible until a
user's file is corrupted, and neither suite can catch it: all four live suites short-circuit
in this environment (my run: `sftp_live` 5 ok, `sftp_phone` 1 ok, `sftp_real` 2 ok,
`smb_real` 3 ok — every one in 0.00 s).

Severity is *important but not blocking for 3a* because nothing calls `WriteHandle::write_at`
yet (grep: only the impls themselves; the JNI and the provider do not use it). The report's
claim is honest and correctly scoped. Fix: add one env-gated round-trip (offset 0 inside
content, past EOF, cursor after) to `sftp_real.rs`/`smb_real.rs`, and make the 3b brief
refuse `write_at` on `FS_NET` until it has run once — or state that gating decision in the
ledger now. Proven by reading + the test run, not by a failing test.

### F2 — minor — no test for an overwrite *inside* content that is longer than the write
`rust/crates/fs-local/src/tests.rs:895`, `rust/crates/fs-root/tests/root_backend.rs:739`.

Concrete scenario: a 10-byte file and `write_at(2, b"LL")` — the case that separates `pwrite`
from "write then truncate at the end of the write". Every current test writes at offset 0
over equal-length content or past EOF, so a truncating implementation would pass all seven.
The implementation is in fact correct (I proved it end-to-end against the daemon, `b'XYab456789…'`;
`FileExt::write_at` is `pwrite`), so this is coverage only, but the brief literally asked for
"a write at an offset inside existing content overwrites exactly that range". Fix: two
assertions — `write_at(2, b"LL")` on `"0123456789"` → 10 bytes, `got[2..4] == b"LL"`,
`got[4..] == b"456789"`.

### F3 — minor — the version-mismatch path is now load-bearing and untested
`rust/crates/fs-root/src/client.rs:686`, `server.rs:392`.

Concrete scenario: a client built from one tree talks to a daemon from another (a dev
hand-running `blazer-rootd` from an older worktree). Today nothing fails silently because the
HELLO check catches it — but no test proves that: `fake_rootd.rs` has only `err_hello`, and
nothing drives a v3-speaking daemon at the client. If the client-side check were ever
loosened, a v3 daemon would parse `0x27 | handle | offset | data` as `OP_WRITE`'s data and
write offset bytes into the file. Proven from reading plus my manual daemon probe (HELLO v3
→ `OP_ERROR "version mismatch"`, session then refuses everything with "hello first"). Fix: a
`wrong_hello` mode in `fake_rootd.rs` answering version 3; assert the client returns
`FsErrorKind::Protocol` and re-handshakes instead of sending the request.

### F4 — minor — `read_error`'s `Unsupported` arm is now redundant (no action required)
`android/rust-jni/src/doc.rs:173`.

`FsError::from_io` now yields `NotSupported` for the same input, so the arm survives only for
its nicer message ("this backend cannot read at an offset"). I looked for anything that
depended on the old `Io { errno: 0 }` mapping and found none: the only `Unsupported` values in
the tree are the two trait defaults and the two append refusals; `transfer.rs::xattr_unsupported`
treats `NotSupported` and errno `95 | 38` identically; `move_node`'s `NotSupported → copy`
fallback takes `FsError`s from `rename`, never `io::Error`; `is_session_loss` requires the
`"disconnected: "` prefix. Delete the arm if you want one less special case.

## Answers to the remaining review questions

- **`from_io` behaviour change for existing callers:** none observable. See F4 for the grep.
  The one path that *was* ordered by kind — `is_session_loss` — is untouched in behaviour.
- **Root error mapping for short writes:** consistent with `OP_WRITE`; the daemon never
  returns a short count (all-or-error), and the client returns bytes sent. Documented in the
  code and in the report's §4.
- **`Unsupported` on append handles (root):** returned before touching the wire, so no
  daemon round trip and no daemon-side state; the `append` flag mirrors the flag that
  `op_open_write` actually passed to `open_write_strict` (`server.rs:840-847`), so the
  refusal cannot be a false negative. SFTP/SMB silently ignore `o.append` entirely
  (pre-existing: `sftp.rs:1096-1120`, `smb.rs:750-790`), so their `write_at` needs no
  refusal — but note that an "append" handle there was already not appending, for
  sequential writes too.
- **SFTP/SMB claim honesty:** the crate-level reasoning is correct as far as reading goes —
  russh-sftp captures the offset at *call* time (`poll_write`: `let offset = self.pos;`
  then `self.pos += len`, `russh-sftp-2.4.0/src/client/fs/file.rs:295-300`), a `Start` seek
  is a local assignment (`file.rs:220-221`), and the `smb` crate's `write_at` puts the offset
  in the WRITE request without touching any position (`smb-0.12.1/src/resource/file.rs:178-193`).
  The report says "implemented, untested, no hermetic server" and that is exactly right — it
  is the one claim I would not want to see softened in the 3b brief.
- **Trait default tested:** yes, `fs-backend/src/tests.rs:530` via `testutil::MemWrite`, and
  deliberately not implemented there so the proof stays.
- **`finish`/`sync` after positional writes:** both act on the same fd; `OP_FINISH` compares
  bytes-sent and the blake3 of payloads in call order on both sides (no `set_len`, verified
  at `server.rs:534-555` and in my probe), so overlapping positional writes verify
  consistently. The reported "size" is not the file size — already true for `OP_WRITE`, and
  documented; do not let 3b read it as the final length.
- **Sequential path unchanged:** `OP_WRITE` frames are byte-identical; `write_at` was added
  as a default trait method, so every existing `WriteHandle` impl still compiles unchanged,
  and no *production* type in the tree forwards `WriteHandle` (grep: none), so nothing can
  silently downgrade a real handle to the default. The one test-support wrapper that does
  forward one (`fs-archive/tests/support/mod.rs:89`, `FailingWrite`) would answer
  `Unsupported` for `write_at` — harmless today (archive is read-only and nothing calls
  `write_at` through it), but it is the pattern to watch if a counting/limiting wrapper is
  ever wrapped around a writable handle in 3b.

## Scope checks

- No Android/Kotlin file changed. Verified by diffing the full tree against
  `/tmp/opencode/snap-phase3a` (not just the supplied diff): exactly the 11 Rust files in
  `review-phase3a.diff` differ.
- The project is not a git repo (confirmed); no commits expected.
- Nothing installed, no adb used by me.
