# Blazer Files — STATE

The one handover file for this project. Claude Code and DeepSeek (opencode) both
read it first and both update it when something changes. Newest state on top;
keep it short, move detail into `study/` or the docs.

Last updated: 2026-12-25 22:13 by Claude Code (fast transfer to comrade + SFTP past 1 GiB). Before: 2026-12-24 21:05 (fonts from Lawnchair + second layer-colour ramp). Before: 2026-12-24 20:36 (tree layer colours). Before: 2026-12-24 20:15 (built-in viewers: pictures with swipe, text, Markdown; paste crash guard). Before: 2026-12-24 19:40 (provider honours the caller's projection: Acode fix). Before: 2026-12-17 02:50 (hardening pass before the owner's test days: sorter question, grid Up/Back fix, data checks). Before: 2026-12-17 01:45 (round 5 complete).
token, archive; branch `step6-immich`). Before: 2026-12-04 12:30 (step 6: Immich). Before: 2026-12-04 11:30 by Claude Code (step 5b: volume trash). Before:
2026-12-04 by Claude Code (step 5 on branch `step5`: SMB share
discovery, sorter Delete/arrival, thumbnails — see "Step 5" below). Before
that: 2026-12-03 23:59 by Claude Code (fix round + partial phone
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

## Fast transfer to comrade + SFTP past 1 GiB (2026-12-25 22:13) — INSTALLED, pushed

Owner's design + measurements: `MISSING.md` entries 2026-12-25 20:45 / 21:10 / 21:40 (21:40's terminal face, Dolphin
plugin, sorter on comrade = LATER, not built).
- **What:** crate `rust/crates/fs-fast` (`edd6bc6`), the same code on the phone (inside the core) and on comrade
  (`blazer-fastd`). Phone knocks on the place's host, port **1765**, over Tailscale (JSON line in KDE's packet shape:
  send / fetch, absolute path, size, offset, one-time secret, SHA-256 of a certificate made for this one file, door
  port + home addresses). The SENDING side opens a door (free port, 10 s, first peer that passes TLS + secret; wrong
  ones refused + logged); the receiver connects to the home addresses (all at once, 1.5 s), else to the Tailscale
  address. TLS 1.3 (rustls + ring), both certificates pinned from the knock, then the secret; 1 MiB writes straight
  through; length + BLAKE3 checked; comrade writes `.blazer-tmp-fast-*` and renames (no replace) onto the engine's own
  `.blazer-tmp-*` name, which the engine then renames as before. KDE notices: `fs-fast/src/lib.rs`, `android/NOTICE` §7.
- **In the copy engine:** `fs_backend::copy_node` -> `fast_copy` asks `dst.fast_store` / `src.fast_fetch` first;
  `SftpBackend` answers when its host's listener answers the knock and runs as the place's user; otherwise `None` =
  today's SFTP stream, unchanged. No listener -> SFTP only for 60 s; a per-file refusal (exists, not found) -> SFTP for
  that file. Cancel + deadline checked per 1 MiB and in every wait (250 ms); no byte for 30 s = Timeout; errors go to
  the usual retry / skip / cancel question. Pause = between files, as before (the engine never paused inside a file).
  Listing, rename, delete, mkdir, metadata: SFTP. SMB / Immich untouched.
- **Log:** logcat tag `blazer-fast`, one line per file >= 1 MiB (`fast` route direct / tailscale, or `copy route=stream`),
  bytes, secs, MB/s, result; one line when the fast path is skipped and why. Comrade: `journalctl --user -u 'blazer-fastd@*'`.
