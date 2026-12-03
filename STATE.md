# Blazer Files — STATE

The one handover file for this project. Claude Code and DeepSeek (opencode) both
read it first and both update it when something changes. Newest state on top;
keep it short, move detail into `study/` or the docs.

Last updated: 2026-12-03 23:59 by Claude Code (fix round + partial phone
test on `step4-ui`, see "Fix round 2026-12-03 evening" below). Before that:
2026-12-03 20:05 by Claude Code (step 4 on branch `step4-ui`:
third core review + archives UI + sorter UI built and installed; SMB place
creation already existed — see "Step 4" below). Before that: 2026-12-01 11:10 by OpenCode (network places: SMB verified read +
write on the real DDRXT4 share, both gates on; branch merged to `main`). Before
that: 2026-12-01 03:05 by OpenCode (network places: whole-branch final
fix wave — provider refreshes the place store on every document call, publication
gated on a per-transport **read** round-trip, SMB therefore not published, minor
fixes; build installed). Before
that: 2026-12-01 02:05 by OpenCode (network places task 6: per-transport
write gate, SFTP round-trip verified, SMB read-only; build installed). Before
that: 2026-11-30 21:43 by OpenCode (pane clipboard + New file merged to `main`
and installed; branch deleted). Before that:
OpenCode (git repo created; spec + plan written).

## Step 4 — branch `step4-ui` (2026-12-03), NOT merged to `main`

Commits `7638b4f..ccf2234` on top of `main` 586a825. The owner decides the
merge after looking at it.

- **Third core review done**: `study/19_review_core_net_archive_sort.md`
  (Opus reviewer, proofs in `study/19_review_proofs/`). Review-10 items: 9
  fixed, 1 partly (NEW-6), 5 open nits/lows, 2 open on purpose. New: R19-1,
  R19-3, R19-4, R19-5 (Medium), R19-6..9 (Low).
  - **Fixed on the branch**: R19-1 (Skip in a solid 7z), R19-3 (tar paths over
    100 bytes), R19-4 (`.blazer-pack-*` left on cancel), R19-6 (zip folders
    0755) in `6d02e7d`; R19-5 (run ids shared between rules on one journal) in
    `544d4d8`. Plus a bug found while building: archive listings showed a
    folder twice (`7638b4f`). Regression tests: `fs-jobs/tests/review19.rs`,
    `fs-sort/tests/review19.rs`, `fs-archive/tests/archive.rs`.
  - **Still open (known)**: R19-7 (a sorter destination folder that cannot be
    created aborts the run), R19-8 (known_hosts read outside the write lock),
    R19-9 (non-UTF-8 names in a zip pack are mangled), B6 (one bad entry
    aborts a whole extract), SMB hidden flag, `evict_idle` unused.
- **Archives UI — done, installed.** Tap an archive file (zip, tar, tar.gz,
  tar.zst, tar.xz, 7z, single gz/xz/zst) and it opens in the tree like a
  folder (location tag 4, `rust-jni/src/archive.rs`; read through the folder's
  own backend, so archives on places and root folders work too); tap again to
  close it. Inside: Properties and Copy only (copy out = extract selected);
  move/delete/rename/new/paste into it are refused. Row menu: **Extract here**,
  **Extract to other pane** (always into a new folder named after the archive)
  and **Compress…** (zip, tar.zst, tar.gz, tar; zip password only to phone
  storage). Password: an encrypted entry asks in the question dialog and
  retries; an extract that failed for the password asks once and re-runs; a 7z
  with encrypted names asks before listing. Device check 2026-12-03 20:00:
  `holiday.zip` in `/sdcard/blazer-test/archives` opened in the tree
  (screenshot below); deeper device checks were stopped because the owner was
  using the phone.
- **SMB place creation — already existed.** The add/edit dialog (menu → Add a
  network place) has had SFTP/SMB, domain, password and `share[/path]` since
  network-places task 5; DDRXT4 was added through it on 2026-12-01. The gate is
  per transport, so a new SMB place is published and writable at once (SMB
  passed both round-trips). **Tried and dropped: "Find shares".** The `smb`
  crate's `list_shares` binds srvsvc with NDR64 only and comrade's Samba
  rejects it (`ProposedTransferSyntaxesNotSupported`); share discovery would
  need our own NDR32 DCE/RPC client. Open question for the owner.
