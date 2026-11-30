# 02 — twig UI inventory (for a rebuild on a Rust core)

Studied 2026-11-27, read-only, from `/home/comrade/builds/android/filemanagers/twig`
(README states v1.18.2 / versionCode 323, minSdk 24, targetSdk 34, compileSdk 36, GPL-3.0).
All paths below are relative to that repo. `ui/` = `app/src/main/kotlin/com/twig/app/ui/`,
`app/` (Kotlin) = `app/src/main/kotlin/com/twig/app/`, `res/` = `app/src/main/res/`.
**[inferred]** marks what I concluded without a direct read.

Size note: the "113k lines" are 68,174 lines of main Kotlin (`app/src/main/kotlin`) plus
44,499 lines of tests (`app/src/test`). The UI package `ui/` alone is 192 files / 51,366 lines.

---

## 1. UI technology

- **Plain Views + XML, no Compose, no Material Components library.** AGENTS.md: "plain Kotlin +
  XML Views, no Material library". Dependencies (`app/build.gradle.kts` ~l.239-287): appcompat,
  recyclerview, viewpager2 (declared, but panes no longer use it — see `docs/engineering/panes.md`
  "ViewPager2 was dropped"), constraintlayout, fragment-ktx, lifecycle-viewmodel, coroutines,
  androidsvg, termux terminal-view, media3. `viewBinding = true` (l.172-173). Dialogs are
  AppCompat `AlertDialog`s; some screens are built in code with no layout file (`SettingsActivity`).
- **Navigation structure:** no Navigation component. One main Activity with two resident pane
  Fragments; everything else is a separate Activity started by intent or an `AlertDialog` /
  `DialogFragment`. In-place screens (properties cards, search results, treemap) are rows or views
  *inside* the pane, not new screens.
- **Activities** (`app/src/main/AndroidManifest.xml`):
  | Class | What it is |
  |---|---|
  | `app/MainActivity.kt` (1,443) | Dual-pane browser host; toolbar, strip, clip bar, destination bar |
  | `ui/PaneFragment.kt` (3,504) | One pane (Fragment, two resident instances): path bar + tree RecyclerView + treemap |
  | `ui/PickerActivity.kt` (404) | `GET_CONTENT` picker + internal file/dir/path pickers |
  | `ui/ShareTargetActivity.kt` (330) | `SEND`/`SEND_MULTIPLE` "copy to…" destination picker |
  | `ui/ViewIntentActivity.kt` (61) | Headless `VIEW` relay to the right viewer / archive mount |
  | `ui/SettingsActivity.kt` (864) | Hand-built settings page (views made in code) |
  | `ui/TextViewerActivity`, `HexViewerActivity`, `PdfViewerActivity`, `ImageViewerActivity` | Viewers |
  | `ui/MediaPlayerActivity`, `MusicPlayerActivity`, `PlaylistActivity` | Video / music / playlist |
  | `ui/CompareActivity`, `DiffActivity`, `HexCompareActivity`, `ImageCompareActivity` | Directory/text/hex/image compare |
  | `ui/GitActivity`, `TerminalActivity`, `WebsiteActivity` | Git viewer, terminal, website bookmarks |
  | `ui/WebsiteLinkActivity`, `WebSearchActivity`, `OpenShortcutActivity`, `CreateShortcutActivity`, `CreateCommandShortcutActivity`, `LauncherShortcutActivity`, `RunCommandActivity` | Relays / launcher shortcuts |
  Services: `TransferService` (foreground, copy/move/delete/compress), `MusicService`,
  `TerminalService`, `CmdService`, `WebsiteBackgroundService`, `share/ShareService` (Wi-Fi share).
  Provider: `app/StreamProvider.kt` (`${applicationId}.stream`, not exported, grant-only).
- **Theming** (`res/values/themes.xml`, `res/values-night/themes.xml`, `res/values/attrs.xml`,
  `res/values{,-night}/colors.xml`, `app/AppTheme.kt`, `app/TwigActivity.kt`):
  - `Theme.Twig` extends `Theme.AppCompat.DayNight.NoActionBar`. **Not Material 3, no dynamic
    colour.** Brand green `primary #2E7D32`, `accent #66BB6A`.
  - Custom theme attrs (`attrs.xml`): `twigBg, twigSurface, twigBar, twigToolbar,
    twigPrimaryDark, twigDivider, twigPathBarActive, twigPathBar, twigPdfBackdrop`; layouts use
    `?attr/twig*`. Colour selectors in `res/color/` wrap those attrs (e.g. `color/bg.xml`,
    `color/path_bar_active.xml`).
  - Light/dark: AppCompat DayNight + `values-night/colors.xml` overrides (bg `#FAFAFA`/`#121212`,
    surface `#FFFFFF`/`#1E1E1E`, bar `#ECECEC`/`#262626`, toolbar green/`#1C1C1C`, selected
    `#C8E6C9`/`#1B3A1E`, text `#212121`/`#E6E6E6`, secondary `#757575`/`#9E9E9E`, row_meta
    `#4E4E4E`/`#C6C6C6`). Extra modes: OLED (`Theme.Twig.Oled`, all surfaces `#000`) and
    System+OLED (`Theme.Twig.SystemOled`, which maps to Oled only under `values-night`). Choice is
    `Prefs.themeMode`; `AppTheme.apply()` sets the full theme before `super.onCreate` in
    `TwigActivity` (every screen extends it). Translucent variants exist for headless relays.
  - Status bar = `?attr/twigToolbar`; nav bar is tinted to match the bottom-most surface
    (`ui/NavBarTint.kt`), deliberately *not* edge-to-edge (`docs/engineering/ui-and-settings.md`
    "Navigation bar tint"). **[inferred]** If we target SDK 35+, Android 16 forces edge-to-edge, so
    this approach cannot be copied; we must handle insets ourselves.
  - **Density:** not dp-bucket based; three user tiers, `Prefs.density` (row height, default 1)
    and `Prefs.textSize` (independent, defaults to follow density). Values in
    `ui/FileAdapter.kt` l.97-101, l.1640: row height 36/44/54 dp, icon 22/26/30 dp, thumbnail
    40/48/56 dp, name 12.5/14/15.5 sp, meta 10/11/12 sp. Layout-affecting prefs feed
    `Prefs.uiSignature` (`app/Prefs.kt` l.669); `MainActivity.onResume` recreates when it changes.
  - Icons: 158 hand-made vector drawables in `res/drawable/` (white fill, tinted via
    `android:tint`; see the warning comment in `FileAdapter.bindFile` about never calling
    `setImageTintList(null)`).

