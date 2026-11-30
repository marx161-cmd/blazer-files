# Review 16 — plan `docs/superpowers/plans/2026-11-29-documents-provider.md`

Reviewer: Claude, 2026-11-29 ~20:45 (times in this file corrected 21:32; they were guessed too late). Sanity check of the plan, not of code.
Device facts below were checked live on the Pixel the same evening.

Verdict: the direction is right (own DocumentsProvider behind `MANAGE_DOCUMENTS`,
thin adapter over the core, real fds for root later). Change the five points
under "Must change" before building.

## Must change

**1. MiXplorer cannot be the test client.** The plan's phase 1-3 device tests and
the first acceptance line use "MiXplorer sees Blazer Files". MiXplorer
(uid 10272, priv-app) requests `MANAGE_DOCUMENTS` but does not hold it
(`dumpsys package com.mixplorer`: 0 lines `MANAGE_DOCUMENTS: granted=true`; the
permission is signature / documenter-role, priv-app is not enough). It can
never list our roots. Risk 5 in the plan is therefore wrong.
Use instead: (a) `adb shell su -c "content query --uri content://com.android.documentsui.doc/root"`
and the same for children / `content read`; (b) another app opening the picker
(`OPEN_DOCUMENT`, `CREATE_DOCUMENT`, `OPEN_DOCUMENT_TREE`), picking inside
Termux home, then reading and writing through the returned URI.

**2. The real goal is missing from the phases: returning OUR URIs from the
picker.** Other apps reach files only through the picker. Today a pick returns
an `externalstorage` URI (`picker/LocalDoc.kt`), which is why only the shared
volume can be picked. The plan changes this only for CREATE (phase 5). Needed
from phase 2 on: one mapping pane location -> provider docId, used by
OPEN_DOCUMENT, OPEN_DOCUMENT_TREE and CREATE for every non-primary location,
with the grant flags PickActivity already sets. Without it the provider exists
but nothing hands out its URIs.

**3. Pipes for root/net files: use a seekable proxy fd instead.** A pipe fd
breaks every caller that seeks or asks for the size (media players, PDF and
zip readers, anything using FileChannel). `StorageManager.openProxyFileDescriptor`
with a `ProxyFileDescriptorCallback` (`onGetSize`, `onRead(offset)`,
`onWrite(offset)`, `onFsync`, `onRelease`) maps directly onto the core's
existing `read_at` / `write_at` and gives a seekable fd and real read-write
mode. Give it its own HandlerThread and a deadline per callback: a callback
that blocks stalls the caller, and this phone has a FUSE hang history
(MediaProvider, 2026-11-23). With that, Design B becomes a speed-up, not a
correctness fix, and can stay last.
Also drop the `MODE_READ_WRITE` rule in the plan (hand back a read-only fd and
log it): the caller's writes would fail later with no explanation. Either
support the mode or throw.

**4. The comrade row cannot work in the installed build.** `NetIdentity.kt`
assumes the app is uid 1000 and reads Termux's `~/.ssh/id_ed25519` directly.
Only the `dev` manifest has `sharedUserId=android.uid.system`; the installed
`system` flavor is uid 10251, and Termux's home is `0700` owned by 1000. **Fix (user's point, tested
2026-11-29 ~20:50): no key is needed.** comrade runs Tailscale SSH (`RunSSH: true`);
from the phone, `ssh` with public-key login off and no password logged in as
`comrade`. So: add SSH "none" authentication to `fs-net/src/sftp.rs` (today only
password and public key, ~lines 476-491), tried first for Tailscale hosts, and
keep `known_hosts` in the app's own storage instead of Termux's. Do not read
Termux's key. Key / password login stays for non-Tailscale places. Phase 4 depends on this; say so there. The same
holds for the `Termux home` row, which the plan already moves to the root kind.

**5. docIds below the `apps` root are undefined.** The plan gives
`apps:<base64(packageName)>` for the package entry and says "never accept a
path there", but files inside a package folder need ids too. Define it, for
example `apps:<base64(pkg)>:<base64(relative path)>`, validated against that
package's data dir.

## Should change

- `isChildDocument` "byte-prefix check": compare on a path-segment boundary,
  or `/data/local/tmp` also matches `/data/local/tmpfoo`. This check is what
  confines a tree grant.
- The 10 s deadline: say what happens to the operation after the caller got
  its `IOException` (a big delete must be cancelled, not left running).
- One shared root session: check that a long read from another app (a video
  held open) does not block the pane's root listings. If requests are strictly
  serial per session, give provider IO its own session.
- Write through a provider fd: errors after the fd is handed out reach nobody.
  At least do not leave a half-written file under the final name on failure.
- Phase 0 baseline: also record the uid facts above in `STATE.md`.

## Fine as proposed

- Provider in the main manifest, exported, guarded by `MANAGE_DOCUMENTS`,
  authority `${applicationId}.doc`; `HostRegistry` skipping its own authority.
- Closed set of root ids, byte paths in base64url, no cross-root documents.
- Publishing `Internal storage` too; one provider root for `/`.
- "Full exposure, no toggle" is the user's decision. Note what it means: a tree
  pick on `Device root` gives that app lasting uid-0 read and write.

## Second pass on plan v2 (Claude, 2026-11-29 21:05)

Verdict: **good to build.** All points of the first pass are taken in correctly.
Three corrections, none of them changes the design:

1. **Drop temp + rename for `createDocument`** (this came from my own loose
   wording above). `createDocument` must return a docId that exists at once: the
   caller queries it and opens it in a separate call, and our docIds are paths.
   So create an empty file under the final name. Write in place. A proxy fd CAN
   report errors: throw `ErrnoException` from `onWrite` / `onFsync` and the
   caller's `write()` / `fsync()` fails with that errno. Only an error at close
   is lost; log that one.
2. **`onGetSize` must always return a real size** for a proxy fd; the `-1 =
   unknown` case of `nativeDocSize` has to be resolved (stat) before the fd is
   handed out, or the open fails.
3. **The scripted check uses a wrong address form.** Children of a root are
   `content://com.android.documentsui.doc/document/<docId of the root folder>/children`,
   not `/root/termux/children`. `/root` for the roots list is right.

Order: picker CREATE sits in phase 4 next to comrade but only needs phase 3
(write ops). Move it to phase 3 so "save into Termux home" can be tested
there.
