# Task 2b fix round 2 — a deep initial path renders its tree (chain listed + expanded)

Status: **done** — both verification commands green at the final tree state
(2026-11-30 02:07). No install, no adb. Root-row taps, `DocUri` and `DocIds` are
untouched.

Project: `/home/comrade/builds/android/blazer-documentsui` (not a git repo; no
commits, nothing initialised).

## The cause, as I confirmed it

Your device case:

```
content://com.android.documentsui.doc/document/termux:enByb2Jl
  -> /data/data/com.termux/files/home/zprobe   (kind 2)
```

`rebuildRows` renders a source root as `Row.ofRoot(root)` and then calls
`TreeBuilder.build(root.pathBytes, expanded, modelOf = { dirs[it]?.model })`.
`TreeBuilder.append` starts at the **root row's own path** and does
`val model = modelOf(dir) ?: return false` — it stops at the first directory
whose listing is not loaded, and it descends only into a row that is in
`expanded`.

Before this round a deep start path caused exactly two gaps:

1. **Listing.** `startAt` (pre-view) → `onViewCreated` → `ensureDir(currentDir,
   force = true)` listed only `zprobe`. `termux home` — the path the walk starts
   from — was never listed, so `modelOf(termux home)` was null and the walk
   returned with zero rows under that row.
2. **Expanding.** `onViewCreated`'s reveal loop adds only *source-root*
   ancestors plus `currentDir` to `expanded`. For `termux:` that happens to be
   enough (home is a source root), but for `tmp:` the nearest source root is `/`
   (Device root / Root (uid 0)), so `/data` and `/data/local` were neither
   listed nor expanded — the walk would have stopped there even if listed.

`rebuildRows` always emits the root rows, so the screen showed the roots list
with the expanded row empty and no `zprobe` row anywhere — the screenshot.

`termux:` (the target *is* the root row) worked because the start path and the
walk's start path were the same directory: one `ensureDir` loaded both.

## The fix

1. **`TreeBuilder.chain(from, to)`** (`logic/TreeBuilder.kt:56`, pure Kotlin):
   the directories a pane must have listed for `to` to appear as a row of
   `from`, in order and inclusive of both ends; empty when `to` is not `from` or
   below it (segment-aware) or the path is deeper than the row cap. This is the
   host-testable half.
2. **`PaneFragment.listChainTo(target)`** (`:489`): takes
   `TreeBuilder.chain(currentRootFor(target), target)` — `currentRootFor` is the
   existing longest-prefix lookup over `sources`, i.e. the nearest **root row** —
   and for each element **adds it to `expanded` and lists it** with
   `ensureDir(dir, force = false)`, skipping the target itself (the caller lists
   that, forced). Non-forced, so an already-listed ancestor is reused.
   Called from both navigation entries:
   - `onViewCreated` (`:317`), after the kind bookkeeping and the reveal loop —
     covers the picker's deferred `startAt` **and** a restored deep folder;
   - `goTo` (`:822`), before the forced listing — covers a jump to a typed path
     or a search hit, which had the same latent bug outside the picker.
3. **Kind bookkeeping untouched**: `listChainTo` runs after
   `openedRootKind[currentRootFor(currentDir)] = pendingStartKind` (and after
   `startAt`'s own kind/reset in the view-ready branch), so `ensureDir`'s
   `kindOf(path)` resolves the whole chain to `KIND_ROOT` for `tmp:`/`root:` —
   `/`, `/data`, `/data/local`, `/data/local/tmp` are all listed as uid 0.

No fallback row was added: the pane's tree design is "root row expanded, chain
inlined", and listing the chain keeps that truthful instead of inventing a
synthetic place row (which `openRoot` would then treat as a kind-0 root and
reset the subtree). Root-row tapping (`openRoot`) and `DocUri`/`DocIds` are
unchanged.

## Tests (host)

Two new tests in `TreeBuilderTest` (`+2`, so 175 per flavor):

- `theChainFromARootToADeepPathIsSegmentAware` — `chain(termuxHome, …/notes/a b.txt)`
  is exactly `[termuxHome, …/notes, target]`; `chain(termux, termux)` is
  `[termux]`; `chain("/", "/data/local/tmp")` is `[/, /data, /data/local, /data/local/tmp]`;
  `chain("/", "/system")` is `[/, /system]`; and the negatives: a sibling name
  (`…/homex`) and an ancestor are empty.
- `anUnlistedAncestorHidesADeepDirectoryUntilTheChainIsListed` — the device
  failure mode through the real listing decoder: with the target expanded *and*
  listed but its parent not, `TreeBuilder.build` yields **0 rows**; with the
  chain listed it yields the target's own directory row followed by its child
  (`holiday.jpg`); and a third case proves listing alone is not enough — without
  the target in `expanded` the walk shows the target row but not its children
  (which is why `listChainTo` expands as well as lists).

The fragment half is Android-bound (no Robolectric in this project), so it is
not host-testable; the device step below is its proof. TDD: the tests were
written first and failed with `Unresolved reference 'chain'` (7 errors) before
the implementation.

## Verification (quoted, final tree state)

```
$ cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
> Task :app:testSystemDebugUnitTest
> Task :app:test

BUILD SUCCESSFUL in 23s
58 actionable tasks: 58 executed
testDevDebugUnitTest tests=175 failures=0 errors=0 skipped=1
testSystemDebugUnitTest tests=175 failures=0 errors=0 skipped=1
```

(The one skip per flavor is the pre-existing opt-in live SFTP test.)

```
$ cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew assembleSystem
> Task :app:assembleSystem

BUILD SUCCESSFUL in 9s
94 actionable tasks: 12 executed, 82 up-to-date
```

## What the device should now show

**`content://com.android.documentsui.doc/document/termux:enByb2Jl`**
(`/data/data/com.termux/files/home/zprobe`, kind 2):

- header `root:/data/data/com.termux/files/home/zprobe` (unchanged);
- the **Termux home** row expanded, its children listed, `zprobe` among them and
  itself expanded (it is the current folder), so `zprobe`'s children are the
  innermost rows — not an empty roots list;
- other root rows collapsed (Internal storage, Device root, Root (uid 0), Apps);
  no network row.

**`content://com.android.documentsui.doc/document/tmp:`** (`/data/local/tmp`,
kind 2):

- header `/data/local/tmp`;
- the **Root (uid 0)** row expanded → `data` → `local` → `tmp` (each of `/`,
  `/data`, `/data/local` was listed as uid 0), and under `tmp` the target's
  entries; **Device root** stays collapsed (same path, kind 0 — not the open
  backend); no network row.

Both need the picker package to hold su (APatch may prompt once); if it does
not, the chain stops at the first unreadable ancestor and the pane shows the
root rows again with the "root unavailable" error for the current folder — the
honest failure, not a crash. Primary-volume picks (`…/document/sd:…`, ExternalStorageProvider URIs) and
root-row taps are unchanged.

## Residual notes

- One extra listing per ancestor that is not already loaded (`tmp:`: three).
  They are non-forced and start in parallel with the target's own listing; the
  rows fill in as they arrive, exactly as tapping down the tree does.
- A restored folder and a typed path jump now get the same treatment (this was a
  general pane bug, not picker-only).
- An initial URI naming a **file** still lands in a folder that lists nothing;
  unchanged and out of scope.