---

## 2. Screen by screen

### 2.1 Main browser — panes, strip, toolbar

Files: `res/layout/activity_main.xml`, `res/layout/view_panes.xml`, `res/layout/action_strip.xml`,
`res/layout/fragment_pane.xml`; `app/MainActivity.kt`, `ui/PaneLayout.kt`, `ui/PaneSwitch.kt`,
`ui/StripGrid.kt`, `app/StripItems.kt`, `ui/StripItemsDialog.kt`.

- `activity_main.xml` (vertical): `Toolbar` (actionBarSize, `?attr/twigToolbar`, title "Twig") →
  `view_panes` (weight 1) → `copy_destination_bar` (56 dp, hidden) → `clip_bar` (two rows, hidden).
- `view_panes.xml` is a custom `PaneLayout` ViewGroup with five children: `strip_left`, `pane_a`,
  `strip_mid`, `pane_b`, `strip_right`. Each strip is an `action_strip` include, **52 dp per
  column** (`MainActivity.STRIP_COL_DP = 52`).
- **The action strip is a vertical column of icon+9 sp label buttons beside the panes**
  (X-plore style), not a bottom bar or a top action mode. `action_strip.xml`: optional pinned top
  `StripGrid as_top` (Terminal / Panes / Music / Menu, shown when the title bar is hidden), a 1 dp
  divider, then a `ScrollView` with `StripGrid as_grid`: Up, Sort, Refresh, New, Copy, Duplicate,
  Move, Compress, Rename, Delete, Properties, Compare, Usage(treemap), Search, Recent, Share(Wi-Fi),
  Exit. Order/visibility user-configurable (`StripItems.all`; Duplicate/Properties/Exit hidden by
  default) through `StripItemsDialog` (drag handles). Item styles `StripItem/StripIcon/StripLabel`
  in `themes.xml` (20 dp icon, 7 dp vertical padding, 9 sp label).
- **Portrait (default = single pane):** toolbar visible with Terminal, Music, pane-switch arrow
  (`PaneSwitch`, `ic_pane_to_right/left`) and overflow (`res/menu/main.xml`). `PaneLayout` lays out
  one horizontal *track*: `pane_a` | `strip_right` (1 column, 52 dp) | `pane_b`; switching panes
  scrolls the track by one pane width (160 ms `DecelerateInterpolator`, `PaneLayout.showPane`), so
  the strip appears on the right of pane A and on the left of pane B without being duplicated.
  Pane width = screen − 52 dp.
- **Landscape (default = dual pane):** toolbar hidden (`MainActivity.applyLayoutMode`); `pane_a` |
  `strip_mid` | `pane_b`; strip becomes **2 columns (104 dp)** and gets the pinned top block;
  panes are `(w − strip)/2`. `Prefs.paneLayout` = follow orientation (0) / always single (1) /
  always dual (2) (`app/Prefs.kt` l.558-574). Other layout prefs: hide toolbar in portrait, toolbar
  at bottom (`ui/ToolbarPlacement.kt`), hide path bar in single pane, path bar at bottom.
- **Active pane indication:** the pane's path bar background switches between
  `path_bar_active` and `path_bar` and alpha 1.0 vs 0.5 (`PaneFragment.setActive`). Copy/Move/
  Compare strip icons are mirrored (`scaleX = ±1`) to point toward the other pane
  (`MainActivity.applyStripState`). In dual mode, any touch in a pane activates it
  (`onPaneTouched`).
- **Current directory highlight:** `ui/CurrentDirFrame.kt` (ItemDecoration) draws a 1.5 dp accent
  rectangle around the current node row plus its direct children. Row selected state is
  `res/drawable/row_bg.xml` (`state_activated` = `@color/selected`; focused = 2 dp border).
- **Clipboard bar** (`clip_bar`): global `ui/FileClipboard.kt` contents ("n items"), clear ×,
  destination = active pane's current dir, "Move" checkbox, green Paste pill
  (`drawable/clip_paste_bg`). Rendered by `MainActivity.renderClipBar`.
- **Destination bar** (`copy_destination_bar`): shown while choosing a copy/move/compress target in
  the other pane: label + path + Cancel + "Use this folder" (`MainActivity.renderDestination` /
  `finishDestination`).

### 2.2 The pane: path bar + one tree for all sources

Files: `res/layout/fragment_pane.xml`; `ui/PaneFragment.kt`, `ui/PaneViewModel.kt` (4,016),
`ui/FileAdapter.kt` (1,660), `ui/TreeKeys.kt`, `ui/TreeIndentation.kt`, `ui/AutoFitGrid.kt`.

- `fragment_pane.xml`: `path_bar` (30 dp) → `FrameLayout` holding `RecyclerView list`,
  `tv_empty`, `TreemapView map` (+ reset-zoom button, status text).
