# Task 2a review 3 (final) — root-backed provider roots + provider IO

Reviewed: `.superpowers/sdd/documents-provider/review-phase2a-all.diff` (2546 lines, whole
task vs the pre-task snapshot) against `task-2a-brief.md`; report + fix1 (setns) + fix2
(I1/I2/4a/4b + chroot removal) + routefix (local_route) reports; `task-2a-review.md`. I also
read the current tree outside the diff hunks (`client.rs` rename/hard_link/caps, `DocIds.kt`,
`RootSupport.kt`, `Records.kt`/`ListingModel.kt`, `fs-backend/src/transfer.rs`,
`fs-query/src/listing.rs`, AOSP `MatrixCursor` source from the local SDK). Read-only: no adb,
nothing modified except this file.

## Verdicts

**Spec compliance: PASS** for the phase as scoped by the four fix dispatches. Every brief
item is implemented; B1 (namespace) is fixed *and* device-proven, and the real `termux:`
defect (route into the client's own `LocalBackend`) is fixed with tests. Two deviations are
recorded below, one of which the ledger must carry.

**Code quality: acceptable with findings.** One genuine latent metadata bug (positional
`MatrixCursor` columns), one piece of dead state, and the TEMP DIAG block that must not
survive promotion. The routing change, the reopen-on-session-loss retry, the per-call
`IoResult` and the per-context gate are all sound as written; I attacked each and found no
hole.

**Is 2a acceptable? YES — accept, carry into 2b**, on the conditions in "Must change at the
cleanup round" (none of them blocks 2b; two of them gate promotion).

## Evidence I ran myself (2026-11-30, current tree)

```
cd android/rust-jni && nice -n 15 cargo test
test result: ok. 5 passed; 0 failed; … (unittests src/lib.rs)
     Running tests/doc.rs
test open_errors_are_typed_and_never_panic ... ok
test reads_at_offsets_and_reports_size ... ok
test root_daemon_documents_read_positionally ... ok
test a_handle_survives_the_daemons_idle_reaper ... ok
test result: ok. 4 passed; 0 failed; … finished in 0.52s
     Running tests/host_fixtures.rs
test result: ok. 9 passed; 0 failed; … finished in 0.65s
```
18 passed, 0 failed. The idle-reaper test (the I2 proof) really ran, not skipped.

```
cd rust && nice -n 15 cargo test        (exit 0)
binaries=42 passed=353 failed=0
test client::tests::the_probe_is_stable_and_the_default_is_off_outside_a_device ... ok
test client::tests::termux_home_is_local_only_when_the_probe_allows_it ... ok
test client::tests::shared_storage_is_not_matched_by_a_bare_byte_prefix ... ok
```
Counts rebuilt from the full log (`/tmp/opencode/rust-test-full.log`), not from the report.
Same numbers the routefix report claims. Only the pre-existing `unused variable: cx` warning.

```
cd android && nice -n 15 ./gradlew test --rerun-tasks
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
BUILD SUCCESSFUL in 27s
58 actionable tasks: 58 executed
```
Counts from `app/build/test-results/*/TEST-*.xml` (my own parse):
`testDevDebugUnitTest: tests=155 failures=0 errors=0 skipped=1`,
`testSystemDebugUnitTest: tests=155 failures=0 errors=0 skipped=1`, `DocBridgeTest` 4 tests,
0 skipped (the tag-2 daemon case ran). The 1 skip is the pre-existing
`NetBridgeTest.liveLocalSshdIfAvailable`.

I did not re-run `assembleSystem` (the controller asked for three commands); the fix2 and
routefix reports quote it green, and nothing in the tree changed after them.

## Findings

### F1 — `addRow` writes row values in an order that breaks when `mtimeMs` is null (important)

`android/app/src/main/java/dev/blazer/files/provider/BlazerDocumentsProvider.kt:552-553`
(the two conditional adds), fed from `:240`/`:239` (`rootChildren`), `:116`/`:115`
(`addRootRow`), `:209`/`:208` (`appsChildren`).

`MatrixCursor` rows are **positional**: `RowBuilder.add(Object)` appends to the next slot and
`get(column)` indexes `data[pos * columnCount + column]` (verified against the SDK source,
`android/database/MatrixCursor.java:71-82`, `:221-229`). `DOCUMENT_COLUMNS` is
`[ID, NAME, MIME, FLAGS, LAST_MODIFIED, SIZE]`. `addRow` adds LAST_MODIFIED only `if
(mtimeMs != null)`, then SIZE only `if (size != null)`. So when a row has a size but no
mtime, the size lands in the **COLUMN_LAST_MODIFIED** slot and COLUMN_SIZE is left null
(`getLong` → 0 for null).

**Failing scenario:** any root-kind listing entry whose wire mtime is `NONE_I64` — the core
already does this (`fs-query/src/listing.rs:197` `st.mtime_ns.unwrap_or(NONE_I64)`; the
"vanished entry" case in `fs-local/tests.rs:439` yields an entry with no mtime, and any
future backend without mtime does it for every file). DocumentsUI then shows a bogus
modification date (the byte count, read as epoch ms) and a size of 0 for a non-empty file.
Not reachable with a *non-zero* size through today's four roots (both fs-local and the root
server always fill mtime), which is why it did not show up on device — it is a trap for the
next backend (network roots are 2c/2d), not a live phone bug.

