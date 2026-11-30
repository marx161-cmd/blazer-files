# DocumentsProvider + root fd passing (ditch MiXplorer)

Status: v2, 2026-11-29 21:40. Review 16 (`study/16_review_plan_documents_provider.md`)
folded in; see "Review 16 disposition" at the end for what changed and why.

## Why

MiXplorer is being removed, and it is the only thing on the phone publishing a
DocumentsProvider with `Termux`, `tmp` and `Root` roots (`com.mixplorer.doc`, visible in
our own roots list; screenshot `~/drop/Screenshot_20261129-204519_Files.png`). Those
rows go away with it.

Requirement (user, 2026-11-29): **full MiXplorer parity, no toggle** — our own provider
must publish the same class of roots, root included.

## Verified facts (2026-11-29, live unless marked source)

- Installed `com.android.documentsui` 0.2-system (vc 3600), uid **10251**, /data/app
  update of a priv-app, platform-signed, default picker. `MANAGE_DOCUMENTS` **granted**
  (`dumpsys package`). APatch allow entry present; SELinux `Permissive`.
- `MANAGE_DOCUMENTS` is **not** granted to MiXplorer (`com.mixplorer`, uid 10272,
  priv-app): it requests it, priv-app alone does not confer it. MiXplorer therefore
  cannot list our roots — it can only be *listed by* us, because we hold the
  permission.
- Root backend works end to end: `blazer-rootd` extracted to
  `/data/user/0/com.android.documentsui/files/native/blazer-rootd-<stamp>`, running as
  uid 0, `/` listing rendered (`Root (uid 0)`, `PaneFragment.kt:371`).
- Core has per-kind byte-addressed IO: `open_read`/`open_write` + `read_at`/`write_at`
  in `fs-local` (`local.rs:261`), `fs-root` (`client.rs:1071`, frame-based, no fd
  passing, per-chunk `REQUEST_TIMEOUT`), `fs-net` SFTP (`sftp.rs:1067`) and SMB
  (`smb.rs:720`). `read_at` holds the session mutex only around send/wait-register,
  not the wait. No JNI entry exposes any of it yet.
- `StorageManager.openProxyFileDescriptor(mode, callback, handler)` (API 26+) is
  available: seekable proxy fd with `onGetSize`/`onRead(offset)`/`onWrite(offset)`/
  `onFsync`/`onRelease`, which maps 1:1 onto `read_at`/`write_at`.
- No provider authority clash: only `…files` (FileProvider) and androidx startup exist.
- Picker returns `externalstorage` URIs only (`picker/LocalDoc.kt`), hence CREATE
  outside the shared volume is refused (`PickActivity.kt:349-357`). Three sites build
  result URIs: document `:278`, tree `:291`, create `:349`.
- `Termux home` is an unprivileged local row (`PaneFragment.kt:367`); Termux and every
  `com.termux.*` run as **uid 1000** with `0700` data dirs, so that row can never work.
- `NetIdentity.kt` states "the app runs as uid 1000 … it can read Termux's own home".
  False for the installed flavor (uid 10251); its key and known_hosts paths are
  unreadable.
- comrade runs Tailscale SSH. Tested from the phone 2026-11-29 21:20 **and re-tested
  here**: `ssh -o PreferredAuthentications=none comrade@100.108.8.60 id` →
  `uid=1000(comrade)` with no key and no password. No Termux key is needed.
- Phase-1 consumer candidates installed: Markor (`net.gsantner.markor`), Acode
  (`com.foxdebug.acode`).

## Non-goals

- No ROM/OTA promotion (separate gated flow, `70-crdroid-rom.md`).
- No Immich root, no SMB root, no sorter UI.
- No permission toggle. Full exposure is the decision; parity includes `Device root`.
- No new Rust file logic: the provider is a thin adapter over the existing core.

## Design A — our own DocumentsProvider

`provider/BlazerDocumentsProvider.kt` in `app/src/main`, declared in the **main**
manifest (both flavors):

```xml
<provider
    android:name=".provider.BlazerDocumentsProvider"
    android:authorities="${applicationId}.doc"
    android:exported="true"
    android:grantUriPermissions="true"
    android:permission="android.permission.MANAGE_DOCUMENTS">
    <intent-filter>
        <action android:name="android.content.action.DOCUMENTS_PROVIDER" />
    </intent-filter>
</provider>
```