- **There is no drawer and no separate "enter directory" screen.** The pane *is* the source tree:
  one RecyclerView with a `GridLayoutManager` whose rows are a flattened tree. Directories expand
  and collapse in place (accordion by default: expanding one branch folds siblings unless
  `Prefs.allowMultipleExpandedNodes`; tapping the row *icon* pins a branch open — `keptOpen`, drawn
  with `ic_kept_open`). `PaneViewModel.currentDir` = last tapped directory = target for New/Paste.
- **Root order** (`PaneViewModel.rebuild`, l.3513; `app/RootItems.kt`): configurable list
  `fav` (Favourites), `internal` (one row per user storage root, label "Internal storage" + capacity),
  `root` (/), `removable` (one row per mounted SD/USB volume, direct, no group), `private`
  (app-private space), `lan` (SMB), `nfs`, `ftp`, `sftp`, `dav` (WebDAV), `s3`, `media`
  (Jellyfin/Emby), `saf` (granted document trees), `websites`, `apps` (installed apps as files).
  Fixed extras: an externally opened archive pinned at the very top (`externalMount`, key prefix
  `x:`), "Saved comparisons" group after the first root, Recycle bin after root 5 when enabled.
  Per-pane visibility + shared order via `ui/RootItemsDialog.kt` (`dialog_root_items.xml`,
  `item_root_visibility.xml`).
- **How each source appears** (`PaneViewModel.addGroup`, l.3782-3860):
  - Local storage / volumes / `/` / private / apps: top-level `FileNode` with `label` + `capacity`.
  - Network: `GroupNode` (e.g. "LAN") → one `ServerNode` per saved connection (expanding it
    connects; spinner while `connecting`; `info` e.g. SMB version + capacity) → its directory tree
    → trailing `ActionNode` "Add SMB server…" (and "Scan for Twig shares" under WebDAV). Add/edit
    dialogs: `dialog_smb.xml`, `dialog_ftp.xml`, `dialog_sftp.xml`, `dialog_webdav.xml`,
    `dialog_s3.xml`, `dialog_jellyfin.xml` (`app/Connections.kt`, `app/ConnectionStore.kt`).
  - Archives: ordinary file rows with `expandable = true`; expanding mounts them in place (zip/7z/
    tar/gz/xz/bz2/zst/rar; APKs only via "Open as archive"). Password / "needs download first"
    prompts via `State.passwordFor` / `State.confirmMaterialize`.
  - SAF trees: under the "Document trees" group, named after the provider app
    (`PaneViewModel.safRoots`), + "Add document tree…" action (OPEN_DOCUMENT_TREE).
  - Favourites: `FavoriteNode`s (local, connection or restic location) that expand to the target
    directory's children, reorderable by long-pressing the heading (drag handles,
    `ItemTouchHelper` in `PaneFragment.onViewCreated` l.320-342).
  - Also: `ResticNode`, git virtual roots ("Git (branch)"), SQLite db/table nodes, `WebsiteNode`,
    `CompareNode` — all twig-specific (§5).
- **Node types** (sealed `PaneViewModel.Node`, l.100-253): `FileNode`, `GroupNode`, `ServerNode`,
  `WebsiteNode`, `ActionNode`, `FavoriteNode`, `CompareNode`, `InfoNode` (properties card row),
  `SearchNode` (virtual "Search results (N)" folder), `ResticNode`; plus SQLite nodes in
  `app/sqlite/`. Every node has `key` (DiffUtil identity; files are `f:<scheme>:<path>`,
  `TreeKeys.fileKey`) and `depth`. Pane `State` = rows, currentDir, currentKey, error, one-shot
  prompts, restoring/scrollKey.
- Indentation: `2 dp + depth × 14 dp` (`FileAdapter.applyIndentation`); `TreeIndentation` shifts
  the whole tree left by the shallowest visible depth (250 ms transition, `Prefs.autoTreeIndent`).
- Live refresh: expanded local dirs watched with `FileObserver` (`PaneFragment.syncObservers`
  l.601); every expansion shows cached children immediately then re-lists quietly
  (`relistQuietly`); resume re-lists the current dir.

### 2.3 Path bar / breadcrumbs

`fragment_pane.xml` `path_bar`: 14 dp source icon (`iv_path_icon`) + `tv_path` (12 sp white,
ellipsize start; compact label like `smb://server/path`, `Format.pathLabel` /
`app/LocationFormat.kt`) **or** `path_scroll` HorizontalScrollView with `path_segments` (square
buttons filling bar height, no slash separators, only selected segment highlighted) + right-side
`tv_selection_count` (count + accent check icon). Driven by `PaneFragment.setPathText` /
`renderPathSegments` and `PaneViewModel.pathSegments` / `selectPathSegment` (l.1181 `PathSegment`).
Tap bar or icon = toggle compact/segments; tap segment = select that dir (direct children only,
child dirs collapsed); long-press or double-tap = edit path (`editCurrentPath`, `ui/GotoTarget.kt`);
tap count = selection review dialog (`showCheckedItems`).

### 2.4 Rows: list and grid

`res/layout/item_file.xml` (list row) and `res/layout/item_thumb_cell.xml` (grid cell);
`FileAdapter.VH.bind*`, `FileAdapter.CellVH`, `ui/MetadataRow.kt`, `ui/FileIcons.kt`,
`ui/ThumbnailImageView.kt`, `ui/UsageBarView.kt`, `ui/RowDivider.kt`, `app/Format.kt`.

