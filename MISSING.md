# Blazer Files — what is still missing

The one living list of open items. Made 2026-12-16 by Claude Code from three
sweeps (FilePipe v3.13.0 / v3.14.0-Preview-92, twig v1.19.0 + commits to
2026-12-16, and every open item in STATE.md, SPEC.md, the studies, ledgers and
the code). Update this file when an item is done or dropped; STATE.md keeps the
history. Size: S = small, M = medium, L = large.

Checked on the phone 2026-12-16: runs from `/system/priv-app/BlazerFiles`
(vc 3700); `PICK_IMAGES` resolves to our photo grid (110); the APatch module
`blazer_documentsui` is gone; no crash entries; **the sorter has zero rules**;
FilePipe (3.13.0) was never opened on the phone; twig on the phone is 1.18.4.

## 1. Browser basics (biggest gaps)

- [x] **Open a file.** (2026-12-16, branch `round1-browser`) Tap opens with
      nothing ticked, icon tap ticks; row menu Open / Open with… for every
      provider-served kind (not inside archives).
- [x] Share (`ACTION_SEND`) selected files. (2026-12-16: row menu + strip "Share")
- [x] Name dialogs close before the core answers "exists", the typed name is
      lost (`ui/PaneActivity.kt:507` New, `:547` Rename). S (2026-12-16: stay
      open until the job succeeded)