**One-line fix:** make both columns unconditional so nulls keep their positions:
`row.add(Document.COLUMN_LAST_MODIFIED, mtimeMs)` and `row.add(Document.COLUMN_SIZE, size)`
(same observable behaviour for directories: a null slot reads as 0/null either way).

Proven **from reading** (SDK source + the three call sites); no host test covers the provider.

### F2 — the daemon's TEMP DIAG log follows a symlink as uid 0 (important, and already gated for removal)

`rust/crates/fs-root/src/diag.rs:26-40`: `line()` opens `/data/local/tmp/blazer-rootd.log`
with `create(true).append(true)` — i.e. following symlinks — from a process that runs as
uid 0, gated only on `/data/local/tmp/blazer-rootd.debug` existing.

**Failing scenario:** anything that can create files in `/data/local/tmp` (adb shell, uid
2000, or a process in the `shell` group) creates `blazer-rootd.log` as a symlink to, say,
`/data/system/users/0/settings_*.xml`, creates the switch file, and the next daemon start
appends its statx line to that root-owned file. In practice ordinary apps cannot write
`/data/local/tmp` (0771 root:shell) and the noise is one daemon-generated line, so this is
not a usable app→root escalation on this ROM — but a root process appending to an
attacker-chosen path is not something to leave in a ROM build.

**Fix:** strip the module (already scheduled, see below). If it is ever revived, open with
`O_NOFOLLOW` and refuse a target that is not a regular file owned by root.

Proven **from reading** (`std::fs::OpenOptions` follows symlinks by default).

### F3 — dead configuration state left behind by the 4b fix (minor)

`android/app/src/main/java/dev/blazer/files/ui/RootSupport.kt:34-38`, `:119-120`:
`configuredFor` and `configuredPath` are still assigned but nothing reads them any more
(`isConfigured(ctx)` uses `configuredContexts`). No behaviour, but it is exactly the state
whose process-global use was the finding.

**Fix:** delete both fields and their two assignments. Proven from reading (`grep`: only the
declarations and the two writes).

## Judgement on the items the controller asked about

**B1 / setns — correct, and the correct place.** `enter_init_mount_namespace` runs before
`fs_root::serve`, i.e. before the handshake, so the first request already sees init's tree;
stdin/stdout are inherited pipes, unaffected by a mount-namespace switch; the `geteuid()!=0`
guard keeps every host test and `spawn::Direct` unchanged; a denial is one stderr line and
today's behaviour (fix1 report's cases 4/5a/6). The `chroot`/`chdir` removal is right — the
fix1 probe showed `setns` alone re-roots path resolution, and the device log
(`pid=… setns=ok mnt_ns=mnt:[4026534301]`) plus 342 `termux:` entries and the byte-exact
`.bashrc` confirm it on the phone. `libc` in `[dependencies]` resolves to the version already
in the lockfile; `Cargo.lock` only gains the edge.