- **List row** (FrameLayout, `row_bg`): `UsageBarView` underlay (treemap size fraction) →
  horizontal `row_content`: `indicator` 16 dp chevron (right/down; hidden for confirmed-empty dirs)
  → `icon` 26 dp (type icon, folder badge icons for Download/DCIM/Music/…, app icon for package
  dirs, or a thumbnail that grows the icon cell to 40/48/56 dp; posters keep 2:3) → `infoBox`:
  name 13 sp (wraps, no ellipsis) + optional `appVersion`; optional `sub` (symlink target / package
  name, 10 sp, ellipsize middle); `MetadataRow`: [folder counts: two 38 dp slots "📁n 📄n" with
  `ic_count_folder/file`, `999+` cap] [permissions, monospace, octal with shield icon or symbolic]
  [`meta` = size (row_meta colour) + two spaces + date (secondary at idle alpha); dirs show date
  only; roots show "free / total"] → `progress` spinner 22 dp while loading → `check` 36 dp
  selection box (`ic_sel_check` on `selection_button_bg`; hidden on roots). Plus `info_toggle`:
  an **invisible 36 dp button pinned at the pane's left edge** (properties toggle, ripple only).
- **Grid cell:** square thumb box (default 96 dp in XML; resized to the computed cell edge
  `adapter.cellPx`) with `info_toggle` top-left 32 dp and `cell_check` top-right 30 dp; name below
  11 sp max 2 lines (optional, `Prefs.thumbsGridNames`); link target line.
- Grid behaviour (`docs/engineering/panes.md` "Grid view"; `ui/AutoFitGrid.kt`): same RecyclerView;
  `AutoFitGrid` picks `columns = paneWidth / cellDp`, clamped 2..8; cell target 64/80/96 dp
  (`Prefs.gridCellDp`). Directories, archives and all non-file rows take a full span; files become
  cells. Grid mode 0 off / 1 media files only / 2 all files (`Prefs.thumbsGrid`). With thumbnails
  or grid on, sort groups: dirs → (archives, grid-all only) → thumbnailable → rest
  (`ui/SortRules.kt`).
- Selection repaint uses a payload (`PAYLOAD_SELECTION`) to avoid flicker
  (`docs/lessons/tree-and-adapter.md` "Ticking a checkbox made the whole list flicker").

### 2.5 Selection mode

There is **no separate selection mode or contextual action bar.** Checkboxes are always visible
on every row; the vertical strip is the action bar at all times; actions use "checked items, else
the highlighted item" (`PaneFragment.selectionOrCurrent`, `checkedFiles`). State:
`ui/PaneSelection.kt` (keys → XFile, pane-owned, survives recreation; folding a dir clears checks
inside it). Checkbox tap on an expanded folder cycles self → direct children → clear
(`FileAdapter.cycleSelection`); checkbox long-press = range to last anchor among siblings
(`selectRangeTo`). Optional `Prefs.tapRowToSelect`: once something is checked, row taps toggle.
Long-press on a checked item when >1 checked → batch menu (`showBatchMenu`). Count + review dialog
in the path bar. `MainActivity.syncStripEnabled` greys strip buttons according to source
capabilities (`XFile.isWritableDir()` / `isMutable()` in `core-fs/.../XFile.kt`).

### 2.6 Context (long-press) menu

`ui/ActionMenu.kt` (`showActionMenu`: AlertDialog with `res/layout/item_menu_action.xml`
icon+label rows; dangerous actions tinted `menu_icon_danger`). Builders in `PaneFragment`:
`longClickFile`, `commonFileActions`, `dirRowActions`, `rootNodeMenu`, `safRootMenu`,
`favoriteMenu`, `serverMenu`, `showBatchMenu`, `trashFileActions`. File-menu items seen:
Copy, Move, Compress, Rename, Delete, Open with (external), Open as… (`chooseOpen`), Share,
Add to favourites, Add to clipboard, Refresh thumbnail, Pin shortcut, Slideshow, Show on the
other side (`revealInSibling`), Terminal here, Git, Wi-Fi share this folder, app Launch/Info/
Uninstall, selection review entry.

### 2.7 Copy/move between panes

Files: `ui/CopyConfirmDialog.kt` + `res/layout/dialog_copy_confirm.xml` (+ include
`view_destination_picker.xml`); `ui/DestinationState.kt`; `ui/CompressConfirmDialog.kt` +
`dialog_compress.xml`; `dialog_conflict.xml`; `MainActivity.chooseDestination/renderDestination/
finishDestination`; `PaneFragment.actionCopy/performCopy/startTransfer`; `ui/FileClipboard.kt`;
`docs/engineering/operations.md` "Intents, pickers…".

1. Source pane: check items, tap **Copy** (or Move). Default destination = **other pane's current
   directory** (independent of its checks).
2. Confirm dialog: source summary (`tv_src`), planned size (`tv_size`, from `CopyEngine.plan`),
   destination row (`iv_dest`/`tv_dest`, tappable), error line, "Keep directory structure" +
   relative-path preview, Move checkbox.
3. Tapping the destination (or an invalid default) dismisses the dialog, activates the other pane
   (source pane input/focus/accessibility blocked), shows the destination bar; user navigates the
   other pane and taps "Use this folder" → confirmation reappears. Cancel/Back returns.
4. Long-press Copy/Move = skip confirmation if the other pane is a valid writable dir.
5. Conflicts (`dialog_conflict.xml`): name + detail, Overwrite / Skip / Rename, "apply to all".
6. Alternative path: clipboard (context menu "Add to clipboard" → `clip_bar` → Paste into active
   pane, Move toggle).
No drag-and-drop between panes exists (only reorder drag of favourites/websites/strip/root items —
`ItemTouchHelper` in `PaneFragment`, `RootItemsDialog`, `StripItemsDialog`, `PlaylistActivity`).

### 2.8 Operations / progress UI

`ui/TransferService.kt` (`object Transfers` + foreground `TransferService`), `ui/TransferBox.kt`
(dialog), `res/layout/dialog_copy_progress.xml` (`tv_file`, `bar_file`, `bar_total`, `counts`:
`tv_dirs`/`tv_files`/`tv_total_size`, `tv_speed`, `tv_eta`, `iv_dest`/`tv_dest`),
`dialog_progress_title.xml` (title + "Run in background" button), `ui/TransferRetry.kt`,
`ui/OperationFeedback.kt`. One session at a time; the dialog is only an observer — "Run in
background" detaches it; the notification reopens it; failure dialog offers "Retry unfinished
items" / "Skip this item"; completion → toast, optional notification/vibration. Work kinds:
Copy, Sync, Compress, Delete, Purge, Share (prepare remote files for share/picker), Download.