- [x] Back goes up a folder (2026-12-16: search, ticks, up the tree, leave;
      no setting — twig's "Up then close" is the fixed behaviour). S
- [x] Recent locations. S (2026-12-16: overflow "Recent", 15, dwell 1.5 s,
      both panes, persisted; not in the picker)
- [x] "Show in other pane". S (2026-12-16: row menu; folder opens, a file's
      folder opens with the file highlighted; switches to dual)
- [x] Long-press range tick, tap the count to review the selection. S
      (2026-12-16: icon long-press with ticks = range in the same folder; count
      tap = review list with untick + Clear all)
- [ ] Folder tick cycle (twig's folder -> contents -> none). S — not built:
      our folder tick stays as it is (round-3 decision)
- [x] Select by pattern / invert selection (new in twig). S (2026-12-16)
- [x] Scrollbar drag-to-scroll (new in twig; ours is display-only,
      `res/layout/fragment_pane.xml:82`). S (2026-12-16: `ui/FastScrollBar.kt`)
- [x] APK opens as an archive (new in twig). S (2026-12-16: row menu "Open as
      archive" for .apk/.apks/.xapk/.jar; fs-archive reads them as zip)
- [x] "Retry unfinished items" after a failed transfer. S (2026-12-16:
      `logic/RetryRules.kt`. Round 4, branch `round4-jobs`: exact, from the
      core's per-item outcomes, see the next two lines)
- [x] Retry redoes a folder exactly when it arrived under a "Keep both" name
      or merged into an existing folder. (2026-12-16 round 4: `fs-jobs`
      `outcome.rs` records per top-level source the destination actually used
      + outcome + "complete", and every unfinished child with its own
      destination; a copy AND a move retry only the unfinished children, each
      into its recorded folder (`dir (1)/…`, never the user's `dir`); a move
      then rmdirs its emptied source folders (only if empty, never recursive).
      One retry job, `nativeJobSubmitEx` with exact targets + the first run's
      "apply to all" answers (new submit-time policy in the core). Also: a
      move that fell back to copy + delete and failed between the two reports
      what exists where.)
- [x] 2026-12-16 round-4 review fixes (branch `round4-jobs`): DATA LOSS fixed —
      a move retry re-moved the whole folder with the sticky Replace all and
      overwrote a file the user had answered Skip for (and deleted its
      source); now only unfinished children + rmdir-if-empty (`9bef962`).
      Inherited "apply to all" never answers an item with a recorded target,
      Keep both all inherited = files only, a retry that may hold a folder
      drops Replace/Merge/Keep-both all; a move from a cut child list is not
      retried. Presence stats: none after a cancel/timeout, 500 ms each, 2 s
      per job, "unknown" never treated as safe (`42e3180`). Pre-scan stops
      inside a listing, at most 3 count threads ("Size unknown" past that)
      (`e74f70c`). A subfolder cancelled during its source rmdir is recorded
      (`e3a50b7`); loops never retried (`b0b834b`); a retry pre-answers
      Replace only for the user's own Replace (`7bb07f8`); Retry passes the
      first submit's root / system-path gate (`286c38e`); Duplicate on SFTP /
      key-less SMB names `x (1)` and can never replace its source
      (`99e5599`).
- [x] Retry: same-name sources of one copy (`A/x.jpg`, `B/x.jpg`) are each
      retried exactly (2026-12-16 round 4: per-source records, no name matching)
- [x] Copy confirm shows planned size (2026-12-16 round 4: files / folders /
      bytes counted by the core off the main thread, stops at 50,000 entries
      or 2 s and then says "More than N items, at least X"; also on Paste;
      "1 item selected" plural fixed)
- [ ] Round-4 limits (open): (a) items the user skipped by a conflict answer
      (or a copy into itself) are counted, never retried — the user's own
      decision; (b) a child list cut at 10,000 records lists that folder "copy
      it again by hand" (a MOVE with any cut list offers no retry at all);
      (c) a hung backend call itself cannot be interrupted: the count shows
      "Counting…" until its time limit, a 4th stuck count shows "Size unknown";
      (d) if the user renames/deletes the first run's destination folder
      before tapping Retry, the retried children fail NotFound (asked as
      errors); (e) a selection the job cannot use now closes the confirm
      dialog with the toast before Copy is tapped (was: after). S
- [x] Favourites (with reorder). M (2026-12-16: root row at the top,
      Move up/down/Remove, removed places greyed; read-only in the picker)
- [x] Grid view. M (2026-12-17 round 5, branch `round5-grid`, NOT on the phone yet: strip button
      Grid/List per pane (persisted per pane index, picker panes own keys, never per folder); one
      folder as tiles, folders too; root rows as tiles on top; thumbnails photos/videos/audio/PDF
      through `Thumbnails` (same caches), play badge on videos; middle-ellipsis names; 3 tile sizes
      in ⋮ -> Display; `ui/GridAdapter.kt`, `logic/GridRules.kt`)
  - [ ] Grid: video duration badge (needs MediaMetadataRetriever per tile = not cheap; play badge now). S
  - [x] Grid: folder tiles show "N items" (2nd line, folder counts on; FolderCounts, same laziness).
        Size / date stay off the tiles (brief: count only). (2026-12-17 fix round r5a)
  - [ ] Grid: ticks are not restored after process death (same as the list). S
  - [x] Grid: a name with spaces kept its start but lost the extension -> label now fitted as a
        2-line StaticLayout of the label width before the middle ellipsis. (2026-12-17 r5a)
  - [x] Grid review r5a (2026-12-17, branch `round5-grid`, NOT on the phone yet): folders left in
        the grid are closed + unwatched (only the shown folder and its ancestors stay open, Refresh
        lists only the shown one); every navigation announces the folder to the picker
        (`folderChanged()`); root tiles = NO current folder ("Places" in the path bar; Paste / New /
        destination / Extract-to-other / All / pattern / invert / Find / sort-remember / Recent /
        "Use this folder" + Save refused with "Open a folder first"); List -> Grid drops ticks in
        other folders with a count toast; root-tile tints/text size follow Display changes;
        rotation on the root tiles stays there; strip Grid/List label from the pane itself.
    - [ ] Phone checks (lead): SFTP grid: enter/leave many folders, Refresh = one listing; picker
          "pick a folder" in grid: search hit -> folder, summary + "Use this folder" follow; Back to
          root tiles -> Paste / New / ⋮ actions say "Open a folder first", path bar "Places";
          rotate picker on root tiles; long spaced names keep ".jpg"; folder tiles "N items".
- [x] Row extras: folder counts. (2026-12-16 round 4: "12 items" on folder rows, ⋮ -> Display
      toggle, default on; phone storage + root daemon only, off the main thread, visible rows only;
      review fix: count-only native call `rust-jni/src/counts.rs`, cap 10,000+, cancel token,
      4 s limit per count, off for the session after 2 stuck counts, `logic/CountLane.kt`)
- [ ] Row extras: permissions column. S
- [x] Properties: hash, EXIF, tap-to-copy. M (2026-12-16: BLAKE3 / SHA-256
      via `rust-jni/src/hashing.rs` with progress + cancel; EXIF basics for
      local images, GPS behind a tap; tap a value copies it)
- [ ] Properties: tabbed card layout (still one scrolling card). S
- [ ] Edit permissions / owner (new in twig; core has `Backend::set_attrs`). M
- [x] Sort per folder. (2026-12-16 round 4: Sort dialog "Remember for <folder>" / "Clear",
      `logic/FolderSorts.kt`, 200 folders max)
- [ ] Folder order (folders first / mixed) as a setting. S — still open after round 5: the
      order is decided by the Rust core's resort (`nativeResort` has no folders-first switch);
      the Settings page says "Folders always come first".
- [x] Duplicate, batch / regex rename. (2026-12-16 round 4: row menu Duplicate = copy into the
      same folder, engine names `x (1).ext`; Rename with 2+ ticked = batch dialog, `logic/BatchRename.kt`;
      review fix: RegEx in Rust's linear-time `regex` crate, `rust-jni/src/batch_rename.rs`)
- [ ] Batch rename: a chain or swap (a->b while b->c) is refused, not ordered; renaming runs one
      job per item (no single core job, no undo). S
- [x] Settings page (date format, hidden files default, bar positions). M (2026-12-17 round 5,
      branch `round5-settings`: `ui/SettingsActivity.kt`, ⋮ → Settings, browser only, not exported.
      View: row height, text size, theme, holo, folder counts, date format (phone default /
      dd/MM/yyyy / ISO / relative 7 days), size units (binary as before / decimal; all sizes go
      through `Format.size`), Hidden now + Hidden at start (as last left / always hidden / always
      shown). Panes: layout, path bar top/bottom. Behaviour: tap on a file opens / ticks (icon
      does the other), default sort key + direction, forget per-folder sorts (N), Recent on/off +
      clear, clear favourites (confirm). Sorter line (service state, rules on/total) opens the
      rules; Network: Add a place (back in the browser) + places with state; About: version,
      install source, Copy debug info (no paths/places/secrets). Logic `logic/DisplayFormats.kt`,
      `logic/RowOrder.kt`, `logic/SettingsRules.kt`; option lists shared with the ⋮ dialogs in
      `ui/SettingsOptions.kt`. Applied on return without restart (`Prefs.settingsStamp`; theme /
      sizes recreate the browser like the menu does).)
- [ ] Settings left out in round 5: (a) strip on the LEFT — in single mode the strip already
      sits right of pane A and left of pane B (PaneLayout scrolls A|strip|B), so a side option
      needs a layout rework; (b) "confirm before delete off for trash deletes" — every browser
      delete is permanent (no trash in the browser), so the confirm stays always; (c) folders
      first / mixed (Rust core); (d) build commit in About (BuildConfig has none). (e) grid tile
      size: the row is on the page (View, `Prefs.tileSizeSetting` on key `grid_tile_size`, 0..2,
      default 1); AT MERGE keep ONE accessor (the grid branch's `gridTileSize`) and make the grid
      re-read it on `PaneFragment.applySettings`.
- [x] Settings review fixes (2026-12-17, `round5-settings`): place ids never reused (stored
      counter `net_place_next_id`, `PlaceStore.nextId`; a removed place also drops its root-row
      line, folder sorts, Recent); exact dates (`Format.dateExact`, seconds) in Properties, the
      conflict question, sorter History — relative only in rows; delete confirm sizes through
      `DisplayFormats.size`; path bar bottom browser only; strip dividers at fixed group
      boundaries (`logic/StripPlan.kt`), strip never empty (Up stays); root order decode cached;
      relative words in `strings_settings.xml` plurals, rows rebound on resume; Settings keeps
      dialogs over rotation (configChanges) and dismisses them on destroy; new Prefs getters read
      defensively (`ui/PrefRead.kt`).
- [ ] After the grid merge: grid tiles with relative dates need the same rebind on resume as
      the rows (`PaneFragment.applySettings` only rebinds the list adapter).
- [ ] "Save here" target for shares coming from other apps. M
- [x] Root-row and strip-item visibility / order dialogs. M (2026-12-17 round 5, on the
      Settings page: tap = show/hide, ▲/▼ = order, Reset. Root rows keyed `fav`, `<kind>:<path>`,
      `net:<id>`, `host:<provider identity>` (`RootItem.hostKey`, not the runtime tree number);
      new rows show at the end, absent rows keep their slot, a hidden row stays while open, all
      hidden = all shown, store bounded (300 lines, 512-char keys). BROWSER only — the picker
      keeps all its rows. Strip items read from `action_strip.xml` at runtime (id names), so the
      Grid/List button appears by itself; Paste keeps its "only with a clipboard" rule; strip
      settings never apply in the picker.)
- [ ] Media rescan after changes; Keystore-encrypted place secrets (plain
      prefs today, `logic/PlaceStore.kt:26`). M
- [ ] SPEC §4.2 extras: BLAKE3 check after copy, tabs, drag between panes,
      launcher shortcuts. L
Dropped by the owner 2026-12-16 (do not reopen): twig server index / offline
search of SMB/SFTP data, RAR reading.

Skipped on purpose (twig-only): PDF viewer, Wi-Fi sharing, customizable menus, SQLite editor, NFS.
(Owner 2026-12-24: picture, text and Markdown viewers are IN — built 12-24, see below; PDF stays out.)

- [x] Built-in viewers (2026-12-24, `d556c68`, from twig): picture viewer with swipe through the folder in pane
      order, zoom, hi-res region, animated GIF/WebP, all place kinds (phone, Termux/root, SFTP/SMB/Immich via cache
      copies of current ± 1); read-only text viewer (first 4 MiB, Copy all ≤ 200,000 chars); Markdown rendered
      (twig's MarkdownHtml, WebView without JS/network) + Source. Open with… unchanged. STATE "Built-in viewers".
  - [ ] Viewers, not phone-checked: pinch, SMB / Immich pictures, search-hit and grid taps, HEIC, SAF host trees,
        rotation. S
  - [ ] Viewers, left out: SVG (twig needs AndroidSVG), relative images inside Markdown (nothing is loaded), text
        past 4 MiB (only the head; no "load more" / tail for logs), Copy all past 200,000 chars, EXIF / info in the
        picture viewer, slideshow, delete from the viewer, return to the last viewed picture in the pane. S

## 2. Sorter (vs FilePipe)

Round 2 (branch `round2-sorter`, 2026-12-16, not merged, not phone-tested):
the editor now exposes what the core has (Advanced part, store line v3).
Round 4 (branch `round4-sorter`, 2026-12-16, not merged, not phone-tested):
replaced flag, subfolder watching, burst runs, overlap warning, per-run
notification, main button, schedules (store line v4, export version 2).


- [x] Editor exposes what the core has (patterns, size, max age, hidden,
      several sources, mirror subfolders, `{rel_dir}`). M — 2026-12-16
- [x] Patterns one per line, wildcard <-> regex conversion. S-M — 2026-12-16
- [x] Exclude whole folders. S — 2026-12-16
- [x] Run acts on exactly the previewed files (Run plans again,
      `rust-jni/src/sorter.rs:155-179`). S — 2026-12-16
- [ ] Per-file history + undo of only some files. M
- [x] Duplicate rule, undo a rule delete. S — 2026-12-16
- [ ] Rule groups. S-M
- [x] Import / export of rules. S-M — 2026-12-16
- [x] Schedules (daily / weekly / every N hours). M — 2026-12-16 round 4:
      inexact allow-while-idle RTC_WAKEUP alarm; missed slots run once.
      Review fix S3: the alarm receiver re-arms FIRST and runs the due rules
      through a JobScheduler job (`SorterScheduleJob`), never a background
      FGS start (not exempt for inexact alarms); failures show in History;
      re-armed on boot, app update, TIME_SET, TIMEZONE_CHANGED
- [ ] Sidecar files travel with their media (xmp, aae, srt; FilePipe 3.14
      preview). M
- [x] Overlap warning between rules. S — 2026-12-16 round 4
      (`fs-sort/src/overlap.rs`; warn on save, never block)
- [x] Per-run notification that opens History. S — 2026-12-16 round 4
      (on-arrival, catch-up and scheduled runs; one per rule)
- [ ] Home-screen shortcut for a rule. S
- [x] Journal pruning (history grows without limit). S — 2026-12-16 (90 days)
- [ ] Photo orientation filter. M — worth it?
- [x] Primary action setting (Preview or Run). trivial — 2026-12-16 round 4
      (a Delete rule's main button always previews)
- [x] Arrival watcher sees subfolders. M — 2026-12-16 round 4
      (`fs-sort/src/treewatch.rs`, limit 4000 folders, then "partial" + the
      6 h catch-up)
- [x] One history run per burst of arrivals, not per file. S — 2026-12-16
      round 4 (3 s quiet / 30 s max wait from quiet_ms 2000)
- [x] An on-arrival rule with a minimum age never fires on arrival (waits for
      the 6 h catch-up; from the code, not phone-tested). S — 2026-12-16: the
      watcher runs a young file when it comes of age
- [x] Preview lists more than 60 files (`ui/SorterUi.kt:372`). S — 2026-12-16
- [ ] Sorting on SMB/SFTP places (local paths only,
      `rust-jni/src/sorter.rs:90`). M-L
- [x] Folder pickers in the editor instead of typed paths. S — 2026-12-16

Known limits after the round-2 review fixes (2026-12-16, open):

- [x] The journal's `replaced` flag reflects the PREVIEW. S — 2026-12-16
      round 4: the journal records what the run did; a replaced file is kept
      in `<volume>/.blazer-trash/<run id>/` and Undo puts it back; a name
      the preview showed free is never replaced (skipped)
- [ ] An app downgrade to a build BEFORE the round-4 review fixes drops
      rules: a build before store line v3 drops every v3/v4 rule, a
      round-2/3 build drops every v4 rule, because old decoders refuse longer
      lines and the next save writes the list without them. Export first.
      From the review fixes on (S5) a line of an unknown version / field
      count is never read as a rule and is kept verbatim on every save
      ("N rules from a newer version are not shown"). S
- [x] M2 (round-4 engine pass, 2026-12-16, `3e3983f`): a file arriving at
      a replaced name after the keep-aside is never replaced. Engine mode
      `SortConflict::ReplaceKeptAside`: the sorter keeps the old file aside at
      Intent, the engine publishes NO-REPLACE; a taken name fails the item
      ("the destination name was taken again…"), the arrival + source stay,
      the kept file is journalled "left" (name taken). File manager Overwrite
      unchanged. fs-local no-replace tiers: renameat2 NOREPLACE (atomic) ->
      link + unlink for files (atomic; FUSE without rename flags) -> check +
      rename (NOT atomic, two-syscall window; FAT/exFAT behind FUSE).
- [x] S1 (`8c6e813`): every cross-volume move (file manager + sorter, folders
      file by file) compares the source (size + mtime + key) before the copy
      is published and again before the delete; changed during the copy ->
      temp removed unpublished, copied once more; changed again -> item fails,
      source kept, nothing at the destination; changed after the publish ->
      both kept, item fails.
- [x] E1 (`3e0935a`): dropping a `JobEngine` clone is inert; the last handle
      or `JobEngine::shutdown()` stops it; `Ctx`'s Drop calls shutdown. The
      sorter's ManuallyDrop workarounds are gone.
- [x] G1 (`35f3889`): the interim gate (`held_for_engine_fix`,
      `execute_unattended`) is removed; unattended runs replace again.
      Old journals' "held" lines are still counted in history.
- [x] The error dialog offered "Remount" for every error (e.g. "special
      files are not copied"); now only for read-only-filesystem errors
      (`3279e6d`, core decision in `fs-jobs` `error_answers`).
- [ ] Remount itself does nothing but retry (no remount anywhere in the app
      or core), and a read-only error from a network place still offers it.
      Either implement a root remount for /system-like paths or drop the
      button. S
- [ ] Phone checks for the round-4 engine pass (no phone used): which
      no-replace tier /sdcard and an SD card take (expected: EINVAL for
      rename flags from MediaProvider FUSE, then link: if FUSE refuses link
      too, the non-atomic check + rename); an unattended Copy + Replace rule
      replaces and the old file is in `.blazer-trash/<run>`; a camera / a
      download into a watched folder while a cross-volume Move runs. S
- [ ] Round 4, from the code only (no phone): inotify on /sdcard (FUSE)
      including new subfolders, the per-run notification + its History
      link, alarms in Doze (inexact: may come late), the rule-list main
      button, the schedule editor. S
- [ ] Round-4 review fixes, from the code only (no phone): RENAME_NOREPLACE
      on /sdcard (FUSE) and SD cards (renameat2 EINVAL/ENOSYS -> link +
      unlink; any link failure -> check + rename; renameat2 EOPNOTSUPP is
      returned as NotSupported, see the errno policy in `fs-local/src/local.rs`);
      the schedule's JobScheduler job
      (expedited quota for a priv-app, runs while the app is cached); a
      source folder deleted / card unmounted -> 'partial' in the service
      notification, back to normal when it returns. S
- [x] Review 5 (2026-12-16, branch `round4-sorter`, not phone-tested):
      S1 a stat error is not "source changed" (transient errors retried 3x
      before the publish; after the publish "copied, source not deleted:
      <error>", own item outcome / error detail, never retried or
      overwritten, bytes counted once) `6198ace`; one no-replace rename (the
      sorter uses fs-local's; (dev, ino) checked before a rollback unlink)
      `9e43168`; a crashed Copy that had published counts as "replaced"; a
      "left" kept file is listed in History (header "N kept files") with
      Restore (no-replace, offers "Restore as <name> (1)") and Delete,
      expiring after 90 days `05bb8a9`; schedule job (below) `2f220a0`;
      watchers stop with their context, nothing runs on a shut-down engine,
      damaged store lines listed as "Damaged rule" with raw text + Delete
      (newer-version lines still only kept) `d934669`.
- [ ] Scheduled runs and the system (review 5 item 3, `2f220a0`): the docs
      allow neither an FGS start from `onStartJob` nor a user-initiated job
      scheduled from a background alarm. The job hands the runs to the
      foreground service when it runs or may start (exempt, e.g. battery
      optimisation off), else runs them itself; when the system stops it,
      the runs are cancelled cleanly, the job is rescheduled and the next
      alarm armed; rule ids wait in a persisted queue. Phone checks: a long
      scheduled Move (> 10 min) with the app in the background; `adb shell
      cmd jobscheduler timeout <pkg> 0x50f8` mid-run -> temps gone, journal
      written, rescheduled run finishes; an alarm while the job runs (no
      restart). S
- [ ] Review 5 phone checks: History "kept files" Restore / Restore as /
      Delete on /sdcard; a damaged rule line (hand-edited prefs) is listed
      and deletable; leaving the app (context freed) stops the arrival
      watchers without "Disconnected" runs. S
- [ ] RegEx switch exactness has two residuals: (1) a name holding a literal
      `*`: `fs_sort::glob_match` lets a pattern `*` facing a name `*` match it
      as a plain character (`*x` does not match `*ax`), the RegEx does not —
      changing `glob_match` would change what existing rules match; FAT/exFAT
      cards cannot hold such names; (2) Unicode case mapping beyond simple
      1:1 folding (Turkish İ/ı, final sigma, long s): the wildcard lower-cases
      the whole name, the RegEx folds per character. S
- [ ] Per-volume trash for a multi-source Delete rule (internal storage + SD
      card) is unit-tested with two stand-in folders on one file system only;
      that the rename stays on the card (no copy, same inode) needs a phone
      with an SD card. S

## 3. Provider / picker contract

- [x] Honour the caller's projection (2026-12-24, `5c75ad7`): every query (roots, document, all
      child listings, Immich search) returns exactly the requested columns in their order (unfilled =
      null; none asked = the default columns). Before, column 0 was always `document_id`, so AndroidX
      `DocumentFile` (canWrite / exists / isDirectory ..., one column, reads column 0) failed on
      every granted tree: Acode said "No write permission" on a folder picked through Blazer.
      Phone-checked with `content query --projection`. Acode itself: owner to test.

- [~] Append (`wa`) on network places. 2026-12-16 round 3 (`0e59bde`): SFTP done in fs-net and the
      core's refusal lifted for SFTP (proven against a throwaway OpenSSH). **Still to do:** the Kotlin
      refusal `provider/DocumentOps.kt:368-373` `appendProblem` (refuses every `Kind.NETWORK`) must let
      SFTP places through; SMB code is in but unproven, refusal stays in `rust-jni/src/doc.rs` and
      Kotlin until a live DDRXT4 check. M
- [ ] Move between two roots (`BlazerDocumentsProvider.kt:723-726`). M
- [ ] Recents, search outside Immich, change notifications. M
- [ ] `EXTRA_LOCAL_ONLY`, `EXTRA_EXCLUDE_SELF`, "other apps" list for
      GET_CONTENT, last-visited folder per calling app. M
- [ ] Other apps' DocumentsProviders: copy / move / properties (browse only
      today). L
- [ ] Time limit for provider network calls (unverified). S

## 4. Known defects

- [ ] Folder count ignores symlinks on a network place (owner's screenshot 2026-12-24 20:25,
      `~/drop/Screenshot_20261224-202541_Files.png`): the open SFTP folder comrade
      `~/platform-tools/blazer-bp4a.251205.006.a4` says "0 items" on its second line while four entries are listed
      under it (`proto11.ec.bin`, `evt.ec.bin`, `d3m2.ec.bin`, `image-blazer-...zip`), every one a symlink (arrow to
      `/mnt/DDRXT4/...` or `/run/media/...`). Probably the count skips symlinks on network places. Not fixed yet.

- [ ] Immich place looks broken (owner's screenshot 2026-12-24 20:14, `~/drop/Screenshot_20261224-201422_Files.png`;
      he had never noticed the place before): album "Seedream" opens with "0 items", "Search" shows "0 items",
      "Timeline" says 29 items, album names carry a "~hash" suffix ("Download ~bea23f05"). Not checked yet which
      of these are real faults (empty album / no query) and which are listing bugs. Low priority: the owner uses
      the Immich app itself for viewing; Blazer's picture viewer is NOT required to cover Immich.
      Owner's explanation (same evening): Immich is a GALLERY that loads pictures bit by bit; a file-manager tree
      cannot show it properly, that is why it looks broken here. The right home for it is a gallery-only page,
      and that page already exists: the photo picker other apps get ("send photo" in a chat: Phone / Timeline /
      Albums / Search). AGREED DIRECTION (owner 2026-12-24): a button on the strip (the menu bar at the
      side) opens the gallery page; Immich is no longer a row / folder tree in the browser, and the tree listing
      code for Immich goes. The button shows the whole gallery page (Phone + Immich tabs), so its label is about
      photos, not about Immich. It joins the strip's existing show / hide / order settings. The photo picker for
      other apps stays as it is. Safety point (owner): as a folder tree, Immich was a target for Paste / Move /
      New / Rename / Delete in the browser; the gallery page offers none of these (view and pick only). Check
      while removing the tree code what the tree allowed to be written to the server. Not built yet; run it when the owner is off the phone (UI checks).
- [~] Paste crash seen in the phone's crash log (2026-12-23 06:14, owner's own use, found 12-24):
      `IllegalStateException: a network location needs its place spec` at
      `logic/PaneLocation.toBridge` (`PaneLocation.kt:54`) from `PaneActivity.onPasteRequested`
      (a Move: confirm → destructive confirm → submit). 2026-12-24 `d556c68`: GUARDED — paste, copy/move to a pane
      and New refuse with a toast when the network folder has no place spec, and log
      `blazer-pane: network location without a place: <path>`. Root cause (why `placeFor` found no place for a
      NET folder) NOT found / not reproduced: read that log line after the next occurrence. S

- [x] Recent list: `/sdcard` labelled "0", Device root / Immich both "/" (2026-12-16 round 4:
      root-row label rule); hidden pane re-recorded at the top / listed first at start (round 4:
      only user navigation in a visible pane records); Recent -> Device root did nothing
      (round 4: `PathBytes.startsWith("/")` was false for `/` itself).
- [ ] Duplicate on SFTP/SMB asks the conflict question instead of naming the copy `x (1)`:
      fs-jobs `engine.rs` keeps both only when the stat has a file key (network stats have none).
      Owned by the fs-jobs agent; until fixed the row menu hides Duplicate on network places
      (`ui/PaneFragment.kt`, Duplicate action). S
- [x] 2026-12-16 (round 4, found while adding outcomes): answering Retry to a folder's mkdir or
      listing error re-entered the folder's first step: its own loop guard reported a "folder loop" and
      the folder was skipped (a copy arrived empty and said Done); after a listing error the folder
      was also resolved again (a conflict about the folder the job had just made). Fixed in
      `fs-jobs` `engine.rs` (`7d2c1ac`), two tests.
- [ ] Row menu / toolbar "Pane" in dual mode did not go back to one pane on a tap at the hidden
      display (not re-checked; may be a missed tap). S

- [ ] Comrade test runs: 2 `ArchiveUiTest` + 2 rust-jni `archive_abi` tests fail while `/home` is over
      98 % full (fs-archive's free-space floor); they pass on tmpfs. Not a code defect.
- [ ] Own-data guard: a hard link to a secret file placed elsewhere is not detected. S
- [ ] The picker's own write grant for OPEN_DOCUMENT results on root rows is unchanged (caller asked). review

- [x] Immich root row shares pane path `/` with Device root / Root: chevrons
      open together. S (2026-12-16: root rows open by their own id)
- [x] 2026-12-16 (round 3, `e08776a`, `aeea505`): case-only rename over SFTP on case-insensitive
      servers (listing + attrs prove target == source; posix-rename or two-step via temp); local
      case-only rename verified by reading the folder, two-step repair with way back
      (`fs_backend::caseren`). Needs phone/live proof: sticky FUSE on `/sdcard`, a case-insensitive
      SFTP server.
- [x] 2026-12-16 (round 3, `e6855d5`): SMB `FILE_ATTRIBUTE_HIDDEN` -> `StatFlags::HIDDEN` -> listing
      hides it. Live check on DDRXT4 open.
- [x] 2026-12-16 (round 3, `1583f56`): idle network sessions closed after 10 min unused
      (`Registry::get` sweeps at most once a minute; `evict_idle` replaced by `close_idle_sessions`).
      Not closed while the app makes no core call at all (no timer by design).
- [x] 2026-12-16 (round 3, `2b044c8`): `.blazer-bak-*` leftover of an interrupted SFTP fallback replace
      settled after the next successful call (restore if target missing, delete only if this process saw
      the publish succeed). A leftover from an earlier process is not touched.
- [ ] fsync per extracted file (slow, on purpose so far). S
- [x] 2026-12-16 (round 3, `5f9649a`): share discovery pages through `ERROR_MORE_DATA` + resume and
      retries an overflowing reply once with 1 MiB. Limit: smb-rs gives no pipe READ, so a Samba list
      over 1 MiB still fails (typed error, "type the share name").
- [x] A cut can survive a paste finished while the pane was stopped. S
      (2026-12-16: `releaseStalePaste` reads the Transfers outcome)
- [ ] Cut/paste alias paths compare bytes (`logic/FileClipboard.kt`). S
- [ ] Network-places minors: `provider/ProviderIo.kt:191`,
      `ui/NetSession.kt:271-287`. S
- [x] 2026-12-16 (round 3, `419df7b`): Immich Year/Month folder times = local midnight (show 00:00).
- [ ] Immich: stalled stream fails after 30 s. S
- [ ] Found in round 3: the SFTP "session vanished between ensure and clone" retry (now for every call)
      has no direct test; the idle-close test only covers the reconnect in `ensure`. S
- [ ] Found in round 3: `fs-net/tests/sftp_local_sshd.rs` (throwaway user sshd on 127.0.0.1, opt-in
      `BLAZER_LOCAL_SSHD=1`) is the offline SFTP proof harness now; worth adding to the routine test run. S
      (2026-12-16 review fix `78f64e7`: sshd dies with the test via PDEATHSIG, stale dirs removed, port retried.)
- [x] 2026-12-16 (round-3 review fixes): idle close never blocks the caller (`try_lock` + drop on a
      detached thread; smb 0.12's drop sends blocking TREE DISCONNECT/LOGOFF) `e263103`; a superseded
      backup whose target is missing is KEPT, never restored, and a target with a replace in flight is
      not settled `458cd7b`; case-rename temp is `.blazer-case-<pid>-<seq>-<original>` and is restored
      (local: next listing/case rename in the folder; SFTP: leftover settle) `84d764a`; full case folding
      `2cefb9d`; incomplete SMB share list is an error `f14ccbe`.
- [ ] Left open from the review fixes: (a) leftovers the SFTP settle KEEPS (`.blazer-bak-*` /
      `.blazer-case-*`) are only listed in memory (`SftpBackend::kept_leftovers`), not shown in the UI;
      (b) an SFTP case rename interrupted by a crash of the app itself leaves `.blazer-case-*` on the
      server with no record (name is readable; no SFTP listing restores it); (c) a shortened temp
      (original > ~225 bytes) is never restored automatically; (d) on Android another app's process is
      invisible in `/proc`, so a local recovery may treat its in-flight temp as stale (microsecond
      window; the file then sits under its original name and that rename reports an error); (e) after
      an SMB transport failure a call still holding the old client drops its clone on its own thread. S
- Accepted risks (no plan): lost truncate reply (R1), narrow local rename
  replace window.

## 5. Built, never tested on the phone

- [ ] Fonts from Lawnchair (2026-12-24 21:01, `7721ea3`), only the phone's screen can confirm (owner):
      (1) open Blazer: places (Internal storage, Termux home, comrade…) in Soviet Program, every other row, the
      second lines, path line, strip labels and toolbar title in Space Mono (one short swap from the system font
      is possible on this very first start only); (2) a ⋮ menu, a dialog (e.g. New folder) and Settings in Space
      Mono; (3) change the body font in Lawnchair's settings, come back to Blazer: it follows without a restart;
      (4) grid view tile names in Space Mono; (5) the picker from another app (e.g. a file attach) the same;
      (6) long names still ellipsize sensibly in a wide monospace font; (7) Settings → Copy debug info shows the
      "fonts (Lawnchair)" line with both roles. Not covered on purpose: photo-grid labels, text-viewer content.
- [ ] Tree layer colours, second ramp (2026-12-24 21:01, `7a7a061`; first ramp `0309f9d` rejected): places hot
      pink-red, then teal -> mint -> emerald -> deep sea-green; owner judges whether layers 1-4 are clearly apart
      and the deepest green still reads; an unreachable place = danger icon + dimmed name.
- [ ] Round 5 Settings page (2026-12-17, branch `round5-settings`), not run on the phone. Checks:
      (1) ⋮ → Settings opens in the theme's look (Glass: wallpaper behind); the picker's ⋮ has no
      Settings; (2) Date format ISO → back: rows show `2026-12-17 10:05`; Relative → "3 h ago";
      Size Decimal → `1.5 MB` where binary showed `1.4 MB`; (3) Path bar Bottom → back: both panes
      have it under the list, hairline on its top; (4) Root rows: hide Termux home + move comrade
      to the top → back: order applied, Termux gone; open a file picker (e.g. Signal attach): ALL
      rows still there in the default order; hide every row → browser shows all; (5) Strip: hide
      Share + Rename, move Delete to the top → back: applied; copy a file: Paste appears; hide
      Paste: it stays hidden with a clipboard; (6) Hidden at start = Always hidden, toggle Hidden
      on, swipe the app away and reopen → hidden files off; (7) Tap on a file = Ticks → row tap
      ticks, icon tap opens; (8) Theme / Row height from the page → back: browser rebuilt with it;
      (9) Forget per-folder sorts, Clear favourites (confirm), Recent off → no new Recent entries;
      (10) Sorter line opens the rules; Add a network place returns to the browser with the dialog;
      (11) Copy debug info → paste: no path, place name or host.
      Review fixes: (12) add place X, hide it and move it up on Settings, remove it, add place
      Y → Y is shown at the END (nothing inherited), no password asked to be reused; (13) Date
      Relative → Properties shows `16/12/2025 14:03:27`-style exact times with seconds, tap copies
      that; overwrite question shows two exact times; sorter History exact; (14) Size Decimal →
      delete confirm "Total" in kB/MB like the rows; (15) Path bar Bottom → open a file picker: its
      path bar stays on top; (16) Strip: move Delete to the top → no divider under it, the
      divider above Properties stays; hide every item but Paste with an empty clipboard → Up
      stays; (17) rotate with a Settings choice dialog open → dialog stays, no crash; (18) rows
      with Relative dates: leave the app 2+ min, come back → "min ago" counts up.

- [ ] Round 4 (2026-12-16, branch `round4-jobs`), not run on the phone: exact retry and planned size.
      (Host: rust workspace 514 pass, rust-jni 91 pass, gradle `:app:testDevDebugUnitTest` 435 run /
      0 fail / 1 skipped, `:app:assembleSystemRelease` OK; not installed.)
      Steps (failure source = a FIFO, which the engine refuses to copy): (1) root shell:
      `mkdir -p /data/local/tmp/r4/src/dir && cd $_ && echo a > a.txt && echo b > b.txt && mkfifo pipe`
      and `mkdir -p /sdcard/blazer-test/r4/dst/dir && echo mine > /sdcard/blazer-test/r4/dst/dir/own.txt`;
      in Blazer open `/data/local/tmp/r4/src` through the Root row, copy `dir` to
      `/sdcard/blazer-test/r4/dst`, answer "Keep both" + Apply to all, Skip the "special files" error ->
      the dialog lists only `dir/pipe` "to …/dst"; root shell `rm pipe && echo p > pipe` (same folder);
      tap Retry these -> `dst/dir (1)/pipe` appears, `dst/dir/` still holds only `own.txt`, no conflict
      question; (2) same with Merge: retry asks nothing for the folder;
      (3) search hits `A/x.jpg` + `B/x.jpg` copied with Keep both, one failing -> only that one retried,
      to `x (1).jpg`; (4) a Move of a folder with a failing child, retry -> the rest moves into the
      recorded folder, the source folder is gone; (5) copy confirm on a big folder (DCIM) shows
      "Counting…" then "N files in M folders, X" or "More than 50,000 items…"; one file says
      "1 item selected"; Cancel stops the count (no CPU after); (6) a "Retry" answer on a folder listing
      error now lists again (was: the folder was skipped as a "loop").
- [ ] Round-4 review fixes (2026-12-16, branch `round4-jobs`), not run on the phone. Host: rust
      workspace 524 pass / 0 fail, rust-jni 90 pass / 2 fail (`archive_abi` extract, pre-existing:
      fails the same at `c2a7448`), gradle `:app:testDevDebugUnitTest` 445 run / 2 fail (`ArchiveUiTest`
      extract, same pre-existing cause) / 1 skipped. Steps: (7) DATA-LOSS case: `mkdir -p
      /sdcard/blazer-test/r4b/src/dir/locked /sdcard/blazer-test/r4b/dst/dir`, `echo SRC-A >
      src/dir/a.txt`, `echo X > src/dir/locked/x`, `echo SRC-B > src/b.txt`, `echo USER-A >
      dst/dir/a.txt`, `echo USER-B > dst/b.txt`; root shell `chmod 000 src/dir/locked` (on /sdcard
      use a root path under /data/local/tmp instead if FUSE ignores the mode); Move `dir` + `b.txt`
      to `dst`: Merge `dir`, Skip (just this one) `a.txt`, Replace all on `b.txt`, Skip the locked
      error; `chmod 755` locked; Retry these -> list shows only `dir/locked/` + "1 skipped by you";
      after it: `dst/dir/a.txt` still USER-A, `src/dir/a.txt` still there, `dst/dir/locked/x` = X,
      `src/dir/locked` gone. (8) Only skips: same without the locked folder -> no retry dialog.
      (9) Duplicate a file and a folder on an SFTP place -> `x (1)` / `sub (1)`, no conflict question.
      (10) Copy confirm while an SFTP place hangs (pull the network): "Counting…" ends at 2 s; open
      the confirm 4 times -> "Size unknown". (11) Cancel a copy from a hung SFTP place: the job
      ends at once. (12) A move retry of a root source asks the same root dialogs as the first move.

- [ ] Photo grid: video tiles, long-press preview, "Files…" hand-over, away
      from the tailnet; PICK_IMAGES end to end from Cromite.
- [ ] Immich: provider create+write upload (not write-gated until proven),
      search through a real picker, thumbnails for another app, Add to album
      dialog, People / Timeline months.
- [ ] Trash: 30-day expiry, Empty trash on the volume trash.
- [ ] Sorter: start after reboot with an active rule, 6 h catch-up, Copy rules
      on arrival, arrivals in subfolders.
- [ ] Find shares with a typed password on a new place.
- [ ] Round 1 (2026-12-16), still not run on the phone: Open on a Root (uid 0) row file and on an SMB
      file; Share of several files; picker single GET_CONTENT returning its one file to a real caller.
      (PASS 12-16 19:55: Termux-home Open read-only, SFTP Open, APK tap -> installer chooser read-only,
      "Open as archive" on an APK, scrollbar drag, Select by pattern, Invert, picker "All" refused.)
- [ ] Round 3 (2026-12-16), not run on the phone: retry dialog (new folder retried, Keep-both folder
      listed "not retried"); picker never adds to Recent; checksum on a symlink/FIFO refused and stopped
      on destroy; EXIF + GPS tap-to-copy; favourites Move up/down/Remove and a greyed entry of a removed
      place; Show in other pane on a FILE (highlight); cut cleared after a background paste; SFTP append
      (`wa`) through the provider; SMB hidden flag and share list on DDRXT4; idle close + reconnect after
      11 min; Immich year/month folder times (dual pane cut the text off); SMB append write test (then
      lift the refusal in `rust-jni/src/doc.rs` + `DocumentOps.appendProblem`).
      (PASS 12-16 20:45: Add to favourites + open scrolls to the real folder, case-only rename on
      /sdcard, Properties SHA-256 == `sha256sum`, range tick + review list untick, Recent list,
      "Select in <folder>" title, Show in other pane on a folder, Immich row expands alone.)
- [ ] Round 4 (2026-12-16, branch `round4-browser`), not run on the phone: Recent -> Device root /
      Root (uid 0) / Immich `/` / Termux home / place top opens and scrolls to that root row; labels
      ("Internal storage" for /sdcard, second line "Root (uid 0) · /"); Recent does not re-add the
      hidden pane after refresh / job end / restart; Root (uid 0)'s own `/` now lists through the
      daemon (was kind 0); Duplicate on a file + a folder (local, root, SFTP, SMB); sort per folder
      (remember, clear, survives restart); folder counts while fast-scrolling a big folder;
      batch rename (counter, RegEx, red collision, Stop, partial-failure report).
- [ ] Round 4 review fixes (2026-12-16, `round4-browser`), not run on the phone: batch rename
      RegEx `(a|aa)+$` on a 30-`a` name answers at once and listings keep working (Rust `regex`,
      `rust-jni/src/batch_rename.rs`); `$1` / `${1}x` / `${name}` / `$$`; a 256-byte name is red;
      SMB place: `a:b` amber, not blocking; search-hit batch shows the "not listed" note;
      folder counts: a 10,001-entry folder says "10,000+ items", counts while fast-scrolling
      `/sdcard/DCIM`, Root (uid 0) counts only after the daemon is up (never a su prompt);
      Duplicate is gone from the row menu on SFTP/SMB/Immich and still there locally.
- [ ] Round 2 (2026-12-16), not run on the phone: Advanced fields other than folder exclude (patterns,
      RegEx switch refusal, size, max age, hidden, several sources, mirror); Duplicate / Undo delete;
      Import (incl. refused rules); min-age wake-up on arrival; journal prune; two-source Delete rule with
      an SD card (per-volume trash); folder chooser on a huge folder.
- [ ] Archives: Extract to other pane, Compress (zip / tar.zst / password zip),
      password flows (`locked.zip`, `hidden.7z`), 7z and tar.gz browse.

## 6. Housekeeping

- [x] `main` fast-forwarded to the ROM commit line (2026-12-16, local only).
- [x] `main` pushed, merged branches deleted (local + GitHub, default branch = main), 2026-12-16.
- [ ] Stale docs: `android/README.md` (:105, :137, :176-178, :187),
      `~/homelab/docs-consolidated/80-pixel-apps.md` "Blazer Files",
      `70-crdroid-rom.md` (:185, :203), manifest comment
      `android/app/src/system/AndroidManifest.xml:76-81`.
- [ ] comrade `/home` is 99 % full (19 GB free, 2026-12-16): fs-archive's
      extract floor (2 % of the volume) makes `ArchiveUiTest`
      `packBrowseTreeCopyOutAndExtract` and
      `encryptedZipExtractFailsWithPasswordRequiredThenWorks` fail with
      NoSpace (code 11) on the host. Not a code defect.
- [ ] Test leftovers: `dev.blazer.probe` on the phone (unverified),
      `/sdcard/blazer-test/`, Immich album `blazer-test`, 10 APK copies in
      `~/tmp_flash/blazer-files` (209 MB).

## 7. Open questions for the owner

1. ACTION_PICK image/video: tap "Always -> Files" once in the chooser?
2. (answered 12-16: yes) `immich-ml-baremetal.service` restarted 12-16; it had been inactive since 12-08 01:15.
3. Retire MiXplorer from the ROM (SPEC milestone 4)?
4. Prove Immich provider uploads (needs a small probe app)?
5. (answered 12-16: no to both.)

## 2026-12-25 20:45 — network copies to comrade: slow + times out (owner report, measured live)
- [x] **Slow (measured):** (DONE 2026-12-25 22:13, `edd6bc6`: the fast path, see the 21:10 entry; measured 63 MB/s
      direct.) A phone -> comrade copy ran at 3.5-14 MB/s on a 1,200 Mbit/s Wi-Fi link. The place `comrade`
      is reached over Tailscale even at home; the Tailscale app on the phone sat at ~88 % of a core during the copy
      (software encryption), and SFTP encrypts the same bytes again. Comrade's side is answered by Tailscale's own SSH
      server (`RunSSH: true`), not by sshd. Owner 12-25: "we explicitly said we'd be copying what KDE did to be fast".
      That decision is NOT written down anywhere in this repo (searched STATE / MISSING / SPEC / study); what exists is
      pipelined SFTP writes. Missing: the direct path on the home network (no Tailscale in between).
- [x] **"SFTP operation timed out (errno 0)" on a big file:** (FIXED 2026-12-25 22:13, `edd6bc6`. Reproduced on BOTH
      paths with the old code: throwaway OpenSSH 1023 MiB "channel closed"; phone -> comrade over Tailscale SSH 1025 MiB
      "SFTP operation timed out", file left at 1,073,479,614 B. Cause: russh 0.52 dies on a key renewal mid-channel;
      with ChaCha20 (russh's first choice) OpenSSH and Tailscale's Go server both renew after 1 GiB. Fix: AES-GCM first
      (servers renew after 64 GiB), own limits 48 GiB, a session that carried 16 GiB is replaced between files. Proven:
      1,200 MiB through both paths with the new code (Tailscale SSH 13.2 MB/s). NOT fixed: the russh bug itself; a single
      file over ~32 GiB on one session would still meet a renewal.) the temp file stopped at 0.9995 GiB and never moved again;
      russh 0.52 renews the keys after 1 GiB written (`Limits` default, not changed in `fs-net/src/sftp.rs`), then the
      30 s operation timeout fires. One case, not reproduced yet. Reproduce against the real path (Tailscale SSH) AND
      the throwaway sshd.
- [x] Transfers leave nothing in logcat (no speed, retry, timeout line): add a log line per transfer. (DONE 12-25,
      `edd6bc6`: logcat tag `blazer-fast`, one line per file of 1 MiB or more: route direct / tailscale / stream,
      bytes, secs, MB/s, result; plus one line when the fast path is not taken and why. No retry line yet.)
- **Correction 20:55 (owner):** the model to copy is **KDE Connect**, and it is NOT tied to the home network: he used it
  over Tailscale for ages and it filled any link. So Tailscale is not the limit; our way of sending is. KDE Connect
  (source: `~/builds/android/kdeconnect-android`, `backends/lan/LanLink.java` `sendPayload`): one own TCP connection
  per file, TLS, the bytes streamed straight through, no per-chunk request / answer. Ours: SFTP WRITE requests that each
  need an answer, inside an SSH channel with its own window, answered by Tailscale's SSH server. Not measured yet:
  a plain stream phone -> comrade over Tailscale (the ceiling) against SFTP to the real sshd.
- **Measured 2026-12-25 20:50, plain stream phone -> comrade, 600 MB (`dd | nc`, nothing of ours in it):**
  over Tailscale 12.1 and 12.0 MB/s (two runs, flat); straight to comrade's home-network address: 64.2 MB/s.
  Wi-Fi link 1,200 Mbit/s, comrade's cable 1,000 Mbit/s full duplex. Tailscale ping phone -> comrade went from 2-4 ms
  to 35-50 ms while the stream ran (owner's screenshot, "Direct connection"). So today the Tailscale route itself caps
  at ~12 MB/s and Blazer's 4-14 MB/s sits at that cap; why Tailscale caps there is NOT found (phone app at ~88 % of a
  core is the one lead). Lever with a measured gain: reach comrade by its home address when at home (5x).

## 2026-12-25 21:10 — FAST TRANSFER: the design the owner set (his words, this time written down)
- [x] **One Rust module, the same code on both ends** (phone: inside Blazer Files; comrade: a small service + a Dolphin
      add-on). (TRANSFER PART BUILT 2026-12-25 22:13, `edd6bc6`, crate `rust/crates/fs-fast`, comrade unit
      `blazer-fastd.socket`; see STATE.md top. Dolphin add-on NOT built: later step.) NOT a KDE Connect add-on, NOT an official KDE plugin, no KDE Connect daemon involved.
- **Plumbing is taken from KDE Connect, the lines that make sense, on each side from that side's source** (phone:
  `~/builds/android/kdeconnect-android`, `backends/lan/LanLink.java` + `LanLinkProvider.java` + `SslHelper`;
  desktop: kdeconnect-kde, not fetched yet; both GPL, Blazer Files is GPL-3: keep their notices on taken code).
  "So we have a reliable and easy to use code base."
- **The greeting: only as much of KDE's as we implement.** No compatibility with real KDE Connect devices needed.
- **Sequence (owner + KDE's `sendPayload`):** knock over Tailscale (that proves who asks) -> the sender opens a door on a
  free port for ~10 s and names the port -> the other side connects straight (home network) -> both switch that
  connection to encrypted (keys agreed in the knock; never plain: owner "I want to keep it secure") -> bytes streamed
  through -> door closes. Not reachable directly (away from home) = the data goes over Tailscale as today.
- **For everything:** Blazer Files <-> comrade any folder, both directions, and Dolphin on comrade sees the phone
  through the same path.
- Why: measured 12 MB/s over Tailscale against 64 MB/s direct (entry above); SFTP stall at 1 GiB.
- Proof before install: 3 GiB file each way byte-identical, a wrong key refused, door closed afterwards.
- State: DESIGN ONLY, nothing built, no go for the build yet.
- **Built 2026-12-25 22:13 (build `edd6bc6`, installed 22:12:52, md5 `9290609d`).** Decisions taken on the way
  (owner may want them different): knock port 1765 (after KDE's 1714-1764); the door accepts until the first peer that
  passes TLS + secret (wrong ones refused + logged, at most 8) or 10 s, then closes; certificates are made fresh per
  file, not stored; any Tailscale peer's knock is answered (as Tailscale SSH does for the same peers); a send starts at
  offset 0 (fetch honours an offset); a per-file refusal (exists, not found) -> SFTP for that file, no listener -> SFTP for
  60 s. Proof: 3 GiB each way byte-identical (sha256), phone -> comrade 63.1 MB/s direct / 12.1 MB/s Tailscale, comrade ->
  phone 59.6 / 20.1 MB/s; wrong secret, wrong certificate, missing secret refused; door closed after its one connection
  and after its time; cancelled send leaves no temp file (tests in `fs-fast/tests/fast_local.rs`, engine path in
  `fs-net/tests/sftp_local_sshd.rs`). NOT proven: a copy started from the app's UI (owner's next copy; logcat
  `blazer-fast` will show the route).
- [ ] **Owner check:** copy a big file to / from comrade in Blazer; `adb logcat -s blazer-fast` should show
      `route=direct` at home and ~60 MB/s.

## 2026-12-25 21:40 — owner's fuller design: the engine comes to comrade, with a terminal face AND the Dolphin plugin
(extends the 21:10 entry; the 21:10 transfer sequence stays as written)
- **The whole Rust engine runs on comrade** ("the brain"): answers the phone's knock (fast transfer), and brings the
  sorter and the rest with it. Later ideas of his for it: background duplicate scan, embedding for quick search.
  Anything that moves / deletes on its own starts as "show me what you would do"; duplicates are reported, not deleted.
- **Terminal face** on that engine, usable over SSH and in Termux on the phone. Owner: it needs a NICE UI: fonts,
  layouts, touch handling for Termux (pinch / zoom works in Termux, also in Midnight Commander). Only the Android
  plumbing (picker for other apps) falls away. A terminal that cannot show something = take another terminal or patch
  it (our Termux fork already shows images); never a reason to drop a feature.
- **Dolphin plugin STAYS:** "Dolphin is what we use most of the time". It is a connection plugin onto the same engine.
- Not a second file manager next to Dolphin: Dolphin and the terminal face are faces, the engine is one.
- Existing parts to reuse, not rebuild: sorter (fs-sort + SorterUi), duplicate report of 2026-12-23
  (`~/.local/state/disk-dupes/20261223/REPORT.md`), the parked search index (embed-gemma, off since 12-12).
- State: DESIGN ONLY. Engine today: 9 crates, ~40k lines, no command or terminal front yet.
- Pictures in the terminal face (owner 21:45): our Termux fork has **OSC 1337 inline images and sixel**. So grid
  thumbnails and the picture viewer are in scope for the terminal face, not "partly".
- Correction (owner 21:47): the picture protocols in our Termux fork are **sixel and kitty**. Build the terminal
  face's pictures on those two (check the fork for OSC 1337 before relying on it).
- Final word (owner 21:49): our Termux fork has ALL THREE: **sixel, kitty (with animations) and OSC 1337**. Terminal
  face: kitty first (placement without redraw, animated GIF / WebP), then sixel, then OSC 1337.
- **Building blocks for the terminal face (owner 21:55):** `~/homelab/selecta` (source of `~/bin/selecta`, Rust, ~2,070
  lines, June 2026): ratatui 0.30 + crossterm 0.28, `ratatui-image` 11 (pictures: picks kitty / sixel / iTerm2 by
  itself), inotify (live refresh), fuzzy-matcher; reusable files: `src/ui/file_picker.rs` (362), `list_pane.rs` (200),
  `detail_pane.rs` (100), `arg_form.rs` (299), `bottom_bar.rs`, `theme.rs`. Sibling `~/homelab/ops-tui` (same stack).
  The earlier, dropped terminal-file-manager tweak he remembers: NOT found by name yet (yazi lives in the Termux fork).
- **Why selecta feels clunky (do not repeat in the terminal face):** keyboard only (no mouse / touch capture); input
  polled every 100 ms; thumbnails generated inside the draw call; one flat list, no tree / panes.
- **Termux mc picture preview (owner 22:00; `docs-consolidated/50-android-builds.md` "mc (Midnight Commander)",
  folder `~/builds/android/termux_build/mc/`):** Quick View shows pictures as ASCII, rendered INSIDE mc's own layout
  (`mcview_hook()` -> `~/bin/ascii-art.py --stdout`). Lesson kept there: never let a child process paint over the
  screen (the old overlay raced the redraw and sprayed text). Reuse: `ascii-art.py` as the fallback for terminals
  without pictures. Same section confirms the fork: sixel + OSC 1337 + kitty graphics (`TerminalKitty.java`).
- **`~/bin/ascii-art.py` is a proper renderer, not a crude fallback (owner 22:05):** 70-step character ramp
  ("detailed"), every character in the picture's true colour (24-bit), contrast + gamma, Floyd-Steinberg dithering to
  vary the glyphs, own character-set files, crisp PNG export in Space Mono. For the terminal face: port the method
  into the Rust code (the core is ~70 lines: `image_to_ascii`), offer it as a VIEW MODE of its own (his look), on
  comrade also at high resolution, and keep it as the no-pictures fallback.
- Character view mode, from the owner's sample sheet (a picture in `~/drop`, 22:10): the method
  reads at every density (coarse ~150 characters across = stylised, fine = near a photo, also for real photos).
  So: **density is a control** (pinch / key), default fine on comrade's big window, coarser on the phone.
