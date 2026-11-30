# Pane clipboard + New file — design

Date: 2026-11-30. Owner: comrade. Status: proposed (awaiting approval).

Small change. This is the whole design; no builder check.

## Intent

In the pane: select files, **Copy** or **Cut**, browse anywhere (including a
different root), **Paste** into the current folder. Plus a **New file** action
next to the existing New folder.

"Clipboard" here means only *the app remembering what you copied* — a process-wide
list of already-resolved source paths. It is not the Android system clipboard.

## Why

The provider phase closed the picker gaps. The pane still cannot create a file,
and it cannot carry a selection to another folder unless the destination pane is
already showing it. That is the last MiXplorer-parity gap in daily use.

## Approaches

1. **Clipboard object + Paste reusing the job engine** (chosen). Copy/Cut store
   the resolved job sources; Paste submits the existing copy/move job.
   Conflicts, pause, cancel, progress and the destructive-path grading all come
   for free.
2. **Keep Copy = transfer-now, add "paste last transfer"** — rejected: no Cut, no
   "copy, change your mind", and the source list would have to be implicit.
3. **System clipboard first** — rejected for v1: a foreign `content://` URI is not
   a byte path, so it needs a second copy path and its own conflict handling.
   Can be layered on later without changing this design.

## Design

### Clipboard (`logic/FileClipboard.kt`, host-tested)

Process-wide object, so it survives rotation and pane recreation; it is lost on
process death, which is accepted.

Holds one entry set:

- `entries: List<SelectionEntry>` — for labels and `PathDanger` grading only
- `sources: List<ByteArray>` — the resolved job sources (`JobSources.build`
  output: local / root / net location bytes), built **at copy time** while the
  rows are still valid
- `move: Boolean`
- `generation: Long` — bumped on every `put`/`clear`

API: `put(entries, sources, move): Long`, `snapshot(): Snapshot?`, `clear()`,
`isEmpty`.

Sources are resolved up front because `JobSources.build` validates against the
listing that is current *now*; after navigating away that check is meaningless.
Resolving at copy time also keeps the existing anti-stale-row guard exactly as
strict as it is today.

### Copy / Cut / Paste

- Tap **Copy** → resolve the selection (`jobSourcesAsync`), `put(..., move=false)`,
  toast "N items copied", clear the pane selection.
- Tap **Move** → same with `move=true`, toast "N items cut".
- Long-press Copy/Move → today's `enterDestination` flow, unchanged.
- **Paste** (new strip item under Move) is visible only when the clipboard is
  non-empty and the activity is not a picker. Tap → summary dialog (same
  wording as `confirmTransfer`: count, distinct source folders, exact
  destination, verb Copy/Move) → `Transfers.copy(sources, dest.toBridge(),
  dest.path, move)`.
- Cut to the folder the items already live in is refused before submitting
  ("already here"). Copy to the same folder keeps the existing conflict
  question.
- A folder pasted into itself or one of its subfolders is refused before
  submitting, for both copy and move.
- A cut's entries are cleared when its paste job reaches `DONE` **and** the
  clipboard generation still matches the one submitted. `FAILED`/`CANCELLED`
  keeps them for a retry. A newer copy/cut in the meantime is never cleared.
- Picker: Paste stays hidden, same as Copy/Move/Rename/Delete.

### New file

`strip_new` opens a two-item menu — **New folder** / **New file** — in the pane.
Both use the existing name dialog, validation, `refuseIfHardBlocked`, and submit
through the job engine (`Transfers.mkdir` / `Transfers.createFile`).
`createFile` is `create_new()` in the core, so an existing name fails the job
visibly and never truncates. In picker mode the button keeps its current single
meaning (New folder, only when `pickerAllowsNewFolder()`).

## Non-goals

- Android system clipboard (export/import), cross-app paste.
- Paste into the picker's pane.
- Changing the existing long-press destination flow.

## Verification

- Host: `FileClipboard` unit tests (put replaces, generation bumps, clear,
  move flag; the snapshot copies the entry and source lists, while the inner
  byte arrays are shared and never mutated by callers). Whole gradle suite per
  flavor, whole rust workspace, rust-jni.
- Device: New file in `sd:` and in `Termux home`; copy between two roots in a
  single pane; cut + paste; cut to the same folder refused; cut fails (e.g.
  read-only target) keeps the clipboard; strip item appears/disappears.