### 2.9 Search

`ui/FileSearch.kt` (95 lines), `PaneFragment.promptSearch`, `PaneViewModel.startSearch`,
`PaneViewModel.SearchNode`, `FileAdapter.bindSearch`. Strip **Search** → plain AlertDialog with one
EditText (hint, last pattern prefilled). Pattern: `*`/`?` wildcards (full-name, case-insensitive)
else substring. Results stream in as a virtual folder row "Search results (N)" inserted under the
searched directory; hits are ordinary `FileNode`s (all actions work). Tap the virtual row = close
search; long-press = stats (files/dirs matched). Limits 5,000 results / depth 64. Backends with
`SearchSource` (media servers) search natively. Names only — no content search.

### 2.10 File properties

`res/layout/item_info_card.xml` (`tab_bar`, `info_content`, `info_body`, `app_groups`,
`scan_spin`, `btn_hash`), `ui/InfoCardLayout.kt`, `ui/InfoCardTabs.kt`, `FileAdapter.InfoVH`,
`app/FileInfo.kt` (632), `PaneViewModel.InfoNode`/`toggleInfo`/`showInfo`. **Inline tabbed card
inserted as a row below the file**, not a dialog. Tabs: Basic (name, path, type, size, modified,
writable, link target, contains/recursive totals for dirs — live while scanning) → type tab
(Image/EXIF, Media tracks, App/APK) → Hash (auto for local, tap for remote) → Unix (mode, uid/gid,
atime/ctime, SELinux). Opened via the invisible left-edge button (tap = toggle, long-press = 2nd
tab), menu "Properties", or strip Properties (aggregate card for multi-selection). Values are
tap-to-copy (`FileAdapter.InfoVH.appendCopyIcon`).

### 2.11 Sort / view, Recent

- `ui/SortDialog.kt` + `res/layout/dialog_sort.xml`: scope Default vs Selected directory; custom
  sort / custom view / recursive checkboxes; files by Name/Size/Ext/Date + reversed; folders by
  Name A-Z / Z-A / Date old / new; view List/Grid-media/Grid-all. Model `app/SortSpec.kt`
  (folders always first), overrides `app/DirectoryViewStore.kt`.
- `ui/HistoryDialog.kt` + `dialog_history.xml` / `item_history.xml`: tabs Locations / Continue
  watching (`app/HistoryStore.kt`).

### 2.12 Settings

`ui/SettingsActivity.kt` — no layout XML, rows built by `section()` / `choiceRow()` /
toggle helpers in code (`setContentView` l.145). Sections (string ids): Display (language,
row height, text size, pane layout, date format, tap rows to select, folder counts [+local only],
Unix permissions [+octal], show hidden, sniff types, row divider, multiple expanded nodes,
auto indent, hide toolbar, toolbar bottom, hide path bar single pane, path bar bottom, Back
action), Grid (mode, cell size, names), Slideshow, Thumbnails (on, network, prefer embedded,
playback progress, clear cache), Operation notifications/vibration, Trash, Security (master
password, config backup export/import), Privileged access (root/Shizuku), Terminal, Text charsets,
Player. Prefs store: `app/Prefs.kt` (SharedPreferences `twig_prefs`). Quick toggles in the
overflow menu `res/menu/main.xml`: Settings, View, Thumbnails, Remember location, Fullscreen,
Root items, Action strip, Theme, Lock, Exit.

### 2.13 Built-in viewers/editors (list only)

Text viewer/editor with highlighting and charset (`TextViewerActivity`, `activity_text_viewer.xml`);
hex viewer (`HexViewerActivity`); PDF (`PdfViewerActivity`); image viewer + slideshow
(`ImageViewerActivity`); video player (`MediaPlayerActivity`, media3 + ffmpeg); music player +
playlists (`MusicPlayerActivity`, `PlaylistActivity`); directory/text/hex/image compare
(`CompareActivity`, `DiffActivity`, `HexCompareActivity`, `ImageCompareActivity`); Git
(`GitActivity`); terminal (`TerminalActivity`); websites (`WebsiteActivity`); SQLite browser
(inline in the tree, `app/sqlite/`, `ui/Sqlite*.kt`); treemap/usage (inline, `ui/TreemapView.kt`).
Dispatch: `ui/OpenDispatch.kt` (unknown types fall back to hex).

### 2.14 Picker mode (GET_CONTENT)

`res/layout/activity_picker.xml`, `ui/PickerActivity.kt`, `ui/PickerBrowser.kt`; manifest
`.ui.PickerActivity` with `GET_CONTENT` + `OPENABLE`, `*/*`.
- Layout: Toolbar (title, back-arrow = cancel, pane-switch arrow) → **the same `view_panes`**
  (same two panes, same strip with Compress/Share/Copy/Duplicate/Move/Rename/Delete/Compare/Usage
  hidden; Up/Sort/Refresh/New/Search/Recent/Properties kept) → 56 dp bottom bar: hint text
  (`tv_summary`) + Cancel + Confirm.
- Single select: tapping a file returns it immediately. `EXTRA_ALLOW_MULTIPLE`: row taps check
  files (`selectFilesByRow`), Confirm returns ClipData. Dir mode (internal): Confirm returns the
  highlighted current dir, gated by writable/readable observer.
- Result: `StreamProvider` `content://` + read grant; non-local files > 512 KiB or unknown size
  are first copied to cache with the normal transfer progress (`app/SharePreparation.kt`,
  `Transfers.Work.Share`). Internal callers can get scheme+path instead (`EXTRA_RETURN_PATH`).