**`local_route` probe — accept as written.** `OnceLock`-frozen is sound because the route
question is "can *this process* reach Termux home", and the answer is a function of uid +
mount namespace, neither of which changes for a process's lifetime. The failure directions
are both benign: frozen **false** falls back to the daemon (correct, just loses R10's
ownership benefit); frozen **true** can only have been set while the path was stat-able, and
the only later change (Termux removed) makes the local listing fail exactly as the daemon
would. Two residuals, neither worth code now: (a) `metadata` proves traversal, not `readdir`
— a traverse-but-not-read setup would take a local route it cannot serve; nothing we ship
looks like that; (b) the dev flavour's continued local route now depends on its own process
namespace showing `/data/data/com.termux` — worth one look when the dev APK is next built,
because that is the one flavour where the answer is not obvious. The segment-aware matcher
is right (`/storage` and its mountpoint itself local, `/storageX` and `…/homework` not).

**Pairwise route checks (`client.rs:1232`/`:1233` rename, `:1308` hard_link) — safe.** Both
ends are evaluated with the same process-frozen probe, so they cannot disagree inside one
call. A boundary rename returns `CrossDevice`, and `fs-backend/src/transfer.rs:645-700`
(`move_node`) turns that into copy+fsync+remove. The one path that propagates a raw
`CrossDevice` is `JobSpec::Rename` (`fs-jobs/src/engine.rs:1866`), but a user rename always
targets a sibling of the same parent (`path.parent().join(new_name)`), and the route of a
sibling cannot cross a prefix boundary — so no UI-visible regression. `caps()`
(`client.rs:993`) follows the same rule as `routed`, so they cannot disagree for these
paths.

**Cross-route rename on the dev flavour — acceptable, and only for paths that were never
inside Termux home.** On `dev` (probe true) a rename `…/home/x` → `…/homework` becomes
`CrossDevice` → copy+remove, where before it was a native rename because the raw prefix
captured `…/homework`. That is the price of segment semantics and it only affects the
sibling-of-home case; renames *inside* home stay local and native. On `system` a rename
inside home is daemon→daemon (previously local→local, which failed in practice).

**I1 (label sweep) — fixed.** One `getInstalledApplications(0)` per invalidation, no
`getApplicationInfo` anywhere (`grep` = 0 hits); `synchronized(labelCache)` double-check is
correct (the outer unsynchronised read can only return a stale-but-valid map, and the inner
re-read sees any invalidation); a refused `PackageManager` degrades to entry names, which is
the brief's fallback. Cost: one binder sweep per `queryRoots`→`apps` cycle, on a binder
thread, not the main thread. Accepted.

**I2 (reopen on session loss) — fixed, and the test is strong enough.** The coupling is a
string match, but it is the *right* string: `RootRead::read_at` stringifies the core error
(`client.rs:1541-1553`), the message starts with the `FsErrorKind::Disconnected` display
prefix (`fs-types/src/error.rs:235-256`, `session_changed()` at `client.rs:925`), and
`from_io` on an `io::Error` without an OS errno gives `Io { errno: 0 }` +
`message = err.to_string()` — so `is_session_loss` matches exactly the class and nothing
else. What makes the coupling safe is that
`tests/doc.rs::a_handle_survives_the_daemons_idle_reaper` drives the *real* path: it
registers a `RootBackend` with a 100 ms idle window **in the live registry the API resolves
through**, asserts the daemon pid actually changed (non-vacuous), then reads offset 4 through
the same handle and expects `4567`. If a future `Display` change broke the prefix, that test
fails rather than a phone silently returning EIO. The retry is one-shot, same offset, same
buffer, original error preserved on a failed retry, size deliberately not refreshed. Good.

**4a (per-call `IoResult`) — fixed.** No shared error field remains (`grep error` in
`ProviderIo` finds only the type and local values); messages are built from the result that
produced them.

**4b (per-context gate) — fixed, with F3 as the residue.** `configure()` has no early-return
path, so `nativeSetRootdPath` — and `configuredContexts.add(ctx)` — runs for every context
on every successful call; the pane's gate at `PaneFragment.kt:1393` now answers for
`Core.ctx` and `ProviderIo` answers for itself.