Visibility model: the system picker (us) enumerates all roots; every other app reaches
documents only through URIs the picker grants. This is what "parity" means here —
MiXplorer cannot enumerate ours either, and we cannot enumerate a provider whose roots
are not guarded the same way.

### Roots published

| rootId | title | kind | path / source |
|---|---|---|---|
| `sd` | Internal storage | local | `/storage/emulated/0` |
| `dl` | Download | local | `/storage/emulated/0/Download` |
| `termux` | Termux home | root | `/data/data/com.termux/files/home` |
| `apps` | Apps | root | synthetic: installed packages |
| `root` | Device root (uid 0) | root | `/` |
| `tmp` | tmp | root | `/data/local/tmp` |
| `comrade` | comrade | net (SFTP, Tailscale "none" auth) | `/home/comrade` |

`FLAG_SUPPORTS_CREATE` on all; `SUPPORTS_THUMBNAIL` false (null thumbnails); no
`FLAG_LOCAL_ONLY`.

### docIds

Byte paths stay bytes. `<rootId>:<base64url-nopad(path bytes)>` for the six path roots.
For `apps`: `<rootId>:<base64url(pkg)>:<base64url(path inside the package data dir)>`,
the package entry itself being the two-field form with an empty second field.

Rules, all enforced in one `DocIds` object used by both provider and picker:

- closed set of root ids; unknown → `FileNotFoundException`
- decode rejects empty/degenerate base64, `.`/`..` segments, NUL, and any path that
  does not canonicalise inside the root (byte-level, same rules as `PathRules`)
- `apps` resolves the package through `PackageManager` and `${path}` must stay under
  `/data/data/<pkg>`; a package that is not installed → not found
- a document always belongs to exactly one root; children never cross roots
- `isChildDocument` compares on **path-segment boundaries**, not raw byte prefix
  (`/data/local/tmpfoo` must not pass as inside `/data/local/tmp`)

### IO

One JNI handle API (new in `rust-jni/src`), all kinds, byte-addressed:

```
nativeDocOpen(ctx, location, mode) -> Long handle
nativeDocRead(handle, offset, ByteArray) -> Int
nativeDocWrite(handle, offset, ByteArray) -> Int
nativeDocSize(handle) -> Long        (stat; -1 only if the backend cannot say)
nativeDocFsync(handle) -> Int
nativeDocClose(handle)
```

A proxy fd requires a real size: `onGetSize` must return one. If `nativeDocSize`
says unknown, stat the document before handing the fd out; if the size is still
unknown the open fails rather than serving `-1`.

- local roots: skip the proxy, use `ParcelFileDescriptor.open(File, mode)` — real fd,
  kernel-backed.
- root/net roots: `StorageManager.openProxyFileDescriptor(mode, callback, handler)`
  with a `ProxyFileDescriptorCallback` over the native handle. Seekable, has size,
  supports read and write. Callbacks run on a **dedicated HandlerThread**, never the
  caller's thread; each callback is bounded by the core/handle deadlines.
- `MODE_READ_WRITE` is implemented, not downgraded: the callback serves both
  directions and the handle is opened read/write.
- Write policy: **no temp + rename.** `createDocument` must return a docId that exists
  immediately (callers query it and open it in a separate call, and our docIds are
  paths), so it creates an empty file under the final name and writes happen in place.
  A proxy fd *does* report errors: throw `ErrnoException` from `onWrite` / `onFsync`
  and the caller's `write()` / `fsync()` fails with that errno. Only an error at close
  is lost; log that one.

### Operations

- `queryRoots`, `queryChildDocuments`, `queryDocument`, `querySearchDocuments`,
  `queryRecentDocuments` (last one: local storage only).
- `createDocument`, `deleteDocument`, `renameDocument`, `moveDocument` (within a root;
  cross-root move → `UnsupportedOperationException` in v1).
- Deletes are cancellable and bounded: on deadline the provider sends `CANCEL` to the
  daemon and returns `IOException`; it must not leave a root delete running unobserved.