- **Not present:** MIME filtering of the list (no use of `intent.type` / `EXTRA_MIME_TYPES` in
  `PickerActivity.kt` or `PickerBrowser.kt` — [inferred from grep]); `OPEN_DOCUMENT`,
  `CREATE_DOCUMENT`, `OPEN_DOCUMENT_TREE` handling; any `DocumentsProvider` (twig only *consumes*
  SAF trees, `app/SafFileSystem.kt`). For a DocumentsUI replacement these must be designed fresh.
- Sibling: `ShareTargetActivity` (`activity_share_target.xml`) = same panes as a "save here"
  picker with editable filename — a good template for a CREATE_DOCUMENT face.

---

## 3. Gestures and buttons

From `docs/buttons-and-gestures.md` (checked against code where noted).

**Toolbar / pinned block:** Up (tap up one level; long = scroll to current row, or collapse all if
visible — `PaneFragment.actionUp/actionScrollToTop`); "Twig" title long = About; Terminal (tap
resume/new; long = shell at current dir); Music (tap open; long = open + play); Panes (tap = other
pane; long = open current dir in other pane and switch); Menu (tap overflow; long = exit).

**Strip (tap / long-press):** Up (as above); Sort (default scope / selected-dir scope); Refresh
(re-list / refresh thumbnails of targets); New (folder / text file); Copy & Move (confirm / start
directly to other pane); Duplicate (named copies with preview / immediate `_1` numbering);
Compress (options / immediate with remembered format); Rename (single or batch with preview,
`ui/BatchRenameDialog.kt` / immediate numbered rename); Delete (confirm / skip confirm if all
recyclable); Properties (toggle or aggregate / second tab); Compare (L vs R / reversed); Usage
(treemap / Android storage settings); Search (name search / web search engine); Recent (locations /
continue watching); Share (Wi-Fi config / start-stop with saved options); Exit (ask / immediate).

**Path bar:** tap = toggle segments; tap source icon = same; long-press or double-tap = edit path
(GestureDetector in `PaneFragment.onViewCreated` l.370-390); tap segment = select; tap count =
selection review.

**Rows:** tap folder row or chevron = expand/collapse in place; tap folder **icon** = expand and
keep branch open (pin); tap file row/icon = open (`OpenDispatch`); long-press = context menu;
checkbox tap = check / folder cycle; checkbox long-press = range; invisible left-edge strip (list)
or thumb top-left (grid) tap = properties card, long = second tab; long-press Favourites/Websites
heading = reorder with drag handles (tap outside or Back ends).

**Pane switching (code):** `ui/PaneSwipeListener.kt` on the RecyclerView — horizontal drag beyond
48 dp (`SwipeGesture.axis`, |dx| > |dy|) switches pane in single-pane mode (left swipe → right
pane), cancels the pending row click; ignored over property cards / SQLite grids and while
reordering. In dual-pane mode a touch-down activates that pane. Treemap forwards the same swipe.
`MainActivity.onPaneSwipe` / `onPaneTouched` l.904-911.

**Back:** pane-local first (end reorder, treemap up/exit — `PaneFragment.handleBack`), then
`Prefs.backAction`: close (default) / exit (confirm) / Up until top then close / Up then exit.

**Keyboard:** no shortcuts in the browser (no `KeyEvent` handling in `MainActivity`,
`PaneFragment`, picker; only in terminal, SQLite grid, media player). Rows are focusable with a
visible focus border (`row_bg.xml`).

**Drag and drop:** none for files (see §2.7).

Viewer gestures (image double-tap cycle Fit/Fill/1:1, one-finger zoom by holding second tap, PDF
margin crop) are in the doc's later sections; not needed for the first rebuild.

---

## 4. Data contract the UI needs (what the Rust core must supply)

The UI sees every source as `XFile` + `FileSystem` (`core-fs/src/main/kotlin/com/twig/core/
XFile.kt`, `FileSystem.kt`), registered by `scheme` in `FsRegistry`. All calls are blocking and run
on worker threads; failures are exceptions (`FsException`), **never** an empty list.

**Entry (`XFile`):** `scheme`, `path` (opaque within scheme, `/` root), `isDir`, `size` (0 =
unknown), `lastModified` (ms, 0 = unknown), `canRead`, `canWrite`, `displayName?` (for opaque
ids), `isSymbolicLink`, `linkTarget?`, `unixMode?`. Derived in UI: `name`, `parentPath`,
`extension`. Identity key `scheme:path`. Per-source flags the UI asks: `writable()` (whole source
read-only?), `atomicOverwrite()`, `randomAccessEfficient()`.

**Directory listing:** `list(dir)` returns the **complete** list in one call (no paging, no
streaming), dirs first then case-insensitive name; the UI re-sorts (`SortSpec`, `SortRules`) and
filters dotfiles (`PaneViewModel.visible`, `Prefs.showHidden`). Sort keys needed: name, size,
extension, mtime; folders: name asc/desc, mtime asc/desc. Also `resolve(path)` (navigation, may be
a stub), `stat(path)` (honest metadata or null), `exists`, `parentOf`, `root()`, `displayName`.
Change notification: twig uses Android `FileObserver` for expanded local dirs + re-list on resume
(our core could push events instead).

**Optional per-row extras** (capability interfaces, checked with `as?`):
- `DirectoryCountSource.countChildren(dir, limit, keepGoing)` → `ChildCounts(directories, files,
  visibleDirectories, visibleFiles)`, saturating at limit (UI shows `999+`), cancellable, 3 s soft
  deadline, per visible row only (`ui/DirectoryCounts.kt`).
- `StorageSpaceSource.storageSpace(dir)` / `knownStorageSpace(dir)` → `StorageSpace(available,
  used)` for root/top-level rows (local capacity read separately by `PaneViewModel.capacity`).
