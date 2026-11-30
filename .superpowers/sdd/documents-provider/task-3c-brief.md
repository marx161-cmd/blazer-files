# Task 3c brief — create / delete / rename / move + picker CREATE

Project: `/home/comrade/builds/android/blazer-documentsui` (not git).
Plan: `docs/superpowers/plans/2026-11-29-documents-provider.md`, phase 3.
Accepted before this: 2a (roots, read), 2b (picker URIs), 3a (`write_at`), 3b (writable
fds, `in_place`).

## Goal

The provider can create, delete, rename and move documents, advertises it truthfully, and
the picker can CREATE outside `/storage/emulated/0`. After this, a normal app that needs
write access (Acode's "Open folder" is the live example) works against our roots.

## Part 1 — carry over 3b review findings (must)

- **F1 (important, data loss):** a truncating open truncates *before* the open can still
  fail. Reproduced: `rwt` on a 0200 file leaves a 10-byte file **empty** after an
  `access-denied`. Realistic triggers: the daemon's `MAX_HANDLES` refusing the read half,
  `openProxyFileDescriptor` throwing. Fix: open the read half first, report
  `size = Some(0)` when truncating, and open the truncating write half **last**; on any
  failure nothing has been truncated.
- **F2 (tests):** add the missing cases — close without writing does not truncate; root
  `rw` read-after-write; root `wa` appends; `rwt` on an existing file yields 0 bytes.
  The reviewer left probe files in `/tmp/opencode/cur/android/rust-jni/tests/probe_*.rs`
  you may lift.

## Part 2 — provider operations

New JNI (same conventions as `nativeDoc*`, no panic across FFI):

```
nativeFsOp(ctx, op, location, other: ByteArray?, mode: Int) -> Int
   op 1 = mkdir, 2 = create file (empty, exclusive), 3 = remove (file or EMPTY dir),
   4 = rename/move within one backend
```

- `createDocument(parentDocId, mime, displayName)`: map to a location under the parent,
  refuse a name containing `/`, `\0`, or `.`/`..`; create with `WriteOpts`
  (`create = Exclusive`, `truncate = false`, `in_place = false`) and `finish()` so the
  file exists empty and durable. Return the new document row (id, name, mime, size 0).
  `fs-root`'s owner-inherit is what makes the new file usable by the directory's owner —
  do not chmod/chown ourselves.
- `deleteDocument`: file or **empty** directory; a non-empty directory is
  `UnsupportedOperationException("folder is not empty")`, not a recursive delete.
- `renameDocument`: rename inside the same parent; refuse a name that would move it or
  contain a separator.
- `moveDocument` (same root only): `rename` when the parent is the same filesystem;
  `CrossDevice`/cross-root → `UnsupportedOperationException` for now (copy+delete is a
  job-engine task, not this one).
- Flags: directories get `Document.FLAG_DIR_SUPPORTS_CREATE`; roots get
  `Root.FLAG_SUPPORTS_CREATE`; files keep `FLAG_SUPPORTS_WRITE`. `FS_NET` documents get
  none of these (writes still refused there).

## Part 3 — picker CREATE

`PickActivity.createDocument` currently refuses anything outside the primary volume
("Saving is only supported on the shared volume yet"). Change it: for a parent on the
primary volume keep `DocumentsContract.createDocument` against `externalstorage`; for any
parent our `DocUri` maps, create through **our** provider (`buildDocumentUri(authority,
parentDocId)`) and return the resulting URI with the same grant flags as today. Update the
string only if its text is now wrong.

## Constraints

- `rust/` edits are allowed in this task (F1 is a core-ordering bug), but keep them
  surgical and say exactly what changed.
- No changes to `DocIds`/`DocUri` semantics, the manifest, or network roots.
- No create/delete flag for anything whose operation is not implemented.

## Tests

- Core/JNI: F1 ordering (a failing truncating open must leave the file intact), create
  exclusive, remove empty vs non-empty dir, rename, move within root, and the F2 list.
- Provider/host where testable: name validation, flag computation, op→backend mapping.
- The device step (controller): probe app creates a file in Termux home via
  `ACTION_CREATE_DOCUMENT`, writes to it, then `ls -l` from Termux's side shows uid 1000;
  probe deletes it; probe renames a file; Acode's "Open folder" on Termux home works.

## Verify and quote

```
cd /home/comrade/builds/android/blazer-documentsui/rust && nice -n 15 cargo test
cd /home/comrade/builds/android/blazer-documentsui/android/rust-jni && nice -n 15 cargo test
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew assembleSystem
```

No install, no adb.

## Report

`.superpowers/sdd/documents-provider/task-3c-report.md`: per part what changed, the op
semantics (especially name validation and cross-root refusals), quoted results, and what
the device test should prove. Flag anything where a caller could lose data.