- **Sorter UI — done, installed.** Menu → **Sorter**: rule list (stored in the
  app prefs `blazer_sorter`), editor (name, from folder, subfolders, move/copy,
  to folder, layout `{kind}`/`{ext}`/`{year}`/`{year}/{month}`/`{kind}/{year}`,
  type or extensions, conflict policy, minimum age), **Preview** = the core's
  dry run, **Run** = one job in the job list, **History** with **Undo** from
  the journal `files/sorter/journal.jsonl`. Rust validates each rule before
  it is saved (`rust-jni/src/sorter.rs`, rule = `fs_sort::SortRule` JSON).
  Manual runs only, Move/Copy only; nothing runs on arrival. Not yet looked at
  on the phone.
- **Known limits found**: a zip entry's time shows one hour late (the zip DOS
  time is read as UTC; `holiday/` showed 20:51 for 19:51); sorter templates
  use UTC dates (`{day}` can be off near midnight); the APK grew 1.9 MB
  (19.26 → 21.20 MB, fs-sort + serde_json linked).
- **Tests on `ccf2234`**: rust workspace 375 in 44 bins (one parallel-run load
  flake, a full re-run green), rust-jni 65, gradle 286 per flavour (1 skipped
  each), lint clean.
- **Installed**: `0.2-system` vc 3600, lastUpdateTime **2026-12-03 20:00:41**,
  md5 `804da2401c6ec8ffc2adb04bc1ecdc0e`, 21,200,045 B, built from
  `ccf2234` (branch, not main). Way back: the 12-01 build is `main` 586a825
  (`a80fb482…`).
- Screenshot: `/tmp/claude-1000/-home-comrade-homelab/7f692cd9-d597-43fd-ad39-1645c19db511/scratchpad/shots/01_archive_open.png`
  (scratch, not durable).

**Fix round 2026-12-03 evening (Claude Code, branch `step4-ui`, commits
`4e29c83..4ccd098`):**
- `4e29c83` R19-7: a sorter destination folder that cannot be created fails
  that one item (Failed line + job error + warning text); the run goes on.
- `403e1f8` sorter date folders use local time at each file's own mtime
  (DST-aware, chrono `Local`; on Android via `persist.sys.timezone` + tzdata).
- `ff75b02` zip entry times: the extended-timestamp field (UTC) wins; else the
  DOS time is read as LOCAL time (was read as UTC = one hour late). Our zip
  pack now stores each entry's real mtime (was "now in UTC").
- `055ff57` B6: an entry the destination refuses (invalid name, access denied,
  not a dir, exists, not supported…) is counted and reported; the extract goes
  on (all formats, hardlinks, symlinks). Cancel / no space / wrong password /
  dropped link / broken stream still end it.
- `72e191b` R19-9: a non-UTF-8 name is left out of a zip with a warning (the
  zip writer only takes UTF-8; lossy names could collide).
- `ff34bd8` R19-8: known_hosts lock held across the whole read-modify-write
  (a 16-thread test lost lines every run without it).
- `2f16c25` UI: a job that finished but left items out shows a dialog with the
  first three warning texts (`blazer_job_error` returns them when there is no
  fatal error) instead of a plain "Finished".
- `4ccd098` extracted files keep the entry's mtime (found on the phone: every
  extracted file got "now"); best effort, no-follow `set_attrs`.
- Tests: rust workspace **382** / 46 bins, rust-jni **66**, gradle **286 per
  flavour** (1 skipped each, run on `2f16c25`; `4ccd098` touches Rust only),
  lint clean.
- Installed **2026-12-03 23:39:19**: `0.2-system` vc 3600, md5
  `b653deafd83d21892d96f03b1a47a5a2`, 21,266,037 B, built from `4ccd098`.
  (22:48 build `86f038c2…` = `2f16c25`.) Way back: `804da240…` (ccf2234) or
  the 12-01 main build `a80fb482…`.
- **Phone test (hidden display, 2026-12-03 23:00-23:25)** — only short
  windows: `pixel-vscreen` renders nothing while the phone dozes (the scrcpy
  display joins display group 0 and goes OFF with the main screen; the tool's
  header claim "works while off" is wrong on this ROM). Never woke it.
  - WORKED: tree browse into `plain.zip` and `docs.tar.zst` (folders and
    files listed, sizes right); zip entry time now 14:30 = correct (Info-ZIP
    zip made 14:30 CEST); row menu shows Extract here / Extract to other pane
    / Compress…; **Extract here** of `plain.zip` → new folder `plain/`,
    all files byte-exact (md5 of the 20 KB blob matches).
  - BROKEN → fixed: extracted files had "now" as mtime (`4ccd098`).
  - NOT YET RUN on the phone (screen went off): Extract to other pane (was
    open, pane B = `comrade:/home/comrade/tmp`), Compress zip / tar.zst /
    password zip, `locked.zip` + `hidden.7z` password flows, 7z / tar.gz
    browse, Sorter (rule, Preview, Run, History, Undo; test files ready in
    `/sdcard/blazer-test/sortsrc`: `midnight.jpg` = 2026-07-01 01:30 CEST
    must land in `…/2026/07` with a `{year}/{month}` layout), SMB place
    add/edit dialog. Test archives: `/sdcard/blazer-test/vt/` (`plain.zip`,
    `locked.zip` + `hidden.7z` password `secret1`, `docs.tar.zst`,
    `docs.tar.gz`, `docs.7z`).