- `UnixMetadataSource` (mode, uid, gid, atime, ctime, SELinux) for the Unix tab.
- `SizeProbe` (row asks for its own size when listing lacks it).
- Media-only: `CoverSource`, `MediaInfoSource`, `PlaybackProgress`, `LyricsSource`,
  `EpisodeSeries`, `SearchSource` (`core-fs/.../MediaServer.kt`).

**Tree of sources:** the UI builds it itself from: storage volumes (path, label, removable),
internal roots per user, `/`, app-private dir, saved connections (type, label/alias, connection
state, server info string), SAF persisted grants (uri, read/write, provider app label), favourites
(kind, connection label, path, label), trash presence, externally mounted archive. Per node it
needs: expandable?, expanded/loading/connecting state, confirmed-empty (hide chevron), capacity
text. For us: a single `sources()` call returning typed roots + `list()` on each is sufficient.

**Archives:** UI needs `isArchive(file)` and, on expand, a mounted child scheme whose root lists
the archive; plus "password required" and "must materialise locally (size)" signals.

**Thumbnails** (`ui/Thumbs.kt`): UI-side engine; needs from the back end only a readable stream
(`openInput`), positional reads (`openRandom` → `RandomSource.readAt/length`) for video frame
extraction, and optional cover bytes. Rules: eligible = image / video / audio-art / pdf / cover;
key `md5(name:size:mtime)`; max edge 320 px; memory LRU + 100 MB disk LRU; failure cooldown 60 s,
blacklist after 2 failures; network images try EXIF embedded thumb (first 256 KB) first; network
video/audio only if `Prefs.thumbsNetwork`; per-row async bind with cancel on collapse. A Rust core
can own this and return `(width, height, rgba/webp bytes)` per `(entry, maxEdge)`.

**Operations progress** (`core-fs/.../CopyEngine.kt`, `ui/TransferService.kt`):
`plan(items) → Plan(bytes, files, dirs)` (cancellable); listener `onFile(file)`,
`onFileBytes(copied, size)`, `onBytes(copiedTotal, totalBytes)`, `onItemDone(isDir)`,
`onRefused(file)`, `onDone()`; blocking `ConflictResolver.resolve(src, existing) →
OVERWRITE|SKIP|RENAME|null(cancel)` (same-name dirs merge silently); cooperative cancel flag;
`TransferCheckpoint` for retry (completed roots skipped, `.twigpart` partials resumed where the
destination supports `ResumableWrite`). UI-side session snapshot: fileName, fileSize, copiedBytes,
fileProgress/totalProgress (0..1000), dirsLeft, filesLeft, speed (EMA B/s), etaSeconds,
pendingConflict, refused count, finished result. Also `mkdir`, `createFile`, `delete`, `rename`
(must fail on existing target), `moveWithin`, `setModifiedTime`.

**Search results:** a stream (`Flow<XFile>`) of matching entries under a root; pattern = wildcard
or substring on names; caps 5,000 results / depth 64; cancellable; per-dir listing failures
skipped. UI counts matched files vs dirs.

---

## 5. Twig-specific parts to leave out, and UI size by area

**Leave out** (and where they leak into the core UI):
| Feature | Own code | Entanglement in core UI (`rg -ic` mentions VM / Fragment / Adapter) |
|---|---|---|
| restic | `:fs-restic`, `app/ResticLocation.kt`, `ResticCache.kt` | `ResticNode`, unlock prompts, favourites-of-snapshots (100 / 44 / 19) |
| git-lite | `:git-lite`, `app/GitVfs.kt`, `SshGitData.kt`, `ui/GitActivity.kt` (967 total) | `buildGit` virtual roots (79 / 13 / 9) |
| SQLite browser | `app/sqlite/` (720) + `ui/Sqlite*.kt` (1,284) | Sqlite nodes, grid viewtypes, swipe exclusions (69 / 112 / 47) |
| Media servers (Jellyfin/Emby), music/video | `MediaPlayerActivity`, `MusicPlayerActivity`, playlists, subtitle/TS/AVI code (~7,700), media3+ffmpeg | covers, playback progress bars, "Continue watching" (21 / 14 / 34) |
| ffmpeg bits | `java/androidx/media3/decoder/ffmpeg`, `ui/FfmpegWaveform.kt`, `GlFrameGrabber.kt` | thumbnails for exotic video |
| RAR | `:fs-archive-rar` (full flavor only) | none in UI beyond archive detection |
| Websites/WebView | `ui/Website*.kt` (~3,000) | `WebsiteNode`, Search long-press (16 / 13 / 10) |
| Terminal / shell commands | `TerminalActivity` etc. (~2,900), termux libs | toolbar/strip buttons, "Terminal here" (7 / 62 / –) |
| Wi-Fi sharing (HTTP/WebDAV server) | `app/share/` (3,546) | Share strip button |
| Treemap / usage | `TreemapView.kt`, `Treemap.kt` (488) | map mode inside pane (27 / 69 / 4) |
| Compare/sync | ~4,500 | Compare button, `CompareNode` |
| Apps-as-files, private space, privileged (root/Shizuku), trash, security/backup | various | root items, menus |

**UI code size** (main source, `wc -l`; I grouped the files by name, so treat the totals as approximate):
| Area | Lines |
|---|---|
| Browser core (MainActivity, PaneFragment, PaneViewModel, FileAdapter, pane layout/swipe/grid/indent/frame, strip, root items, sort, history, icons, format) | ~14,060 |
| Operations (transfers, progress, confirm, clipboard, rename/duplicate, delete, trash) | ~3,120 |
| Picker + share-in (PickerActivity, PickerBrowser, ShareTargetActivity, ViewIntent, StreamProvider) | ~1,350 |
| Search | 95 |
| Thumbnails (Thumbs, ImageDecode, GlFrameGrabber, AnimatedImage) | ~2,720 |
| Properties (FileInfo, AppDetails, dir scans) | ~1,060 |
| Settings + Prefs + theme | ~1,820 |
| Viewers (text/hex/pdf/image) | ~6,640 |
| Media (video/music/playlists) | ~7,700 |
| Compare | ~4,500 |
| Terminal / Websites / Git / SQLite / Wi-Fi share | ~2,860 / ~2,980 / ~970 / ~2,000 / ~3,550 |
| Layout XML (`res/layout`, 59 files + 1 land) | 5,735 |

