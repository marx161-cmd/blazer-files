# Blazer Files — STATE

The one handover file for this project. Claude Code and DeepSeek (opencode) both
read it first and both update it when something changes. Newest state on top;
keep it short, move detail into `study/` or the docs.

Last updated: 2026-11-30 20:06 by OpenCode (pane clipboard + New file shipped and
device-verified on branch `pane-clipboard`; not merged to `main`). Before that:
OpenCode (git repo created; spec + plan written).

## Documents-provider track (phases 1-3c) — read the ledger first

The provider work is tracked task by task in
`.superpowers/sdd/documents-provider/progress.md` (briefs, reports, review files,
snapshots for diffs). As of 2026-11-30 05:33: 1, 2a, 2b, 3a and 3b are
**accepted** on device; **3c (create/delete/rename/move + picker CREATE) is
implemented through fix round 2, green locally, not yet reviewed (round 2) and not
installed** — reports `.superpowers/sdd/documents-provider/task-3c-report.md`,
`task-3c-fix1-report.md`, `task-3c-fix2-report.md`. Round 1: truncation is the last
step of a provider `w`/`wt`/`rwt` open (after the proxy fd exists; new
`nativeDocTruncate`), no `FLAG_SUPPORTS_MOVE`. Round 2 (from the review's F1-F4/T1):
`createDocument`/`openDocument` throw only the declared `FileNotFoundException` on
their failure paths, the `apps:` root no longer advertises create, a rename to the
same name (and a case-only rename) works, and the daemon's rename-onto-existing has
a test. C1 (numeric error codes not cross-checked against Rust) accepted as risk.
Nothing is installed since the 03:21 3b write test, so the phone still runs what that
report describes. The APK built here is `app-system-release.apk` 15,046,461 B, md5
`351af248a9eab6ba4ea35aa8303e26e8`.

## What this is

Replacement for the stock Android file picker (DocumentsUI) and for MiXplorer on
the Pixel 10 Pro: a Rust core with a thin Kotlin/Views app on top. Not an AOSP
fork; it re-implements the picker contract.

- Reference documentation (build commands, flavors, signing, install trap,
  promotion rules, known limits):
  `~/homelab/docs-consolidated/80-pixel-apps.md`, section "Blazer Files".
- Original spec: `SPEC.md`. Survey of the stock picker: `FORK_SCOPE_20261120.md`.
- Studies 01-04 and every review / fix round 05-15: `study/`.

## Where it stands (2026-11-29)

**On the phone (checked live 2026-11-30 20:06):**
- `com.android.documentsui` = our `system` flavor, `0.2-system`, versionCode
  3600, as an update in `/data/app`. It is the default picker. Current installed
  build: **2026-11-30 19:50:26**, md5 `a59a4fc5…`, 15,048,573 B (pane clipboard).
  Older 11-28 build backed up at `/sdcard/blazer-test/backup-0.2-system-3600.apk`.
- Clock warning: several stamps in this file written by DeepSeek on 11-29 are
  ahead of the real time (e.g. "22:05" written before 21:30). Take stamps from `date`.
- APatch module `/data/adb/modules/blazer_documentsui` overlays the stock APK
  with the same version. It must be disabled before the next OTA
  (queued in `70-crdroid-rom.md`).
- The `dev` flavor (`dev.blazer.files`) is NOT installed any more.

**What that build contains** (source files end 03:41:06, install 03:41:16):
- Core: local files, job engine, search, SFTP + SMB, archives, sorter, root
  helper `blazer-rootd`. Review rounds up to 14 closed
  (`study/15_fixes_review14.md`).
- Restyle (ds `blazer-files-restyle`, 11-28 01:33): glass theme as default
  (see-through panels over the wallpaper, blur), light holo flicker, 41 Daemon
  icons, and a **comrade** root row (SFTP over Tailscale using Termux's SSH key).

**Not verified by anyone yet:** the restyle and the comrade row were built
without a device and without screenshots. Nobody has recorded how the installed
system build looks or behaves: wallpaper show-through, blur, the holo overlay,
icon rendering, the root rows, picking a file from another app.

**Provider phase — DONE 2026-11-30 05:38** (plan
`docs/superpowers/plans/2026-11-29-documents-provider.md`, ledger
`.superpowers/sdd/documents-provider/progress.md`; all rounds reviewed, each
accept verdict in `study`-adjacent task reports):

- Our own `DocumentsProvider`, authority `com.android.documentsui.doc`, guarded
  by `MANAGE_DOCUMENTS`, publishes seven roots: `sd`, `dl`, `termux`, `apps`
  (synthetic, labels), `root` (uid 0), `tmp`, and — not yet enabled — `comrade`.
- Read: seekable proxy fds over the core (root/network) and real kernel fds
  (local). Write: `write_at` (core), `OP_WRITE_AT` + protocol v4, truncation as
  the *last* step so a failed open cannot empty a file, `in_place` so an aborted
  write never removes the file. CRUD: create-exclusive, delete (empty dirs only),
  rename (same-name is a no-op), same-root move; cross-root move refuses.
- Picker returns our URIs for every non-primary location (`OPEN_DOCUMENT`,
  `OPEN_DOCUMENT_TREE`, `EXTRA_INITIAL_URI`, CREATE). Root rows stay in the
  picker; network rows do not; our own data dir is refused in all three
  spellings. Primary storage still returns `externalstorage` URIs.
- Verified on the phone with a throwaway app (`dev.blazer.probe`, still
  installed): read 27 B byte-exact, write to an existing 40 B file truncated to
  17 B, create → write → rename → delete with the new file owned by **uid 1000**
  (Termux-readable).
- Deliberately not done: cross-root move, thumbnails, search/recent, `apps:`
  create; SFTP/SMB `write_at` is implemented but has never run against a server,
  so network writes are refused. Known risks: a lost truncate *reply* can still
  empty a file (R1); local rename has a narrow replace window; the pane still has
  no New/Paste buttons (the provider can now do both).

**Device facts for the provider work (checked live 2026-11-29 20:40-21:45):**
- Root works end to end: APatch entry `com.android.documentsui,0,1,10251,…`;
  `blazer-rootd` runs as uid 0 and `Root (uid 0)` lists `/` (20:42).
- Installed `system` flavor = uid **10251**, not 1000. `MANAGE_DOCUMENTS` is
  granted to us; MiXplorer (`com.mixplorer`, uid 10272, priv-app) only requests
  it, so it cannot list our future provider — it is not a test client.
- comrade accepts Tailscale SSH **"none"** auth from the phone, no key and no
  password (tested 21:20 and 21:45). The installed build's comrade row cannot
  work today: `NetIdentity.kt` assumes uid 1000 and Termux's key path.
- `Termux home` row is a local (privileged-free) row; Termux runs as uid 1000
  with 0700 data dirs, so that row can never work as written.
- Phase 0 baseline 2026-11-29 21:20, green: rust workspace 42 binaries / 348
  passed / 0 failed; gradle unit tests dev 123 + system 123, 0 failures,
  1 skipped each.
- Provider phase 1 **accepted 2026-11-29 22:06**: `com.android.documentsui.doc`
  is live on the phone with `sd:`/`dl:` roots, codec reviewed twice (canonical
  base64url only). Ledger:
  `.superpowers/sdd/documents-provider/progress.md`.
- Provider phase 2a **accepted 2026-11-30 01:20**: six roots live (`sd`, `dl`,
  `termux`, `apps`, `root`, `tmp`), read-only, served through a seekable proxy fd
  on the provider's own context; `termux:` lists 342 entries and reads are
  byte-exact. Two bugs earned their keep: the daemon had to `setns` into init's
  mount namespace (app namespaces hide other apps' data), and
  `RootBackend::local_route` was sending Termux paths to the app's own backend
  under a uid-1000 assumption that the installed flavor (uid 10251) does not
  meet. Details: `study/18_rootd_namespace_findings.md`.
  Phase 2b (picker returns our provider URIs) and the write phase (3a positional
  `write_at`, 3b writable fds, 3c CRUD) are all accepted — see the summary above.
- Two app layers, do not confuse them (checked 2026-11-29 21:30):
  `/data/app` update = the test loop (21:24 install, md5 `5742a2c4…`, wins over
  system); `/system/priv-app/DocumentsUI` = APatch/hybrid_mount overlay from
  `/data/adb/modules/blazer_documentsui`. The overlay currently pins the
  03:38 inode (`22a39e33…`) while the module file is 03:41 (`5792d257…`), so the
  system copy is stale until the next reboot. Promotion into the module is the
  gated ROM flow; the module must be disabled before any OTA.

**Pane clipboard + New file — DONE 2026-11-30 20:06.** Branch `pane-clipboard`
(commits `b386eb6..f7d28f6`; spec `docs/superpowers/specs/2026-11-30-pane-clipboard-design.md`,
plan `docs/superpowers/plans/2026-11-30-pane-clipboard.md`, ledger and reports in
`.superpowers/sdd/2026-11-30-pane-clipboard/`):

- Tap **Copy/Cut** fills a process-wide clipboard with the selection resolved to
  job sources at copy time; **Paste** shows the same destination summary as the
  existing copy flow and submits the existing job. Long-press Copy/Move keeps the
  old choose-destination flow. The picker hides Paste.
- A completed **cut** clears itself; a **copy** stays. Cut into the item's own
  folder and pasting a folder into itself are refused; a second paste while one
  runs is refused; a stale marker is released on `onStart` so Paste cannot wedge.
- **New → New folder / New file.** This also fixed a latent bug: both job calls
  targeted the *parent* directory, so New folder had never worked.
- Device-verified: 0-byte file + folder created, duplicate name refused, copy
  sd→Termux (source kept), move sd→Termux (source gone, mtime kept), rotation
  keeps Paste, both refusals show their toast and create nothing. 225 tests per
  flavor; two Rust failures in the full run were load flakes (pass in isolation).
- Review: Task 1 clean, Task 2 caught the parent-target Critical (fixed), Task 3
  caught the stale-marker wedge (fixed); three minor items deferred to the final
  review triage. Not merged to `main` yet.

## Next steps

0. Provider phase and the pane clipboard are **done** (summaries above). Next
   work starts from branch `pane-clipboard` merged or fast-forwarded into `main`.
1. Candidates, in the order I would take them:
   a. ~~Pane New / Paste~~ **shipped 2026-11-30 20:06** (summary above).
   b. **Network roots** (plan phase 4): `fs-net` SSH "none" auth + app-owned
      `known_hosts`, then publish `comrade` as a provider root and allow writes
      only after a live SFTP `write_at` round-trip.
   c. **Restyle verification** — nobody has recorded how the installed build
      looks or behaves (wallpaper show-through, blur, holo overlay, icons).
2. Everyday use: the operator uses the pane daily. Record any restyle or
   behaviour complaint here; the clipboard flows passed their device pass. The
   restyle itself still has no recorded look review.
3. Step 4 of the old plan, not started: archives UI, SMB place creation, sorter
   UI, Immich. The core has a third review still owed for the network / archive /
   sorter code before that.
4. ROM promotion: path C in `FORK_SCOPE_20261120.md`; versionCode must go above
   3600. The APatch overlay is stale (pins the 11-28 03:38 inode) and must be
   refreshed or disabled before any OTA.

## Decisions by the user (do not reopen)

- Plan (corrected 2026-11-27): **MaterialFiles** = the plumbing to replicate in
  Rust; **FilePipe** = the automatic file sorter, integrated natively;
  **twig** = where the UI layout comes from. Clones:
  `~/builds/android/filemanagers/`. All three GPL-3.0. "Keep the stock picker's
  face" (11-26) is NOT the plan.
- Network: SFTP + SMB + Immich. No FTP, no WebDAV. zstd wanted. Image picks stay
  with the Immich photo picker (`codes.dreaming.cloudmedia`, open source; use it
  and the Immich app as the reference for step 4; licences not checked).
- SMB: pure-Rust `smb` crate in blocking mode, Samba user `blazer`, password in
  `~/.config/blazer-files/smb.env` (never print it).
- Look (2026-11-28): Daemon-Icons (`~/.local/share/icons/Daemon-Icons/`,
  GPL-3), see-through panels like the rest of the phone, the dock's hologram
  flicker in a lighter version (reference: the Lawnchair fork's edge dock).

## Working method

- The tree is a **git repository** since 2026-11-30 (initial commit `69e6747`):
  one commit per task. `.gitignore` covers every cargo `target/` (including
  `android/rust-jni/` and the `study/*_review_proofs/` copies), Gradle
  `build/`/`.gradle/`, and `local.properties`.
- DeepSeek writes, an Opus agent reviews with proof programs
  (`study/NN_review_proofs/run.sh`), DeepSeek fixes. Both reviewers found real
  data-loss bugs behind green tests, so do not skip the review.
- One fresh ds session per round; long sessions get confused. ds sessions can
  stall silently: check `ds list` activity times.
- `rust-jni` depends on the core by path and must not edit `rust/`.
- A raw adb install of this app needs `BLAZER_SYSAPP_INSTALL_OK=1`.
- Throwaway test folder on the phone: `/sdcard/blazer-test/`.

## Known open defects (chosen not to fix so far)

- fsync per extracted file (slow), no size cap on decompression, a possible
  `.blazer-bak-*` leftover after a dropped SFTP fallback rename.
- `android/README.md` still says the dev flavor is debug-signed; it is
  platform-signed.
- Known limits of the picker: see the docs section named above.