- Found: an old `cargo test -p fs-net --release` (`smb_real`, started
  ~2026-11-27) is still hanging on comrade (pid 1148829); not touched.

**Open questions for the owner (step 4):** (review items R19-7/8/9 and B6
needed no decision; all fixed above.)
1. Merge `step4-ui` into `main` after you have looked at it?
2. Share discovery for SMB places: worth writing our own NDR32 srvsvc client,
   or keep typing the share name?
3. Sorter: should rules run on arrival (needs a background service; the core
   has `watch_rule` and R19-5 is fixed), and should Delete rules be offered?
4. Immich (the last step-4 item) is not started.

## Documents-provider track (phases 1-3c) — read the ledger first

The provider work is tracked task by task in
`.superpowers/sdd/documents-provider/progress.md` (briefs, reports, review files,
snapshots for diffs). Phases 1, 2a, 2b, 3a, 3b and 3c are all **accepted**
(3c accepted 2026-11-30 05:37), so the provider phase is done — see the summary
below. That build was `351af248…`; the phone now runs the pane-clipboard build
described at the top.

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
  build: **2026-11-30 21:43:47**, md5 `213b0554…`, 15,048,573 B (pane clipboard +
  the rename label fix).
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
  review triage. Merged to `main` at `8e46132` (fast-forward); a final one-liner
  gave the rename confirmation its own label instead of the red "Delete".

**Network places — branch `network-places`, tasks 1-6 done (task 6 = writes).**
Plan `docs/superpowers/plans/2026-11-30-network-places.md`, ledger
`.superpowers/sdd/2026-11-30-network-places/progress.md`. The branch is NOT merged;
the controller merges after the whole-branch verification.

- Places (SFTP + SMB) with stable ids and a per-place secret, a transport layer
  (SFTP `none` auth, SMB domain, app-owned `known_hosts` under the app files
  dir), one provider root per place (`net<id>`, docIds relative to the place's
  provider root), picker picks/trees, and the add/edit dialog + pane B at
  `comrade:/home/comrade`.
- **Two gates per transport, both live-proven** (`logic/NetworkGate.kt`): a
  place is **published** only after a provider **read** round-trip, and
  **writable** only after the provider **write** round-trip. The read gate is the
  single source for "this place has a `net<id>` root at all" (the provider's
  `queryRoots`, our picker's row list and any other app's picker); the write gate
  is the single source for the provider's root create flag, its document flags,
  the picker's create guard, the picker's WRITE grants and the provider's own
  refusal, so an unverified place is read-only even through an old grant.
  **Unverified transports are not published.** The gate covers the
  **provider/picker** surface; the pane's own job engine talks to `fs-net`
  directly and is the owner's action, not gated.
- **SFTP is verified both ways** (2026-12-01 01:55-02:02 and again 02:22 after
  the flag fix, comrade): a third-party caller with
  a tree grant created a file, wrote 17 B, read them back byte-exact, renamed,
  created a folder, moved the file into it, read it again and deleted both — plus
  the picker's own Save flow created a file on comrade. Server-side listing on
  comrade matched every step. A created file's row now reads
  `flags=70` = write|delete|rename. **SMB is read- and write-verified
  (2026-12-01, DDRXT4 `/mnt/DDRXT4/netprobe-scratch`)** through the same
  third-party tree grant: create → 17 B write → exact read-back → rename →
  append refused (file intact) → move → delete, tree empty; the share also lists
  in the pane (`DDRXT4: connected`). Both gates now include `Proto.SMB`, so an
  SMB place is published and writable.