The three central files are the expensive part: `PaneViewModel` 4,016, `PaneFragment` 3,504,
`FileAdapter` 1,660. Roughly a third to half of their lines serve restic/sqlite/git/media/
favourites/treemap special cases **[inferred from the mention counts above]**.

---

## 6. Recommendation

**Build order (minimal usable dual-pane manager + picker face):**
1. **Theme + tokens**: port `colors.xml` (light/night), `attrs.xml`, `themes.xml` (DayNight, OLED
   optional), strip styles; decide edge-to-edge insets up front (targetSdk ≥ 35 on Android 16).
2. **Pane host**: `PaneLayout` (track for single pane, middle strip for dual) + `PaneSwitch` +
   `PaneSwipeListener`/`SwipeGesture` + follow-orientation/single/dual pref. On the Pixel
   (portrait ~412 dp wide **[inferred]**) single pane gives ~360 dp; dual in landscape gives
   ~(915−104)/2 ≈ 400 dp per pane **[inferred]**.
3. **One pane = tree list**: flattened-tree adapter with `FileNode`/`GroupNode`/`ServerNode`/
   `ActionNode`, accordion expand-in-place, current-dir frame, path bar (compact + segments +
   edit), list row (`item_file.xml`). Node model and keying from `PaneViewModel` but backed by
   Rust `sources()` + `list()`. Skip keep-open pins and auto-indent at first.
4. **Selection + vertical action strip**: always-visible checkboxes, `PaneSelection`, strip with
   Up/Sort/Refresh/New/Copy/Move/Rename/Delete/Search/Properties; capability greying.
5. **Copy/move flow + progress**: confirm dialog with other-pane default and "choose in other
   pane" destination bar, conflict dialog, progress dialog with background mode + notification
   (Rust core supplies plan/progress/conflict callbacks).
6. **Picker face**: reuse the same pane host with a bottom Cancel/Confirm bar (`activity_picker.xml`)
   for GET_CONTENT; add what twig lacks: MIME filtering, OPEN_DOCUMENT, CREATE_DOCUMENT (model on
   `ShareTargetActivity` filename field), OPEN_DOCUMENT_TREE (dir mode already exists).
7. **Thumbnails + grid cells** (`item_thumb_cell.xml`, `AutoFitGrid`, sort grouping).
8. **Properties card** (inline tabbed `item_info_card.xml`), **search** (virtual results row),
   sort/view dialog, Recent, context menu (`ActionMenu`), settings page.
Later/optional: clipboard bar, favourites with reorder, batch rename, compress, trash, treemap.

**Reusable nearly as-is (GPL-3.0 OK):**
- Resources: `res/values/colors.xml`, `res/values-night/colors.xml`, `res/values/attrs.xml`,
  `res/color/*`, `res/values/themes.xml` (drop PDF/compare-specific bits), and the vector icons in
  `res/drawable/` (`ic_folder*`, `ic_file_*`, `ic_sel_check`, `ic_chevron_*`, `ic_count_*`,
  `ic_pane_to_left/right`, strip icons, source icons `ic_storage`, `ic_sd_card`, `ic_usb_drive`,
  `ic_lan`, `ic_sftp`, `ic_webdav`, `ic_ftp`, `ic_document_tree`, …), `row_bg.xml`,
  `selection_button_bg.xml`, `info_button_bg.xml`, `clip_paste_bg.xml`, `info_card_*`.
- Layouts: `view_panes.xml`, `action_strip.xml` (trim items), `fragment_pane.xml` (drop treemap
  views), `item_file.xml`, `item_thumb_cell.xml`, `item_info_card.xml`, `item_menu_action.xml`,
  `activity_picker.xml`, `activity_main.xml` (toolbar + destination bar + clip bar),
  `dialog_copy_confirm.xml`, `view_destination_picker.xml`, `dialog_conflict.xml`,
  `dialog_copy_progress.xml`, `dialog_progress_title.xml`, `dialog_sort.xml`,
  `dialog_strip_items.xml`/`item_strip_visibility.xml`, `dialog_root_items.xml`/
  `item_root_visibility.xml`, `dialog_smb.xml`/`dialog_sftp.xml`/`dialog_webdav.xml`/
  `dialog_ftp.xml` if we keep those sources.
- Small self-contained classes worth copying rather than re-deriving: `ui/PaneLayout.kt`,
  `ui/PaneSwitch.kt`, `ui/SwipeGesture.kt`, `ui/PaneSwipeListener.kt`, `ui/CurrentDirFrame.kt`,
  `ui/AutoFitGrid.kt`, `ui/StripGrid.kt`, `ui/MetadataRow.kt`, `ui/RowDivider.kt`,
  `ui/ActionMenu.kt`, `ui/TreeIndentation.kt`, `app/SortSpec.kt` + `ui/SortRules.kt`,
  `ui/ThumbnailImageView.kt`. Do **not** port `PaneViewModel`/`PaneFragment`/`FileAdapter` whole —
  rewrite them against our node model, using the lessons in `docs/lessons/tree-and-adapter.md`
  (unique row keys with prefixes for duplicate mounts, "later tap wins" for async expansion,
  attachments cleared on collapse, selection repaint via payload, never treat failed listing as
  empty).