- **Comrade:** `~/.config/systemd/user/blazer-fastd.socket` (`ListenStream=1765`, `BindToDevice=tailscale0`,
  `Accept=yes`, bound to the tailscale0 device unit) + `blazer-fastd@.service` (`~/.local/bin/blazer-fastd`, Nice 10,
  MemoryMax 2G); sources in `fs-fast/systemd/`. One process per knock, nothing between transfers. The listener also
  refuses a knock whose local or peer address is not Tailscale. Checked: the LAN address on 1765 = connection refused.
  firewalld unchanged (comrade's door on a high port is reachable: 192.168.0.0/24 is in the trusted zone).
  Off: `systemctl --user disable --now blazer-fastd.socket` (the app then uses SFTP by itself). Row in
  `docs-consolidated/40-services.md`.
- **Measured on the phone WITHOUT the app** (`blazer-fast` test binary from `adb shell`, 3 GiB random file, sha256 equal
  on both ends for all four): phone -> comrade **63.1 MB/s direct**, **12.1 MB/s Tailscale**; comrade -> phone
  **59.6 MB/s direct**, **20.1 MB/s Tailscale**. (Plain `nc` ceiling measured 20:50: 64 / 12.) Test files removed.
- **SFTP stall (MISSING 20:45):** reproduced with the old code on both paths (throwaway OpenSSH: 1023 MiB "channel
  closed"; phone -> Tailscale SSH: 1025 MiB "SFTP operation timed out", 1,073,479,614 B left). Cause: russh 0.52 dies on
  a key renewal in a running channel; with ChaCha20 (russh's first pick) OpenSSH and Tailscale's Go server renew after
  1 GiB. Sidestep in `fs-net/src/sftp.rs`: AES-256-GCM first (servers renew after 64 GiB), own limits 48 GiB / 7 days,
  a session that carried 16 GiB is closed between files. Proven: 1,200 MiB OK on both paths with the new code (phone ->
  Tailscale SSH 13.2 MB/s). Tools: `fs-net/tests/sftp_local_sshd.rs` `an_upload_past_one_gib_survives_the_key_renewal`
  (`BLAZER_LOCAL_SSHD=1`, ~3.5 min: local SFTP runs at only ~6 MiB/s), `fs-net/examples/sftp_big.rs` (phone, real path).
- **Tests:** rust workspace 623 pass 0 fail (+10 `fs-fast/tests/fast_local.rs`, +7 unit); `BLAZER_LOCAL_SSHD=1` harness
  18/18 incl. the engine copying both ways over the fast path, a cancel half way (no temp on either side), no listener
  -> SFTP; rust-jni 102 pass. Gradle `assembleSystemRelease` OK; Kotlin unchanged, gradle unit tests + lint NOT re-run.
- **Installed build:** `edd6bc6`, vc 3700, md5 `9290609dc5f20d1a3d247022e98c39c4`, 25,155,833 B, `/data` update
  **2026-12-25 22:12:52** (no TransferService was running). Copy: `~/tmp_flash/blazer-files/blazer-0.2-system-edd6bc6-9290609d.apk`.
  Way back: `…-7721ea3-bc4d4bb3.apk`. After install the app process loaded the new core (`core ABI 1`), no crash.
- **NOT proven inside the app:** no copy was started from Blazer's UI (owner on the phone). The owner's next big copy
  to / from comrade is the test: `adb logcat -s blazer-fast` shows route + MB/s. Not done: Dolphin add-on, terminal face,
  a retry line in the log, the russh bug itself (a single file > ~32 GiB on one session would still meet a renewal).

## Fonts from Lawnchair + layer colours, second ramp (2026-12-24 21:05) — INSTALLED, pushed

**Fonts (`7721ea3`).** Owner 12-24: no font picker in Blazer; Lawnchair stays THE place where fonts are chosen
and Blazer follows it. (A first design with an own font library / picker was dropped before any code.)
- **Role table** (`logic/TextRoles.kt`, one place to change): places / root rows (tree layer 0) = Lawnchair's
  `pref_fontHeadingMedium`; EVERYTHING else (deeper layers, grid tile names, second lines, path line, strip
  labels, toolbar title, dialogs, settings, viewer chrome) = `pref_fontBody`. Heading, body medium and
  `pref_workspaceFont` are declared, not used. Unset / unreadable / failing role = the system font (Lawnchair
  itself would draw Google Sans Flex there; owner chose system as the fallback). Text sizes stay Blazer's.
- **Reading** (`logic/LawnchairFonts.kt` pure, `ui/LawnchairTypefaces.kt`): Lawnchair = `app.lawnchair.nightly`
  on the phone (`16.Dev.(6bf7100)`, vc 1600020100; the HOME app if it is a Lawnchair, else the first of
  `app.lawnchair[.nightly|.debug|.play]`). `<dataDir>/shared_prefs/com.android.launcher3.prefs.xml` and
  `<dataDir>/files/customFonts/<Uri.encode(name)>` are read through Blazer's own root daemon (`blazer-rootd`,
  same as the Root rows); bundled-asset / resource fonts through `createPackageContext` (no root); system
  families by name; Google Fonts NOT fetched (system font + log line). No Lawnchair change, no launcher restart.
- **Cost:** one copy per font in `files/lawnchair_fonts/f_<sha>.font` (+ `roles.txt` manifest for the next cold
  start, read in `BlazerActivity.onCreate` before any inflation); one Typeface per role, never per row; a
  custom font is copied only when its name or size changes. Re-read on every Blazer screen's `onResume`
  (background, root thread); a change redraws views on screen (`TextFonts.refreshTree`), toolbars, rows
  (`PaneFragment.fontsChanged`) and the Settings page — no restart.
- **Applying:** XML text views via `ui/FontViewInflater.kt` (theme `viewInflaterClass`: dialog titles /
  messages / buttons / list items, menus, strip, layouts); code-made ones via `TextFonts.body(...)`;
  toolbar titles by a walk. The view's own typeface is kept in a tag: with no Lawnchair font the view gets
  exactly it back (no visual change without Lawnchair). Bold/italic views keep their style on the new face.
  NOT covered: PhotoPickActivity's code-made labels (they toggle bold themselves), the text viewer's file
  content (stays monospace on purpose), toasts. Debug info (Settings → Copy debug info) has a "fonts" line.
- **Phone's Lawnchair right now (read 20:50):** heading `HOMOARAK.TTF`, heading medium `SovietProgram.ttf`,
  body `SpaceMono-Regular.ttf`, body medium `AtomicAge-Regular.ttf`, workspace `SpaceMono-Regular.ttf` (all
  custom TTFs). So Blazer: places in Soviet Program, the rest in Space Mono. Nothing falls back today.
- **Preview:** `~/drop/blazer_fonts_preview.png` (`android/tools/fonts_preview.py <heading-medium.ttf>
  <body.ttf>`, same files as on the phone by md5). First read on the phone happens when the owner next opens
  Blazer (it had not run since the install; `files/lawnchair_fonts/` did not exist yet at 21:02).

**Layer colours, second ramp (`7a7a061`).** Owner on `0309f9d`: "too flat and too wide into blue purple".
Now in his two colours (sampled from his Lawnchair screenshot: keyboard #10F0A0, icons #00B080, red #F00040):
- Base: 0 `#FF2D55` hot pink-red, 1 `#66FFE8` teal, 2 `#18F2A6` mint, 3 `#0AC77F` emerald, 4 `#00A35E` deep
  sea-green, held from layer 4 (`LAYER_LAST_DEPTH` 6 -> 4). Hue 171 -> 155, never past cyan; deeper = darker.
- **Glass values:** `FF466A` (red lifted a little for the white-wallpaper floor), `66FFE8`, `18F2A6`, `0AC77F`,
  `00A35E`. Dark / OLED: `FF2D55` + the base greens. Light: `E5002C 00806C 066D49 055738 003F24` (extra
  lightness step per layer so the greens stay apart).
- Contrast: Glass 4.5:1 over the dark-wallpaper case, 3:1 floor over a white wallpaper (`rowFloors`); other
  styles 4.5. Unreachable / host-key place: danger icon AND name dimmed to alpha 0x99 (the red is close to DANGER).
- Preview `~/drop/blazer_layer_colours.png` (regenerated).

- **Installed build:** `7721ea3` (contains both), vc 3700, md5 `bc4d4bb389906265771d718459681147`,
  23,744,825 B, `/data` update **2026-12-24 21:01:34**. Copy: `~/tmp_flash/blazer-files/blazer-0.2-system-7721ea3-bc4d4bb3.apk`.
  Way back: `…-0309f9d-675cbaba.apk`.
- **Tests:** gradle dev + system debug **595** each, 0 fail, 1 skipped (+9 `LawnchairFontsTest`, `LayerColourTest`
  rewritten for the new ramp); `assembleSystemRelease` + `lintSystemRelease` OK (0 errors). No phone UI used
  (owner on the phone): the look is his to judge, list in `MISSING.md` §5.

## Tree layer colours (2026-12-24 20:36) — INSTALLED, pushed; ramp REPLACED 21:01 (see above)

Owner 12-24: "a separate colour for each of the layers … red for the root folders, then bright teal … getting darker or
more blue". Depth = what the tree indents (places / Favourites header / Search header = 0, their children 1, …).
- **Rule:** `GlassPalette.layerColor(style, depth)` (one-place edit): `layerBase` = depth 0 `LAYER_RED` #FF4B3A (warm
  tomato, hue ~6 deg; not DANGER #FF0062), depth 1 TEAL #66FFE8, depths 2..6 walk in HSV to hue 240 / sat 0.85 / value −0.25,
  eased t^0.6; depth ≥ 6 = depth 6. Then `readable()` steps HSL lightness (up; LIGHT: down) until MIN_TEXT_CONTRAST over
  `rowBackgrounds(style)` (Glass: row over white AND black wallpaper). SYSTEM resolves to LIGHT / DARK by night mode.
- **Glass values (0..6):** FF8C81 (the red lifted to salmon by the white-wallpaper worst case), 66FFE8, 46B9E7, 81B3E8,
  95AEE8, A0ACEE, A7A7F2. Dark: FF4B3A 66FFE8 46B9E7 3887DA 567EDA 6477E3 7272EA. Light: E21400 00806C 157AA3 2575C9
  2D5ED0 243CC7 1D1DBF. Glass layers 4-6 are close to each other (pale periwinkle) — the price of the white-wallpaper rule.
- **What is coloured:** tree row type icon (tint; thumbnails unchanged) + name. Link / size / date / status lines keep
  the secondary colour. Unreachable / host-key place: icon keeps the danger colour (`tokens.danger`), name layer colour;
  connecting: layer colour at alpha 0x99. Selection background, ticks, current-folder highlight unchanged. Choice in
  `logic/TreeRowTint.kt`, used by `ui/TreeAdapter.tintOf`. The picker uses the same tree (PaneFragment) → same colours.
  Grid (`GridAdapter`, still `TreeAdapter.rootTint`), viewers, dialogs, strip unchanged. No new setting.
- **Preview:** `~/drop/blazer_layer_colours.png` from `android/tools/layer_colours_preview.py`, which reads
  `app/build/layer-colours.txt` written by `LayerColourTest` (exact Kotlin ints). Phone screen NOT looked at (owner
  was using the phone; no UI test by rule) — he judges the look.
- **Installed build:** `0309f9d`, vc 3700, md5 `675cbaba95071db2b5e6c07f80a48800`, 23,711,865 B, `/data` update
  2026-12-24 **20:36:04**. Copy: `~/tmp_flash/blazer-files/blazer-0.2-system-0309f9d-675cbaba.apk`. Way back:
  `…-d556c68-a82f5d3b.apk`.
- **Tests:** gradle dev + system debug **586** each, 0 fail, 1 skipped (+7 `LayerColourTest`); `assembleSystemRelease`
  + `lintSystemRelease` OK.

## Built-in viewers (2026-12-24 20:15) — INSTALLED, pushed

Owner decision 12-24: swipe through a folder's pictures inside Blazer; text + Markdown "open and copy" (read-only);
PDF stays out. Donor = twig (same code base), MaterialFiles only read. No new dependency. Attribution: `android/NOTICE` §6.
- **Tap now:** picture (jpg jpeg jpe jfif png webp gif bmp heic heif avif, or an `image/` type of those) → own
  picture viewer; `.md`/`.markdown`… → Markdown viewer (rendered, "Source" toggle); text / code / config (`txt log glsl
  frag vert comp sh json py rs kt toml yml yaml xml ini conf csv js ts c h cpp java gradle properties` and more, or any
  `text/*`) → text viewer. Everything else (video, audio, PDF, APK, SVG …) opens in another app as before. Row menu
  "Open" = the viewer too; **"Open with…" always the app chooser**; tap = ticks mode, picker, archives unchanged.
  Rule: `logic/ViewerRules.kt` (`kindOf`, `imageGroup`, `loadOrder`, `keep`, `decode`, `blocks`, `copyText`); wiring
  `PaneFragment.viewerLaunchFor` / `viewerItemOf`, `PaneActivity.onOpenRequested`.
- **Picture viewer** (`ui/viewer/ImageViewerActivity.kt`, `ZoomableImageView.kt`, `ImageDecode.kt` from twig): the
  pictures of the tapped one's folder in the pane's own row order (sort / filter / hidden as shown); title = name,
  "3 / 41"; sideways swipe pages (stops at the ends, toast); pinch, double-tap FIT → CROP → 1:1, pan; decoded to screen
  size, a BitmapRegionDecoder piece when zoomed past it; bitmap cache = ¼ heap. Animated GIF / WebP ANIMATE (ImageDecoder).
  Reading (`ui/viewer/ViewerSource.kt`): phone files directly; Termux / root, SFTP / SMB / Immich through the core
  (`nativeDocOpen/Read`, on `Core.at(kind)` pools) copied into `cacheDir/viewer/` one at a time — current, next,
  previous only; copies and bitmaps further than 2 away are dropped, all copies deleted when the viewer closes.
  Limit: a picture over 256 MiB is not copied ("too large"). ⋮ → Open with… / Share. No EXIF info, no delete, no slideshow.
- **Text viewer** (`ui/viewer/TextViewerActivity.kt`): first **4 MiB** read (note "Showing the first 4.0 MB of
  11.3 MB" above it), laid out in ~4 K-char blocks in a RecyclerView (opens at once), monospace at the browser's text
  size, selectable per block; **Copy all** = the whole text read, cut at **200,000 characters** (clipboard binder limit;
  toast says so). Encoding: BOM → UTF-8 → windows-1252 → ISO-8859-1 (note shows a non-UTF-8 choice).
  **Markdown**: twig's `MarkdownHtml` (now `logic/MarkdownHtml.kt`, dark switch) in a WebView, JS off, network
  blocked, no images loaded, links → browser; above 1 M chars shown as text. Copy all copies the Markdown SOURCE.
- **Paste crash (MISSING §4, 12-23 06:14):** guard, not a root-cause fix: a network folder whose place the pane cannot
  name (`PaneLocation.netSpec == null`) now refuses paste / copy-move / New with a toast ("This network folder has lost
  its place …") and logs `blazer-pane: network location without a place: <path>`. Why the place was missing was NOT
  found (not reproduced); the log line will name the folder next time.
- **Installed build:** `d556c68`, vc 3700, md5 `a82f5d3ba6fe034ba9763c911f436d1f`, 23,695,481 B, `/data` update
  2026-12-24 **20:00:13**. Copy: `~/tmp_flash/blazer-files/blazer-0.2-system-d556c68-a82f5d3b.apk`. Way back:
  `…-5c75ad7-d44f920b.apk`.
- **Tests:** gradle dev + system debug **579** run each, 0 fail, 1 skipped (+20 `ViewerRulesTest`); `assembleSystemRelease`
  + `lintSystemRelease` OK. No Rust change.
- **Phone PASS (hidden display, 20:00–20:12; screenshots `~/drop/blazer_viewers/`):** `/sdcard/blazer-test/viewer`
  (7 pictures, pane sorted by date): pic4 = "4 / 7", swipe next → pic3 5/7, back ×3 → pic6_big 2/7 (8000×6000 decoded),
  double-tap ×2 → 1:1 with sharp detail (hi-res region), GIF animates; README.md rendered + Source + Copy all (clipboard
  = the source, read back through Termux); test.glsl; big.log 11.3 MB opens at once with the 4 MB note, scrolls, Copy all
  = 200,000 chars; row menu Open with… → app chooser (Snapseed, Aves, MiXplorer …); Termux `shaders/backdrops` (root
  daemon) bo_sky 5/24, next / back, 15 MB atlas; SFTP comrade `~/tmp/blazer-viewer-test` pic3 3/5, next, back to
  pic6_big 1/5, cache held only the 3 near copies; picker GET_CONTENT text/*: tap returned the file (no viewer); 0 crashes.
- **Not run on the phone:** pinch (adb has one pointer; double-tap zoom ran), SMB and Immich pictures (same core
  read path as SFTP), a search-hit picture, grid-mode tap, a HEIC, a SAF host-tree picture, rotation, the paste guard.
- **Test data left:** `/sdcard/blazer-test/viewer/` (with `.nomedia`), comrade `~/tmp/blazer-viewer-test/`. The phone
  clipboard holds the last test copy (200,000 chars of big.log).

## Provider projection fix (2026-12-24 19:40) — INSTALLED, pushed

- **Bug (owner, Acode 1.13.10):** "No write permission" on a folder picked through Blazer although the
  tree grant was read+write. AndroidX `DocumentFile.canWrite()` queries `{mime_type}` / `{flags}` alone and
  reads column 0; our provider ignored the projection and always put `document_id` first.
- **Fix (`5c75ad7`):** `projectedColumns` + `projectRow` (bottom of `provider/BlazerDocumentsProvider.kt`);
  queryRoots, queryDocument, local / apps / core (root, tmp, network, Immich) listings and Immich search
  answer with exactly the requested columns (unfilled = null, none asked = the old defaults). The provider
  sets no cursor extras or notification URI, so there was nothing else to carry. Test: `ProjectionTest`.
- **Installed build:** `5c75ad7`, vc 3700, md5 `d44f920b…` (`/data` update, 19:36:32).
  Copy: `~/tmp_flash/blazer-files/blazer-0.2-system-5c75ad7-d44f920b.apk`. Way back: `…-4ebd5dd-0228090c.apk`.
- **Phone PASS:** `content query --projection flags` → `flags=76` only (before: all six columns);
  `mime_type` → one column; no projection → six columns; children of termux / root / tmp / apps / net1 /
  net101 with a projection → those columns; roots with `title:flags` → two columns. Browser + folder
  picker (OPEN_DOCUMENT_TREE) list on the hidden display; no new crash.
- **Not proven:** Immich search through `content query` returns "No result found" with AND without a
  projection (no error in logcat), so search is covered by code + the shared listing only. Acode = owner.
- **Tests:** gradle dev + system debug 559 run each, 0 fail, 1 skipped.
- **Found in the crash log, not fixed:** paste crash 2026-12-23 06:14 (`MISSING.md` §4 top line).

## Hardening pass before the owner's test days (2026-12-17 02:50) — INSTALLED, pushed

Owner (02:10): do the data-touching checks, fix the sorter surprise, clean my test traces, then he tests for a
few days. NEXT = his own use; whatever he notices goes into `MISSING.md`, one line each, next round from that list.

- **Installed build:** `4ebd5dd`, vc 3700, md5 `0228090c…` (`/data` update, 05:22).
  Copy: `~/tmp_flash/blazer-files/blazer-0.2-system-4ebd5dd-0228090c.apk`. Way back: `…-751068e-d533c0e6.apk`
  (hardening pass without the alarm fix), `…-ee002f8-c5c2934c.apk` (round 4).
- **New: sorter asks before sorting what is already there** (`ui/SorterUi.kt` `confirmExisting`): saving or
  turning on an on-arrival rule runs a dry run; if files already match: "N files that are already there match:
  move them now?" → Sort now / Save turned off / Cancel. BY DESIGN an on-arrival rule keeps its folder sorted
  (catch-up at every watch start + every 6 h), so "only new files" does not exist as a mode. A file whose sort
  was undone is not taken again (that is why midnight.jpg stayed on 12-16).
- **Fixed, found on the phone:** grid mode at the top folder of a network place: Up did nothing and Back left
  the app → both go to the root tiles now (`PaneFragment.gridToTop`).
- **Phone PASS (hidden display, 02:15–02:45):** the sorter question (new rule, "Save turned off" moved
  nothing); schedule "every 1 h": inexact alarm for `SorterAlarmReceiver` registered and RE-ARMED after an
  app reinstall; root tiles refuse New ("Open a folder first"); grid on SFTP lists; Up/Back fix; cross-volume
  MOVE phone → SFTP of 2 files (content + mtime intact, source gone, tiles refreshed); remove a favourite from
  its tile menu; 0 crashes.
- **Checked directly on /sdcard (Termux):** `renameat2(RENAME_NOREPLACE)` works there (EEXIST onto an existing
  name, ok onto a free one) → the atomic no-replace publish is what the phone's storage uses.
- **Scheduled run PASS (checked 05:17):** rule `t5` "every 1 h" fired by itself at 03:29 (History: "t5 ·
  17/12/2026 03:29 · 1 move", `june.jpg` in `sorted/`), fired again 04:29 with nothing to do (no History
  line, correct), alarm re-armed each time; the undone `midnight.jpg` stayed, as designed; 0 crashes.
- **Fixed 05:20, found there:** deleting the LAST scheduled rule left its alarm armed until the next firing
  (one useless wake-up). `SorterService.sync` now cancels it at once. Seen on the phone: alarm cancelled
  right after the update (`alarm_cancelled` 05:22:04, no rule left).
- **Not run:** reboot (I did not reboot his phone at
  night), move retry after skipped items (unit-tested + reviewed only), Overwrite keep-aside through the UI.
- **Seen, not changed:** a move by Cut + Paste asks twice (summary, then the item list with a red MOVE).
- **Test traces:** the "blazer-test" favourite is removed; `/sdcard/blazer-test` stays (test folder, used by
  the phone checks); Recent still holds my test locations (Settings → Behaviour → Recent → Clear); sorter rule
  `t5` DELETED 05:19, `june.jpg` moved back to `sortsrc`; no sorter rules on the phone now.

## Round 5 (2026-12-17 01:30) — grid view + settings page INSTALLED, on `main`, pushed

- **Installed build:** `d1ade44`, vc 3700, md5 `6f3beee1…`, 23,605,237 B (`/data` update, 01:30).
  Copy: `~/tmp_flash/blazer-files/blazer-0.2-system-d1ade44-6f3beee1.apk`. Way back: `…-ee002f8-c5c2934c.apk` (round 4).
- **Grid view** (`ui/GridAdapter.kt`, `logic/GridRules.kt`, switch in `ui/PaneFragment.kt` `setGridMode`, layout
  `res/layout/item_tile.xml`): Grid/List button in the strip after Sort (label = the mode it switches TO); mode is
  per pane, global, persisted, NEVER per folder (owner decision); one folder as tiles incl. folders; thumbnails for
  local photos/videos + Immich via the existing `Thumbnails` loader (video = play badge, no duration); three tile
  sizes (⋮ → Display or Settings); in grid only the shown folder + ancestors stay open/watched; the ROOT TILES have
  no current folder (path bar "Places", Paste/New/selection actions refused: `currentDirOrNull()`); every navigation
  ends in one `folderChanged()` (also tells the picker); List→Grid drops ticks of other folders and says how many.
- **Settings page** (`ui/SettingsActivity.kt`, `SettingsOptions.kt`, `RootRowSettings.kt`, `StripItems.kt`,
  `logic/RowOrder.kt`, `logic/StripPlan.kt`, `logic/SettingsRules.kt`; ⋮ → Settings, browser only, not exported):
  View (row height, text size, tile size, theme, holo, folder counts, date format incl. relative, size units,
  hidden now / at start), Panes (layout, path bar top/bottom), Root rows (show/hide + order, browser only),
  Action strip (show/hide + order, read from the strip at runtime), Behaviour (tap opens/ticks, default sort,
  forget per-folder sorts, Recent on/off + clear, clear favourites), Sorter, Network, About (+ Copy debug info).
  LEFT OUT on purpose: strip on the left (needs a layout rework), delete-confirm switch (every browser delete is
  permanent), "folders first" (Rust core decides), build commit (not in BuildConfig).
- **Also changed:** network place ids are never reused (stored counter); removing a place drops its root-row
  line, folder sorts and Recent entries; `Format.dateExact` in Properties / conflict question / Sorter History
  (relative dates only in rows and tiles); delete question uses the shared size formatter.
- **Reviews:** one read-only Opus review per branch, no MUST in either; all SHOULD + nits fixed.
- **Found on the phone by me, fixed (`d1ade44`):** a tick did not redraw until the next full bind (adapters
  compared the one shared `Selection` object with itself) — now a payload redraw of bound rows, list and grid.
- **Tests:** gradle 551 run, 0 fail, 1 skipped; lint + release OK. No Rust changes in round 5.
- **Phone PASS (hidden display, 01:25–01:40):** Grid button, folder tiles with counts, photo thumbnails, video
  tile with play badge, long name keeps `.jpg`, tick + range tick (7) with instant redraw, Grid→List reveals the
  folder with ticks kept, mode kept over an app restart, small tiles (4 columns); Settings opens, hide a root row
  (Apps) applies on return and un-hide too, relative dates in rows, tile size from the page, Grid listed under
  Action strip; picker: no Settings entry, own mode, Grid button there; 0 crashes.
- **Not run on the phone:** grid on SFTP/SMB/Immich/archive/root tiles, picker in grid, dual pane in grid,
  rotation, 5,000-item folder, strip reorder/hide, path bar at the bottom, tap = tick, hidden at start, decimal
  sizes, place-id counter, Copy debug info. The LOOK of the tiles over the wallpaper = owner's eyes.
- `pixel-vscreen` note: after an app reinstall the hidden display's SurfaceFlinger id can change while the
  session lives → `shot` writes a 98-byte error file; `stop`, wait 3 s, `start`, and if it still fails write the
  id from `dumpsys SurfaceFlinger --display-id` into `~/.cache/pixel-vscreen/ids`.

## Round 4 sorter + engine pass (2026-12-16 23:15) — on `main`, pushed

- **Installed build:** `ee002f8`, vc 3700, md5 `c5c2934c…`, 23,441,973 B (`/data` update, 23:15).
  Copy: `~/tmp_flash/blazer-files/blazer-0.2-system-ee002f8-c5c2934c.apk`. Way back: `…-5f5cd92-8facd9ed.apk`
  (round 4 without sorter changes) or `…-0ca0092-fc839a6b.apk` (round 3 + SMB fix).
- **Sorter:** journal records what the run did; replaced files are kept aside in `.blazer-trash/<run>` and put
  back at once when an item fails (`put_back`, `recover_kept`); "left" kept files: History shows them with
  Restore / Restore as / Delete, 90-day expiry; subfolder watching (`fs-sort/src/treewatch.rs`, 4000 watches
  per rule, "partial" + catch-up beyond); one run per burst (3 s quiet / 30 s max, size+mtime stable);
  one active run per rule (core); overlap warning on save (`overlap.rs`); per-run notification (channel
  `sorter_runs`); main button Preview/Run (Delete rules always preview); schedules (every N h / daily /
  weekly): inexact alarm → receiver re-arms first → JobScheduler job (`SorterScheduleJob`) hands to the
  FGS if it runs, else runs the rules itself; store line v4, unknown-version lines kept verbatim, damaged
  lines listed with Delete; export v2.
- **Engine (every job, not only the sorter):** `SortConflict::ReplaceKeptAside` publishes WITHOUT replacing
  (`fs-local/src/local.rs` ~190: renameat2 NOREPLACE → link+unlink → check+rename (not atomic)); cross-volume
  move re-checks the source (size, mtime, key) before publish and before delete, one re-copy, a stat ERROR is
  not "changed"; dropping an engine clone no longer cancels all jobs (`JobEngine::shutdown()` explicit);
  "Remount" only offered for read-only-filesystem errors.
- **Reviews:** two read-only Opus reviews of the sorter (2 MUST: kept-aside file lost when an item fails —
  proven; overwrite window = whole copy time) and one of fixes + engine pass (no MUST, 4 SHOULD), all fixed.
- **Tests:** rust workspace 603 pass; rust-jni 102; gradle 489 run, 0 fail, 1 skipped; lint + release OK.
- **Phone PASS (hidden display, 23:16):** rule `t4` (jpg, sortsrc → sorted, subfolders, on arrival) made in
  the editor; 9 files dropped (3 into a NEW subfolder) → ONE History run "9 move", notification
  "t4: moved 9 files"; Undo "Restored 9", restored files not sorted again; rule deleted, service gone,
  0 crashes. Saving the on-arrival rule moved an already present june.jpg at once (catch-up at start).
- **Not run on the phone:** schedules (alarm, job, reboot), kept-file Restore in History, overlap warning,
  damaged-rule line, Overwrite keep-aside on /sdcard and which no-replace method FUSE uses, cross-volume move.

## Round 4 (2026-12-16 night) — browser + exact retry INSTALLED, sorter part NOT merged yet; `main` not pushed

- **Installed build:** `5f5cd92`, vc 3700, md5 `8facd9ed…`, 23,058,897 B, as `/data` update (~22:16).
  Copy: `~/tmp_flash/blazer-files/blazer-0.2-system-5f5cd92-8facd9ed.apk`. Way back: round-3 + SMB fix
  `blazer-0.2-system-0ca0092-fc839a6b.apk`, or round 2 `…-0238c01-5769e687.apk`.
- **SMB dead-connection fix (`a938bcd`..`0ca0092`, phone-proven 21:53):** found on the phone: after the SMB
  connection was closed from outside, every request waited 30 s ("Operation timed out: ReceiveNextMessage")
  and never reconnected. Cause: smb crate 0.12.1 never marks a peer-closed connection dead + our code filed
  the timeout as "protocol". Fix: patched crate in `rust/vendor/smb` (`PATCH.md`), timeout = connection
  failure, dead session replaced before anything is sent. **`android/rust-jni` is its own Cargo workspace:
  its `Cargo.toml` now has the `[patch]` section too — before, NO vendored patch (incl. TCP_NODELAY) reached
  the APK.** Local test Samba: `BLAZER_LOCAL_SMBD=1 cargo test -p fs-net --test smb_local_smbd`.
- **Browser (round4-browser, merged):** Recent fixes (Device root `/` jump — `PathBytes.startsWith("/","/")`;
  root-row labels; only user navigation in a visible pane records), Duplicate (hidden on network places),
  sort remembered per folder (`logic/FolderSorts.kt`), folder item counts (`rust-jni/src/counts.rs`, cap
  10,000, 4 s limit, never wakes the root daemon), batch rename (`logic/BatchRename.kt`, RegEx in Rust
  `rust-jni/src/batch_rename.rs`).
- **Exact retry (round4-jobs, merged):** per-item outcomes in fs-jobs (`outcome.rs`), `JobEngine::submit_with`,
  retry resends only unfinished items to their recorded destination; a move retry never re-moves a folder
  whole, never touches skipped items, removes emptied source folders only when empty; planned size in the
  copy/move confirm (`prescan.rs`); keep-both for a copy into its own folder also on keyless (SFTP) stats.
- **Reviews:** 3 read-only Opus reviews; MUSTs fixed before merge: RegEx watchdog useless on Android (pinned
  Core.io), move retry overwrote a file the user had skipped (proven by test). Found by ME on the phone:
  batch rename crashed on open (`Regex("\\{[^{}]*}")` — Android ICU needs every brace escaped; JVM tests
  pass it) → `5f5cd92`. LESSON: regex literals with braces must be escaped for Android.
- **Tests:** gradle 473 run, 0 fail, 1 skipped (the 4 archive tests pass again with >40 GB free: they DO fail
  only on a nearly full disk); rust workspace 524 pass on the jobs branch.
- **Phone PASS (hidden display):** SMB relist within 5 s after the server killed the connection; Recent labels
  + jump to Device root; folder counts; batch rename 5 files with RegEx `i.g_` → `pic-`; Duplicate →
  `pic-5 (1).txt`; planned size "3 files in 1 folder, 4 B"; exact retry: copy of `dir` with Keep both, FIFO
  child failed, retry put it into `dir (1)`, user's `dir/own.txt` untouched, no question. 0 crashes after the fix.
- **Sorter (branch `round4-sorter`, worktree `../blazer-wt-r4c`, NOT merged):** journal records what the run
  did, subfolder watching, one run per burst, overlap warning, notification, main button, schedules. Review
  found 2 MUST (kept-aside file not restored when an item fails → expiry deletes the only copy; overwrite
  window = whole copy time) — fix agent running; M2 + S1 need an engine pass in fs-jobs after that.
- **Seen, not fixed:** the per-item error dialog offers REMOUNT for a "special files are not copied" error.

## Owner decisions for round 5 (2026-12-16 21:30) — BUILT 2026-12-17 (see "Round 5" above); the decisions stay binding

- **Grid view: build the proper one or none.** Proper = the pane shows one folder as tiles (folders too; tap a
  folder tile to enter, Back / path bar go up), thumbnails for photos + videos, icons for the rest, same tap /
  long-press / tick / range tick / copy-move-paste / sort as the list, three tile sizes.
- **NOT remembered per folder** (owner: a view that changes while he clicks through the tree fast is annoying).
  One global switch: a **Grid/List toggle button in the right-hand toolbar**; the mode stays until he presses it again.
- Settings page goes into the same round (collects Display / Theme / Sort / Pane + date format, hidden default,
  bar position, root-row visibility and order).
- Work in steps: one round finished (build, review, phone test) before the next starts.

## Round 3 (2026-12-16 late evening, Claude Code + Opus agents) — INSTALLED, on `main`, pushed (f83afcd)

Owner go 2026-12-16 ("go ahead"): phone checks, small defects batch, small browser additions.
- **Installed build:** `6c21ef9`, vc 3700, md5 `3d6dcd3f…`, 22,829,137 B, installed 20:30:26 as `/data` update.
  Copy: `~/tmp_flash/blazer-files/blazer-0.2-system-6c21ef9-3d6dcd3f.apk`. Way back: the round-2 build
  `blazer-0.2-system-0238c01-5769e687.apk` (same folder). Next OTA must stage vc > 3700.
- **Core (fs-net / fs-local / fs-backend):** case-only rename (local: verified, two-step through
  `.blazer-case-<pid>-<seq>-<original>`, restored on the next listing if interrupted; SFTP: only when the
  listing proves old == new file); SMB hidden flag; idle network connections closed after 10 min (never
  blocks the caller: try_lock + drop on a detached thread); `.blazer-bak-*` leftovers settled
  (`fs-net/src/leftovers.rs`; a superseded backup with a missing target is KEPT, never restored);
  share discovery pages, incomplete list = error; SFTP append (`wa`), SMB + Immich append still refused
  (core `rust-jni/src/doc.rs` and provider `DocumentOps.appendProblem(kind, proto)`); Immich folder times.
- **Browser:** Favourites root row (long-press folder -> Add to favourites; Move up/down/Remove; store
  `logic/SavedLocations.kt` = kind:placeId:path, no secrets); Recent (⋮ menu, 15, not in the picker);
  Show in other pane; icon long-press = range tick; tap the count = review list; Retry unfinished
  (`logic/RetryRules.kt`: only items it can redo exactly, rest listed "not retried"); Properties: tap to
  copy, BLAKE3 / SHA-256 (`rust-jni/src/hashing.rs`, regular files only), EXIF with GPS on tap; root rows
  open by their own identity; cut cleared after a finished paste; "Select in <folder>" dialog title.
- **Reviews:** two read-only Opus reviews, 2 MUST (idle SMB close could block any call 30 s+; folder retry
  could merge into the user's own folder) + 5 SHOULD, all fixed before merge.
- **Tests:** rust workspace 496 pass / 0 fail; rust-jni 85 pass; gradle `:app:testDevDebugUnitTest` 442
  run, 0 fail, 1 skipped; `assembleSystemRelease` + `lintSystemRelease` exit 0.
- **Phone (hidden display), PASS:** see MISSING.md §5 (two PASS lines). 0 crash-log entries.
- **Open:** MISSING.md §5 "Round 3 … not run on the phone", §4 (retry of renamed folders needs a per-item
  result from the core; kept backups not shown in the UI).

## Rounds 1 + 2 (2026-12-16 evening, Claude Code + Opus agents) — INSTALLED, on `main`, not pushed

Owner go 2026-12-16: both rounds; twig server index and RAR dropped (do not reopen).
- **Round 1, browser:** tap opens a file (icon tap ticks; while a selection is active a tap ticks), row menu
  Open / Open with… / Share, strip "Share", Back (search -> ticks -> up/collapse -> leave), name dialogs stay
  open with an inline error, draggable scroll thumb (`ui/FastScrollBar.kt`), "Open as archive" for
  apk/apks/xapk/jar, Select by pattern + Invert (overflow, long-press All). `REQUEST_INSTALL_PACKAGES` declared.
- **Round 2, sorter:** Advanced editor (name + exclude patterns one per line with a RegEx switch, folder
  excludes `cache/`, min/max size, max age, hidden, several sources, several types, keep subfolders), Browse…
  folder chooser, Run executes the preview (changed files left out + reported), full preview list, Duplicate,
  Undo delete, Import / Export (JSON, `blazer-sorter-rules` v1), journal prune after 90 days, min-age rules
  fire on arrival when the file comes of age. Rule store line v3 (v1/v2 still read).
- **Reviews (Opus, read-only) and fixes:** round 1: write grant on Open only for primary-storage files and
  write-gated places (was: any root-daemon file); provider refuses the app's own data dirs by text aliases +
  device/inode of every ancestor (`logic/OwnDataGuard.kt`); picker All/pattern/invert respect single-select
  and MIME (the All hole predated today); rename double submit; Back re-opening a collapsed root. Round 2:
  RegEx switch refuses a lossy conversion (a Delete rule's exclude could silently narrow), duplicate/nested
  sources refused, per-source-volume trash, strict import, prune keeps runs on an unmounted volume, chooser
  off the main thread, watcher stop during the seed walk.
- **Phone-tested (hidden display, 18:05-18:42):** tap Open -> chooser (flg=0x3 on phone storage); icon tick;
  Share sheet; New folder on an existing name keeps the dialog with the error; Back collapses + goes up;
  provider as root: `system/build.prop` and a Termux file read, own data refused under `data/data`,
  `data/user/0`, `data/user_de/0`, `data_mirror/data_ce/null/0`, `proc/1/root/...`; sorter: rule with
  `cache/` exclude saved as v3, preview 3 files (cache file left out), one file changed after the preview ->
  Run moved 2 and reported 1 left out, History -> Undo restored 2, Export wrote the JSON, rule deleted.
  Not run: see `MISSING.md` §5 (two new entries).
- **Tests:** rust workspace 437+ (fs-sort 68), rust-jni sorter 8/8, gradle `:app:testDevDebugUnitTest` 378
  (1 skipped, 2 known ArchiveUiTest failures from the full disk), lint 0 errors.
- **Installed 2026-12-16 18:41:51** as a `/data` update over the ROM copy: `0.2-system` vc 3700, md5
  `5769e687e3e1f5323893410a81531e54`, 22,531,493 B, from `0238c01`; copy
  `~/tmp_flash/blazer-files/blazer-0.2-system-0238c01-5769e687.apk`. Way back: `blazer-0.2-system-vc3700-2a5bb5b-1f51c82a.apk`
  there (= the ROM build) with `BLAZER_SYSAPP_INSTALL_OK=1 adb install -r -t -d`; an older build drops v3
  sorter rule lines on its next save. Next OTA: stage this build with versionCode > 3700.
- Build note: gradle needs ~12 GB here (`MemoryMax=13G --max-workers=2`); 7-8 GB kills the daemon. The
  cargo target dirs of the main tree were cleaned 12-16 (disk full) and rebuilt.

## 2026-12-16 — picked up again (Claude Code)

- **Open items now live in `MISSING.md`** (one list: browser gaps, sorter vs FilePipe 3.13/3.14, twig 1.19 news,
  provider gaps, defects, untested, housekeeping, owner questions). Read it before planning work.
- Phone checked 17:30: Blazer runs from `/system/priv-app/BlazerFiles` (vc 3700, OTA installed 12-04);
  PICK_IMAGES -> our `PhotoPickActivity` (110); APatch module `blazer_documentsui` gone; sorter has zero rules.
- Biggest gap found: the browser cannot open a non-Immich file (tap only ticks it) and has no Share.
- `main` fast-forwarded to `step6-immich` (vc 3700 line), local only, not pushed.
- Upstream clones in `~/builds/android/filemanagers/` are fetched, checkouts unchanged (study commits).

## ROM promotion (2026-12-04 evening) — INSTALLED with the 12-04 OTA (checks passed, see above)

- `2a5bb5b` = main `008fb5e` + system versionCode 3600 -> **3700**. ROM-ready `app-system-release.apk` sha `1f51c82a…`
  is the prebuilt `device/google/blazer-secur/prebuilts-apk/com.android.documentsui.apk` (module `BlazerFiles`,
  overrides stock DocumentsUI; blazer-secur `5b7d21a`), verified inside the OTA payload.
  OTA zip + status: `~/homelab/crDroid/HANDOFF_OTA_2026-12-04.md`. APatch module `blazer_documentsui` has `disable`.
- After the owner installs it: PICK_IMAGES should resolve to `.picker.PhotoPickActivity` at 110
  (`cmd package query-activities --brief -a android.provider.action.PICK_IMAGES`); the package runs from
  `/system/priv-app/BlazerFiles/`; remove the module dir once booted. Rebuilds from now on: keep vc >= 3700.

## Step 6b — photo grid, Immich session token, archive (2026-12-04 afternoon, branch `step6-immich`)

Owner decisions (2026-12-04, do not reopen): no delete in Immich at all (not even remove-from-album);
reuse the key of the owner's Immich apps; smart search on (Immich ML started on comrade); every image
pick from other apps goes through Blazer; an `Archive` folder in the Immich place.

- **Auth = the Immich app's session token** (`app.alextran.immich`, `immich.sqlite` table `store_entity`
  id 11). Neither app holds an API key: ImmichCloudMedia (`codes.dreaming.cloudmedia`, prefs
  `immich_cloud_media.xml` `access_token`) holds another session token. Both answer 401 to `x-api-key`
  and 200 to `x-immich-user-token` / Bearer. fs-net now settles the mode itself (`api.rs`): a 401 with
  `x-api-key` is retried once with `x-immich-user-token` and the answer is kept for the client; an
  upload settles first via `/users/me`. Copied once (as root, through adb, value never printed) into
  `blazer_secrets.xml` `place_101`. **A session token dies when that app logs out** — then put a key back
  in the place dialog (label now "API key or session token"). The vault-stream key still works too.
  No "reuse key" button (it would need root inside the app; not worth it).
- **Archive**: `/Archive/<yyyy>/<mm>` (buckets + metadata search with `visibility=archive`, 69,943 assets
  on the server), read only (no uploads). Timeline still hides archived assets. Not offered in the photo
  grid on purpose.
- **Search** = up to 100 file-name matches first, then smart (CLIP) results (200), each asset once; the
  file-name-only fallback stays for a server whose ML is down. Phone: "dog on a beach" → dogs.
- **Immich folders keep the server's order in the provider** (new sort key 4 = `SortKey::Listed`,
  fs-query): newest first in Timeline/albums, relevance in Search (was by name). Pane listings unchanged.
- **Photo grid** `picker/PhotoPickActivity` (system name `com.android.documentsui.picker.PhotoPickActivity`):
  tabs Phone (MediaStore, newest added first, month headers, 5000 max) / Timeline (month by month as you
  scroll) / Albums (filter box, then the album) / Search; 3 columns, MediaStore thumbnails for the phone,
  the server's small WebP for Immich (via our provider's `openDocumentThumbnail`), long-press = large
  preview with Pick/Select; single tap returns, multi select with `EXTRA_ALLOW_MULTIPLE` or
  `PICK_IMAGES_MAX`; "Files…" hands the request to the file picker (`EXTRA_NO_GRID`). Results = our
  provider's document URIs (`sd:`… for phone files, `net101:`… for Immich, streamed), read grant (+
  persistable for OPEN_DOCUMENT), data + ClipData. Rules in `logic/PhotoPickRules.kt` (unit-tested).
- **Routing** (checked on the phone with `cmd package query-activities`):
  - (a) `GET_CONTENT` image/video → `TrampolineActivity` (120) now forwards to the grid (stock forwarded
    to MediaProvider's photo picker); `OPEN_DOCUMENT` image/video → `PickActivity` redirects to the grid
    before building its UI. **Live.**
  - (c) `ACTION_PICK` image/video (and `vnd.android.cursor.dir/image|video`): no system handler on this
    ROM; all ~21 matches are at 0 → the chooser lists "Files" (= Blazer) next to MiXplorer etc. **Live via
    the chooser**; "Always" makes it direct (owner's one tap; not set by me).
  - (b) `MediaStore.ACTION_PICK_IMAGES` (Chromium/Cromite file inputs, androidx `PickVisualMedia`):
    MediaProvider `PhotoPickerActivity` priority 100. Our filter asks 110 but is **capped to 0** while
    Blazer is only a `/data` update of a `/system` copy without that activity (`ComponentResolver`).
    **Not yet**; it switches when Blazer is promoted into the ROM — queued in
    `~/homelab/crDroid/HANDOFF_OTA_2026-12-04.md` step 1 and `70-crdroid-rom.md`. Nothing in MediaProvider
    was touched. (Faster but not done: refresh the `blazer_documentsui` APatch overlay with this APK +
    reboot — owner's call.)
- **Phone test (hidden display, 14:40-14:50, throwaway probe `dev.blazer.photoprobe`, source in the
  session scratchpad only)**: GET_CONTENT image/* → grid → phone photo, 3,661,032 B read, md5 = the file
  on disk; OPEN_DOCUMENT multi → Timeline → 2 Immich photos read byte-exact (md5 = server original),
  persistable grants taken; Search "dog on a beach" → smart hits; Albums filter "blazer" → blazer-test →
  pick read byte-exact; ACTION_PICK → chooser → Files → grid; PICK_IMAGES max 3 (explicit component):
  4th selection refused ("Up to 3"), 3 URIs read; Firefox `<input type=file accept=image/* multiple>` →
  grid → 2 files with right names/sizes; Cromite → still the system photo picker (path b). Provider as
  root: Albums 428, Archive years, Search 200 rows with the session token.
- Not run on the phone: the sorted-order build's grid look (listing order checked through the provider
  after install), video tiles, the long-press preview, "Files…" hand-over, away from the tailnet in the
  grid (shows the provider's "did not answer" text by design).
- **Installed 2026-12-04 14:58:32**: `0.2-system` vc 3600, md5 `bdf9aed48c55ff6d07845cd5f88db089`,
  22,295,265 B, built from `5d9b8f8`; copy `~/tmp_flash/blazer-files/blazer-0.2-system-5d9b8f8-bdf9aed4.apk`
  (14:38 build `b98f413` md5 `66690819…` there too). Way back: `blazer-0.2-system-10eea0a-b2220529.apk`
  (step 6, 12:22) with `BLAZER_SYSAPP_INSTALL_OK=1 adb install -r -t -d`; that build sends the secret
  only as `x-api-key`, so put the vault-stream key back in the place dialog first. After the install:
  provider order = server order (Timeline/2026/12 newest first; Search = the server's smart order) and a
  grid pick from Timeline read byte-exact. Probe uninstalled, secret copies removed from phone and comrade.
- Tests: rust workspace **426** (+3 auth, +1 live archive (skipped without env), +1 listed sort), rust-jni
  **72**, gradle **312 per flavour** (+7 `PhotoPickRulesTest`; 1 skipped each), lint 0 errors. Live:
  `BLAZER_IMMICH_LIVE=1 IMMICH_SECRET_FILE=<file> cargo test -p fs-net --test immich_live --
  --test-threads=1` → 5/5 with the session token and with the vault-stream key (`BLAZER_IMMICH_SMART=1`
  also asserts smart hits).

## Step 6 — Immich (2026-12-04, branch `step6-immich` from `main` 972b939, not merged, not pushed)

**What it is.** Immich (comintern, 2.7.5, `http://100.109.55.11:2283`) is a
fourth place type next to SFTP/SMB. Core: `rust/crates/fs-net/src/immich/`
(`vfs.rs` tree + names + dates, `api.rs` REST over `ureq` 3 without TLS,
`mod.rs` the `Backend`), `RootSpec::Immich { host, port }`, spec
`immich://api@host:port`, the API key is the place secret (`blazer_secrets`).
- Tree: `Timeline/<yyyy>/<mm>` (server buckets, `visibility=timeline`, so
  **archived assets are not listed**, as in the Immich app), `Albums/<album>`,
  `People/<name>` (named, visible people), `Search/<query>` (smart search;
  falls back to a file-name search when the server answers 5xx). Files carry
  the original name, EXIF byte size, `fileCreatedAt`, MIME. Same name twice in
  one folder: later ones get ` ~<8 id chars>`; duplicate album names too.
- 350 ms guard: a server not heard from for 20 s is TCP-probed first
  (`probe_timeout`), so away from the tailnet a call fails in ~350 ms.
- Originals stream (`/original`, HTTP ranges for random access; `read_at`
  fills the buffer — see fix below). Thumbnails from `/thumbnail`
  (WebP small / JPEG preview) into the shared `cacheDir/thumbs` cache.
- Uploads: the job engine's temp is a local staging file
  (`cacheDir/immich-staging`), the rename to the final name is the upload:
  SHA-1 → `bulk-upload-check` (duplicate = nothing sent) → multipart
  `POST /assets` with the source mtime as file date → album add when the
  target is `Albums/<album>`. Copy of an asset into an album inside the place
  = `copy_native` = album add only ("Add to album…" in the row menu). A new
  folder in `Albums` = a new album. Nothing on the server is ever deleted,
  renamed, moved or changed (backend refuses; pane refuses Delete/Rename/Move/
  Cut on Immich sources with a toast; paste only into Timeline, Albums or an
  album).
- Pane: dialog type "Immich (photos)" (server URL + API key), server
  thumbnails, Find = `Search/<query>`, row menu Open (our provider URI, streamed)
  / Info / Copy / Add to album…; the warm-up lists `/Albums` (tests the key).
- Provider: Immich root `net<id>` with `FLAG_SUPPORTS_SEARCH`
  (`querySearchDocuments` = `Search/<query>`), files advertise only
  `FLAG_SUPPORTS_THUMBNAIL` (`openDocumentThumbnail` from the server through
  the cache), upload folders `FLAG_DIR_SUPPORTS_CREATE` only once writable.
  `NetworkGate`: IMMICH **read-verified** (published), **not write-verified**
  (provider create+write never ran on the phone), so the provider root
  advertises search only (flags=8).
- API key: the vault-stream key (`~/homelab/vault-stream/.env`) is in the app
  (typed into the dialog on the hidden display). A dedicated "blazer-files" key
  could not be made: that key lacks `apiKey.create` (it also lacks
  `asset.delete`, which suits this app).
- Commits: `a0a2046` core + bridge, `0f591d4` app, then the phone fixes
  (Open needs published roots, provider search root id `net101:`, `/Search`
  never cached + search runs before the tree walks to it, `read_at` fills the
  buffer, IMMICH out of the write gate).
- Tests: fs-net Immich unit 15 (offline), live 4 (`BLAZER_IMMICH_LIVE=1 cargo
  test -p fs-net --test immich_live -- --test-threads=1`; read-only except the
  test album), rust-jni +2, gradle +8 per flavour (`ImmichPlaceTest`).
  Suite totals: see "Installed" below.
- **Phone-tested (hidden display, 12:05-12:20)**: place added through the
  dialog → "connected"; root shows Timeline/Albums/People/Search; Timeline
  years; `Albums/blazer-test` lists with server thumbnails; **Open** → chooser
  → MiXplorer image viewer showed the original; **upload**: copy of
  `/sdcard/blazer-test/imm/blazer-phone.png` (mtime 2026-06-15 11:00) and paste
  into `Albums/blazer-test` → asset on the server with the same SHA-1, date
  2026-06-15 09:00Z, in the album, thumbnail in the pane; Delete on an Immich
  file → refused with the toast; Find "blazer" → `Search/blazer` with both
  files. Provider (as root, `content`): roots list `net101:` Immich flags=8,
  children of the root and of `Search/blazer`, `content read` of an original
  byte-exact (md5 match) after the `read_at` fix (before: 763 of 1642 B).
- **Code-only / not run on the phone**: provider create+write upload (`content
  call` cannot pass a URI extra; no probe app source left) — hence not
  write-gated; `querySearchDocuments` through a real picker (the shell sends
  no query arg; the children of the same folder were checked);
  `openDocumentThumbnail` from another app (same cache code as the pane rows,
  which work); Add to album from the pane dialog (428 albums to scroll; the
  same `copy_native` path ran in the live test); People/Timeline months on the
  phone (live tests on comrade); away-from-tailnet (unit test: ~instant
  Timeout on a closed port).
- Server facts found: smart search needs Immich's ML at `http://100.108.8.60:3014`
  (`immich-ml-baremetal.service` on comrade; started 2026-12-04, works since step 6b).
  Months: `timeline/buckets` without a visibility filter counts archived
  assets (2026-04: 5568 vs 651 on the timeline).
- Test data on the server: album `blazer-test` (made by the live test) with
  `blazer-test.png` (32×32, from comrade) and `blazer-phone.png` (24×24, from
  the phone). Nothing else was added or touched. On the phone:
  `/sdcard/blazer-test/imm/blazer-phone.png`.
- Known limits: the Immich root row shares the pane path `/` with Device root /
  Root (uid 0), so their chevrons show expanded together and the first tap on
  the Immich row may only collapse (tap again); year/month folder times show
  01:00 (UTC midnight in local time); a file pasted under a name that the
  server already holds by checksum shows under the server's original name; a
  stalled original stream fails only after the 30 s read timeout.
- **Suites on `10eea0a`**: rust workspace **421** (`--no-fail-fast`, the 4
  live tests print SKIPPED without the env var), rust-jni **72**, gradle **305
  per flavour** (1 skipped each), lint 0 errors.
- **Installed 2026-12-04 12:22:07**: `0.2-system` vc 3600, md5
  `b22205296c0820bd92ea121f68faa18e`, 22,229,421 B, built from `10eea0a`;
  copy `~/tmp_flash/blazer-files/blazer-0.2-system-10eea0a-b2220529.apk`. After
  install: `content read` of an Immich original byte-exact again. Way back:
  `blazer-0.2-system-b43c3c0-b0a9ab26.apk` there (step 5b, 11:22) and
  `BLAZER_SYSAPP_INSTALL_OK=1 adb install -r -t -d`. The Immich place (id 101)
  stays in the app's store (an older build drops the unknown line on its next save of places).
- Hidden-display note: closing a `pixel-vscreen` session crashed SystemUI once
  at 12:12:29 (crDroid battery bar on the decorated hidden display); the tool
  now starts scrcpy with `--no-vd-system-decorations`, the app launches fine
  without decorations, and a stop with it left `logcat -b crash` empty.

**Open questions for the owner (step 6/6b):**
1. Merge `step6-immich` into `main`?
2. PICK_IMAGES: wait for the OTA promotion, or refresh the APatch overlay now (needs a reboot)?
3. ACTION_PICK: tap "Always" for Files once in the chooser (or keep choosing)?

## Step 5b — volume trash (2026-12-04 11:20, branch `step5`; `main` = bb70e39)

Owner decision: the trash moved out of app data. A Delete rule now **renames**
into `<volume>/.blazer-trash/<run id>/<source name>/…` on the source's own
volume (`/sdcard/.blazer-trash` for primary storage, `/storage/XXXX-XXXX/…`
for others, else the mount point by `st_dev`), with a `.nomedia` file
(`fs_sort::volume_trash`, `prepare_trash`). Trash roots come from the journal
(`trash_roots_from_journal`), so usage, **Empty trash** (asks first) and
**expiry** reach every volume; runs older than **30 days** are removed at
service start and in each catch-up sweep (`expire_trash`). Listings skip
`.blazer-trash` folders. Migration: the old in-app trash
(`files/sorter/trash`) was empty on the phone; runs that point there still
undo, and the folder is removed by the next expiry once empty (it still
exists on the phone until an on-arrival rule starts the service).
- Commit `b43c3c0`. Tests: rust workspace **402**, rust-jni **70**, gradle
  **297 per flavour**, lint 0 errors. New: rename keeps the inode, expiry
  (31 d gone, 29 d stays, Empty takes all), undo of an old in-app trash run,
  listings skip the trash, volume mapping.
- **Installed 2026-12-04 11:22:56**: md5 `b0a9ab26dd0398996e894c493da316c7`,
  21,505,185 B, from `b43c3c0`; copy in `~/tmp_flash/blazer-files/`. Way
  back: `blazer-0.2-system-6c71983-bbabb5ce.apk` there (09:15 build).
- **Phone check (hidden display, 11:23)**: manual Delete rule on
  `/sdcard/blazer-test/deltest` (`.log`, ≥30 d) → `arrived-old.log` appeared
  at once in `/sdcard/.blazer-trash/<run>/deltest/` with the **same inode**
  (414726 → rename, no copy), `.nomedia` present; History → Undo put it back
  (same inode), the run folder went, `.nomedia` stayed. Test rule removed, no
  service running. Not run on the phone: expiry (needs 30-day-old runs; unit
  tested) and Empty trash on the new trash.

## Step 5 — branch `step5` (2026-12-04), merged to `main` (bb70e39)

Commits `8ee2d7c..` on top of `main` 162f92a (step 4 was merged into `main`
on the owner's word). The owner decides the merge.

- **SMB share discovery.** Own NDR32 DCE/RPC client
  `rust/crates/fs-net/src/srvsvc.rs`: bind srvsvc v3.0 over NDR32 through
  `FSCTL_PIPE_TRANSCEIVE` on `IPC$\srvsvc`, `NetrShareEnum` opnum 15 level 1,
  reply decoded by hand (multi-fragment replies joined; hostile counts
  refused). Unit tests compare bytes (bind, request stub) and decode replies.
  Live against comrade's Samba (`cargo run -p fs-net --example smb_shares`,
  reads `smb.env`): `comrade`, `pixel`, `DDRXT4` (disk) + `IPC$`.
  Bridge: `nativeSmbShares(spec, secret)` → JSON of disk shares only.
  Dialog: **Find shares** button (SMB only) under the share field; uses the
  typed password, or the stored one when editing; picking a share fills the
  field (a folder typed under the same share is kept). Typing stays possible.
- **Sorter: Delete rules, on/off, run on arrival.**
  - Core (`fs-sort`): `plan_to_trash` plans a Delete rule as moves into
    `trash/<source name>/<rel>` (rename-suffix, never replaces); journal op
    `trash`; undo restores like a move. A plain `plan` of Delete is still the
    engine's hard delete, but the bridge refuses Delete without a trash folder.
    `watch_rule_opts(…, trash)`; the watcher blocks with no timeout while idle.
  - `fs-local` inotify watcher: untimed `poll` + eventfd to stop (was a 50 ms
    poll = 20 wake-ups/s per watched folder; also helps the pane).
  - Bridge: plan/run take the trash root (`files/sorter/trash`, Delete runs go
    to `trash/<run id>/`); a run with nothing to do returns 0 (no job, no
    journal run); `nativeSortWatchStart/Stop`.
  - UI: action Move/Copy/**Delete (to the app's trash)**, **Run on arrival**
    checkbox, rule menu **Turn on/off** (a rule that becomes a Delete rule is
    saved OFF; turning it on asks), off rules do not run, History → **Trash…**
    (size + Empty trash, asks; emptied runs can no longer be undone). Store
    line v2 (v1 lines still read).
  - `ui/SorterService` (foreground, `specialUse`, min-importance
    notification "Watching N rules"): one Rust watcher per rule that is on and
    on-arrival; catch-up run at service start / rule change and every 6 h
    (picks up subfolders, files that arrived while nothing watched, and files
    that only now reach the minimum age). Started from the browser, after
    boot (`BOOT_COMPLETED`) and after an app update (`MY_PACKAGE_REPLACED`);
    `START_STICKY`. Limit: the watcher sees the source folder itself, not its
    subfolders (catch-up covers those).
- **Thumbnails.** `Thumbnails.kt` + `logic/ThumbRules.kt`: images, videos,
  audio covers, PDF first page (PdfRenderer), local files only (not places,
  archives, root-daemon folders). Disk cache `cacheDir/thumbs` (webp, 192/512
  px buckets, 64 MB cap, LRU trim to 75 %), memory LRU 1/16 heap, two
  background threads newest-first, cancelled on rebind/recycle. Provider:
  `openDocumentThumbnail` from the same cache, local media rows advertise
  `FLAG_SUPPORTS_THUMBNAIL`.
- **Found on the phone and fixed (2026-12-04 09:05-09:10):**
  - `fs-local` statx file keys used `major<<32|minor` while `stat`/std give
    `makedev()`; equal only for major 0 (host tmpfs). On the phone (`/data`
    254:53) every sorter undo refused as "changed since (kept)" — this also
    hit manual Move undo since step 4. `dev_key` now = `makedev` (`a2a4b7e`).
    Journal lines written before still undo (their Done keys were std-encoded).
  - Undo of an arrival rule's run put the file back and the watcher trashed it
    again at once. Files an undo restored (same path, size, mtime) are now
    skipped by that rule's watcher and catch-up until they change (`340f8a6`).
- **Tests (step5 head `6c71983`):** rust workspace **396** / 47 bins
  (`--no-fail-fast`), rust-jni **70**, gradle **297 per flavour** (1 skipped
  each), lint 0 errors.
- **Installed 2026-12-04 09:15:26**: `0.2-system` vc 3600, md5
  `bbabb5cec2df7ef95c1a9cf23f120d4e`, 21,488,665 B, built from `6c71983`
  (= branch head except this STATE/docs commit). Copy:
  `~/tmp_flash/blazer-files/blazer-0.2-system-6c71983-bbabb5ce.apk` (earlier
  step-5 builds there too). Way back: rebuild `4ccd098` (md5 `b653deaf…`,
  the 12-03 23:39 build) and `BLAZER_SYSAPP_INSTALL_OK=1 adb install -r -t -d`.
- **Phone test (hidden display, 2026-12-04 09:00-09:15) — WORKED:**
  - Thumbnails in the pane: `photo.jpg`, `page.pdf` (first page), `clip.mp4`.
  - Find shares (editing DDRXT4, stored password): lists `comrade`, `pixel`,
    `DDRXT4`; picking fills the share field. Place left unchanged (cancelled).
  - Delete rule `oldlogs` (deltest, `.log`, ≥30 d, on arrival): saved OFF with
    the hint; preview `old.log → trash/deltest/old.log` (fresh.log too young),
    no Run while off; Turn on asks; service started (foreground, specialUse);
    catch-up trashed `old.log`; arrival: a pushed `.log` with an old mtime was
    trashed within seconds, a young one stayed; History "1 to trash"; Undo
    restored (after the two fixes) and the file stayed; Trash… showed
    "1 files, 4 B", Empty trash asked and emptied it.
  - After an app update the service came back by itself (MY_PACKAGE_REPLACED).
  - Removing the last arrival rule stopped the service.
  - Manual Move rule (sortsrc, `.jpg`, `{year}/{month}`): preview and run put
    `midnight.jpg` (2026-07-01 01:30 CEST) in `2026/07` and `june.jpg` in
    `2026/06`; Undo put both back with their mtimes and removed the folders.
  - Both test rules were deleted afterwards (no rule, no service running).
- **Not tested on the phone:** reboot (`BOOT_COMPLETED`; not rebooted on
  purpose), the 6-hourly catch-up, `openDocumentThumbnail` from another app
  (only our own picker exists; the flag + cache path are unit-tested), Find
  shares with a typed password on a new place (avoided typing the password via
  adb), Copy rules on arrival, recursive arrival (subfolders: catch-up only).
- **Open / known limits:** (trash location/expiry: decided and done in step
  5b above.) Share discovery reads one transceive reply (64 KiB;
  more shares than fit is an error asking to type the name). Arrival history
  gets one run per arrived file.
- Test files on the phone: `/sdcard/blazer-test/thumbs` (photo.jpg, clip.mp4,
  page.pdf), `/sdcard/blazer-test/deltest` (old.log = 2026-10-01, fresh.log,
  keep.txt), `/sdcard/blazer-test/arrive` (empty).

## Step 4 — branch `step4-ui` (2026-12-03), merged to `main` 2026-12-04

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