- Found and fixed on the way: `DocumentsContract.Root` numbers its flags from
  1<<0, so the old `ROOT_FLAG_LOCAL_ONLY = 4` / `ROOT_FLAG_SUPPORTS_CREATE = 8`
  were *SupportsRecents* / *SupportsSearch* — every root advertised two
  unimplemented operations and no create. Now 2 / 1. **Fix round 1 also corrected
  the `Document` bits**, which were shifted the same way: write was 0x200
  (`FLAG_VIRTUAL_DOCUMENT`), rename was 0x2 (`FLAG_SUPPORTS_WRITE`) and
  "move-not-advertised" was 0x40 (`FLAG_SUPPORTS_RENAME`), so rows claimed to be
  virtual documents and never offered rename. Now write 2, delete 4, rename 64,
  create 8, move 256, virtual 512 — and both flag tests are anchored on
  `DocumentsContract.Document.FLAG_*` instead of restating numbers.
- **A place refuses append (`wa`)**: `fs-net` has no append (its `open_write`
  ignores `WriteOpts::append` and starts at offset 0, so `wa` would write over the
  start of the file). Typed `NotSupported`, refused by the provider before the fd
  and by `rust-jni`'s `DocHandle::open` before it resolves the place; local
  storage and the root daemon keep append. Implementing append in `fs-net` is the
  follow-up that lets the rule go.
- A place's first
  change after an idle period failed once with "session closed" (fs-net does not
  retry non-idempotent calls); the provider revives the session with one stat
  before a change (`ProviderIo.warm`).
- **INTERNET permission fact:** `android.permission.INTERNET` is declared in the
  manifest (added by the provider-roots task `e5d8eda`), and it is *required*:
  without it netd refuses the DNS lookup of a place host, so a network place
  cannot even be listed. The provider serves the place in its own process, so the
  permission must stay in both flavours.
- **The provider re-reads the place store on every place document call**
  (`ensurePlaces`), so a place edited in the pane serves the new authority from
  the next `content://` call, with no process restart; a removed place stops
  decoding at once. Final fix wave, device-checked: a place edited from
  `comrade@…` to `testuser@192.0.2.10` failed with `SSH connect timed out` on the
  **same pid** (32088), and edited back to comrade served a document again, still
  the same pid. SMB place added with the real share and password: `queryRoots`
  lists `net100` once `Proto.SMB` is in the read gate, and after the write
  round-trip the place is fully writable.
- Installed after the SMB verification: `0.2-system`, versionCode 3600,
  lastUpdateTime **2026-12-01 11:09:35**, md5
  `a80fb48248f1a8938ec6bc0b7a55e973`, 19,264,285 B. Suites on that tree: rust
  workspace 367/42 bins (`--no-fail-fast`; the default-parallel run flaked once
  in `fs-root`'s `a_daemon_whose_output_closed_is_restarted` at load 24, and the
  full re-run was green), rust-jni 58, gradle 275/flavour (1 skipped each).

## Next steps

0. Provider phase and the pane clipboard are **done** (summaries above). Work
   continues on `main` (`8e46132`); the `pane-clipboard` branch was deleted.
1. Candidates, in the order I would take them:
   a. ~~Pane New / Paste~~ **shipped 2026-11-30 20:06** (summary above).
   b. **Network roots** — **done 2026-12-01**: SFTP (comrade) and SMB (DDRXT4)
      are both read- and write-verified through the provider; the branch
      `network-places` is being merged into `main`. Deferred minors are listed in
      `.superpowers/sdd/2026-11-30-network-places/progress.md`.
   c. **Restyle verification** — nobody has recorded how the installed build
      looks or behaves (wallpaper show-through, blur, holo overlay, icons).
2. Everyday use: the operator uses the pane daily. Record any restyle or
   behaviour complaint here; the clipboard flows passed their device pass. The
   restyle itself still has no recorded look review.
3. Step 4: archives UI, sorter UI built on `step4-ui` (2026-12-03, see
   "Step 4" at the top); SMB place creation already existed; third core review
   done (study 19). Left: Immich, the owner's look + merge, the open questions.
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

- A cut can survive a paste that completed while the pane was stopped (the job
  is evicted before the pane sees it); the next paste then fails visibly.
- Same-folder and self-nesting refusals compare path bytes, so an alias spelling
  (`/sdcard/...` vs `/storage/emulated/0/...`) is caught by the core's inode
  check instead of pre-submit.
- fsync per extracted file (slow), no size cap on decompression, a possible
  `.blazer-bak-*` leftover after a dropped SFTP fallback rename.
- `android/README.md` still says the dev flavor is debug-signed; it is
  platform-signed.
- Known limits of the picker: see the docs section named above.

## Testing on the phone (2026-12-03, owner)
UI checks run on a HIDDEN display: `~/bin/pixel-vscreen start com.android.documentsui`, then tap/swipe/text/shot/stop. Never tap or screenshot the owner's main screen. Purpose = functional checks; no screenshot galleries for the owner ("if it's functional it's good").