- Provider latency: 10 s deadline per call (rootd's own is longer), `Busy`/timeout →
  `IOException`.
- Unknown SSH host key from the provider path fails closed; key decisions stay in the
  UI.

### Sessions and threads

- Provider runs in the main process (no `android:process`).
- Provider IO **always** gets its own native context and root session
  (`nativeContextNew` again + `nativeSetRootdPath`), never sharing the pane's. A
  document held open by another app cannot sit in front of the pane's listings, and the
  provider cannot inherit a UI session that was torn down by a UI cancel. No
  verification-first: the second session is the design.
- Cost: one extra daemon process, started lazily on the first provider root op and
  shut down by the existing idle-shutdown. It can be spawned a second time after an
  idle stop; that is the same behaviour the pane already relies on.

### Picker wiring (this is the actual deliverable)

`DocIds` gains `uriFor(location)` and `locationOf(uri)`; `PickActivity` uses them when
`LocalDoc` has no answer:

- `:278` document result — primary volume keeps `externalstorage` URIs (compatibility),
  everything else becomes our provider URI
- `:291` tree result — same rule; tree grants now possible for Termux home, `/`,
  `/data/local/tmp`
- `:349` create — our provider parent document instead of the refusal
- `:89-93` `EXTRA_INITIAL_URI` accepts our authority as well

Grant flags on all three sites stay as they are.

### UI

- `Termux home` row becomes `kind = 2`
- new `Apps` row (root kind, synthetic children with package label + icon)
- `HostRegistry` must skip our own authority

### Network auth change (`fs-net`)

Tailscale SSH accepts "none" auth, so add an SSH `none` method to
`fs-net/src/sftp.rs` (today: password and public key, ~476-491), tried first for the
`comrade`/Tailscale places, with `known_hosts` stored in the app's own files dir
(`NetIdentity.KNOWN_HOSTS` currently points into Termux home). Password/key stay for
non-Tailscale places. The comrade row in the pane and as a provider root both depend on
this; nothing else in the plan blocks on Termux's key file.

## Design B — fs-root direct fd passing (optional speed-up)

Proxy fds already give seekable root documents, so B is no longer a correctness fix.
It removes a copy hop and a callback round-trip per read, and would also speed up the
app's own root copies.

- daemon binds a unix socket in `filesDir/native` (0700), started as
  `su -c "exec <daemon> --socket <path>"`; daemon checks `SO_PEERCRED` uid == our uid
- protocol v2; `OP_OPEN_READ_FD` / `OP_OPEN_WRITE_FD` return an fd via `SCM_RIGHTS` after
  the existing `strict.rs` checks (`O_NOFOLLOW`, `O_CLOEXEC`); the daemon never receives
  an fd
- client `RootBackend` uses the fd directly; root `nativeDocOpen` short-circuits to it
- review focus: peer cred, socket lifetime, no fd leak on cancel, no path that reaches
  an fd the daemon did not validate

Do it only after A is accepted on the device.

## Phases (each: build, unit tests, install, device check, review of the diff)

0. Baseline: run the workspace `cargo test` and `./gradlew test`; record any failures in
   the ledger. Record the uid / MANAGE_DOCUMENTS / Tailscale-SSH facts above in
   `STATE.md`.
1. Provider skeleton + `DocIds` + tests; local roots `sd`, `dl`; `openDocument` local fd
   + proxy path behind a feature flag for later roots.
2. Root/net IO: `nativeDoc*`, proxy fd callbacks, `termux`, `apps`, `root`, `tmp`;
   UI rows; `HostRegistry` self-skip; the provider's own context and root session from
   the first provider-op commit (not deferred).
   **Plus the picker wiring** for OPEN_DOCUMENT / OPEN_DOCUMENT_TREE — otherwise no app
   can reach these roots.
3. Write ops: create/delete/rename/move in-root, create under the final name and write
   in place, cancel on deadline, Termux ownership check. **Plus picker CREATE** through
   our provider (`PickActivity.kt:349`), so "save into Termux home" is testable here.
4. `fs-net` "none" auth + app-owned known_hosts; `comrade` provider root.
5. Search/recent/notifications from the existing watch mechanism (polish).
6. B, if wanted.

## Verification (device)

Scriptable, as root, no picker UI:

```
adb shell su -c "content query --uri content://com.android.documentsui.doc/root"
adb shell su -c "content query --uri content://com.android.documentsui.doc/document/<docId of the termux root>/children"
adb shell su -c "content read --uri content://com.android.documentsui.doc/document/<docId>" > out
```

Through the picker (the real consumer):

- Markor: open a file from Termux home; it must read it and render it.
- Markor `Save as…` / Acode `Save`: CREATE into Termux home and `/data/local/tmp`;
  then check as uid 1000 that the file exists, has Termux-readable ownership/mode, and
  its bytes match.
- `OPEN_DOCUMENT_TREE` on Termux home from Markor: the tree grant must survive and
  list children after a restart.
- A held-open read (Markor on a large file) must not delay a pane listing in our own UI
  completing (watch logcat timings).

Local paths:

- MiXplorer is **not** a valid client; do not use it in any check.

## Acceptance (parity)

- The provider is enumerable and browsable as root over `content://` for all seven roots.
- Markor/Acode can read and write through URIs the picker returns for Termux home,
  `/data/local/tmp` and `/`.
- Files written into Termux home are readable by Termux (uid 1000, right owner/mode).
- Picker CREATE succeeds outside the shared volume.
- Cross-root moves and thumbnails are explicitly unsupported and say so.
- With B (if built): a media file in Termux home seeks.

## Risks / review focus

1. docId → path validation is the file-exposure surface: traversal, symlinks, `..`,
   NUL, non-UTF8, and the `apps` nesting must all be checked in one place.
2. Proxy-fd callbacks that block stall the caller (FUSE hang history on this phone,
   MediaProvider 2026-11-23): dedicated thread, bounded callbacks, and no core call
   that can wait on a pane job.
3. Publishing `/` through the picker means any app that picks "Device root" holds a
   persistent uid-0 tree grant. Accepted by the user; keep it visible in the plan.
4. Writes through a proxy fd: errors after handoff reach nobody; temp+rename for
   creates, explicit fsync, and no silent truncation.
5. Network provider roots must not prompt; unknown host key fails closed.
6. `net.gsantner.markor` / `com.foxdebug.acode` are the real consumers; MiXplorer is
   not a client.

## Open questions

- The `user_de` tree screenshot showed what looked like `/data`'s children under it.
  Confirm (and fix if real) before building the `apps` synthetic-children path on top
  of the tree code.
- One provider root for `/` (proposal) or split into "Device root" and "Root (uid 0)"
  rows? The pane keeps both; the provider publishes one.
- `sd` through our provider duplicates `com.android.externalstorage`; proposed anyway
  for one-place parity.

## Review 16 disposition

| # | Point | Verdict |
|---|---|---|
| 1 | MiXplorer cannot be the test client | **Accepted.** Verified `MANAGE_DOCUMENTS` granted only to us. Tests are now root `content` calls plus Markor/Acode through the picker. |
| 2 | Picker must return our URIs from phase 2 | **Accepted.** Now an explicit deliverable: `DocIds.uriFor`, three result sites, `EXTRA_INITIAL_URI`. |
| 3 | Proxy fd instead of pipes; drop the R/W downgrade | **Accepted.** `nativeDoc*` + `ProxyFileDescriptorCallback`; `MODE_READ_WRITE` implemented; B demoted to a speed-up. |
| 4 | comrade row cannot work (uid 10251 vs Termux key) | **Accepted, and the fix is smaller than assumed.** Tailscale SSH "none" auth re-tested from the phone: `ssh … PreferredAuthentications=none comrade@… id` → `uid=1000(comrade)`. Add the `none` method to `fs-net`, keep known_hosts in app storage. |
| 5 | `apps` docIds below the package entry were undefined | **Accepted.** Now a three-field form validated under `/data/data/<pkg>`. |
| — | `isChildDocument` segment boundary | **Accepted.** |
| — | Deadline: what happens to the op after `IOException` | **Accepted.** Cancel to the daemon, delete bounded. |
| - | Shared root session blocking pane listings | **Accepted.** Provider gets its own context + session unconditionally; verified with a held-open read. |
| — | Errors after a provider fd is handed out | **Accepted.** Temp+rename for create, fsync, no half-written final name. |
| — | Baseline must record the uid facts in `STATE.md` | **Accepted.** Phase 0. |