## TEMP DIAG: accepted for this round, must be stripped before promotion

I accept it staying for the verification round: it is greppable, it is gated behind a file
that must be created on purpose, it prints nothing, and it is what produced the namespace
evidence. It must not survive into any ROM/promotion build — F2 is the reason this is a
gate, not cosmetics. Exact strip list (every hit of `grep -rn 'TEMP DIAG'`):

1. `rust/crates/fs-root/src/diag.rs` — the whole file.
2. `rust/crates/fs-root/src/lib.rs:8-9` — `pub mod diag;` + comment.
3. `rust/crates/fs-root/src/strict.rs` — `diag_walk()` (`:128-153`) and its five call sites
   (`:111`, `:119`, `:154`, `:163`); the `enumerate()` in `open_dir_strict` can then go back
   to `for seg in p.segments()`.
4. `android/rust-jni/src/bin/blazer_rootd.rs` — `write_ns_diag()`, `write_statx_diag()`,
   `NsOutcome`/`SKIPPED` (`:23-29`, `:76-124`) and the two calls in `main` (`:129-131`).
   Keep `enter_init_mount_namespace()`, simplified to `fn enter_init_mount_namespace()` with
   no return value and no `NsOutcome`.
5. `android/app/.../provider/ProviderIo.kt` — `TAG_DIAG`, `HEX_DIGITS`, `hex()`, `errDiag()`
   and the 13 `Log.w(TAG_DIAG, …)` calls (`:87-176`, `:319-336`), plus `import android.util.Log`;
   keep `lastErrorText()`.
6. `android/app/.../provider/BlazerDocumentsProvider.kt` — `logDoc()` (`:387-390`),
   `HEX_DIGITS`/`hex()` (`:393-402`) and the four `logDoc(…)` calls (`:90`, `:95`, `:217`,
   `:287`), plus `import android.util.Log`.
7. Leave `libc` in `android/rust-jni/Cargo.toml` (needed by `setns`), and `rustix`/`statx`
   usage disappears with `diag.rs` (no dependency change needed either way).

## Must change at the cleanup round (none blocks 2b)

1. **F1** — make the LAST_MODIFIED/SIZE adds unconditional (4 lines, one file). It is the
   only real bug I found in this round.
2. Strip TEMP DIAG per the list above, including F2's symlink-following open (gone with the
   module).
3. **F3** — delete `configuredFor`/`configuredPath` and their assignments.
4. Record in the ledger that `rust/` **was** edited by the fix rounds (the brief said "do not
   edit `rust/`"): `client.rs` routing + five tests is a sanctioned behaviour change, and
   `diag.rs`/`lib.rs`/`strict.rs`/`bin/blazer_rootd.rs` are TEMP DIAG additions. Phase 2b
   must not assume `rust/` is byte-identical to the phase-0 baseline.
5. Correct the record where the first report still says the system flavour is
   `android.uid.system`: it is uid 10251 (the fix1 report already has this right).

Nothing else. Two smaller things I looked at and decided are **not** findings: root flags are
`Root.FLAG_LOCAL_ONLY` rather than a literal 0 (phase-1 behaviour, and FLAG_LOCAL_ONLY
promises nothing about create — the brief's "flags 0" is about `SUPPORTS_CREATE`); and
`blazer_doc_close` is the one new export without `guarded!`, matching the crate's existing
`ctx_free`/`search_free` and with no panic source that is not already absorbed.

## Still unproven by test (device step or later phases)

- `apps:` **labels** on the phone (the sweep needs a real `PackageManager`; a fake would test
  the fake). The controller's evidence covers `apps:` children *listing*, not that labels
  replace entry names. Fallback is the entry name, which is what the brief allows, so this
  is a check, not a gate.
- The **dev** flavour's `local_route` answer for Termux home (see the probe note above):
  confirm the dev APK still lists `termux:` from the local backend rather than the daemon.
- F1's activation needs a backend that reports no mtime; there is none in 2a.
