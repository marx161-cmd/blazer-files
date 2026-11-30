# DocumentsUI fork — scope (read-only survey, 2026-11-20)

Nothing was changed on comrade or the phone. Every fact below was read from the
ROM tree, the docs, or the live phone on 2026-11-20.

---

## 0. Short version

- DocumentsUI on this ROM is a **plain priv-app**: `/system/priv-app/DocumentsUI/DocumentsUI.apk`
  (7.8 MB), package `com.android.documentsui`, signed with the **platform key**
  (= your Termux key). It is **NOT** a Mainline module, **not** in an APEX,
  and Play cannot replace it (no `com.google.android.documentsui`, the module list is empty).
  So a fork signed with your key can shadow it like your other system apps.
- Source: `~/homelab/crDroid/packages/apps/DocumentsUI` (crDroid's own fork, branch `16.0`,
  HEAD `76708c754`, 2026-09-05). About **59,000 lines** of Java/Kotlin in **306 files**.
- The "document provider image" that already exists is **ImmichCloudMedia**
  (`codes.dreaming.cloudmedia` 1.1.0, a third-party APK baked into the ROM). It is a
  **photo-picker cloud provider**, not a DocumentsProvider. It feeds the photo picker
  (part of MediaProvider), **not** DocumentsUI. No Immich DocumentsProvider exists yet
  anywhere in `~/builds` or on the phone.
- Immich server: **comintern** `http://100.109.55.11:2283`, Immich **2.7.5**,
  auth = `x-api-key` header (API key; vault-stream keeps its key in `~/homelab/vault-stream/.env`).
- Biggest traps: (a) `blazer-sysapp-update` refuses DocumentsUI today (no `APPS_MANIFEST.md` row);
  (b) during the /data test phase you **cannot add new picker activities or raise priority** —
  the framework caps them to 0; (c) image picks are partly taken by the **photo picker**
  (MediaProvider APEX), which a DocumentsUI fork does not control by itself.

---

## 1. Where DocumentsUI comes from

### Source in the ROM tree
| What | Value |
|---|---|
| Path | `/home/comrade/homelab/crDroid/packages/apps/DocumentsUI` |
| Manifest line | `.repo/manifests/snippets/crdroid.xml:65` — `crdroidandroid/android_packages_apps_DocumentsUI`, remote `crdroid` (the Lineage line in `default.xml:716` is commented out) |
| Branch / HEAD | `crdroid/16.0`, detached at `76708c754` "Merge 'lineage-23.2' into 16.0" (2026-09-05) |
| Local changes | none (`git status` clean) |
| Build file | `Android.bp` → `android_app { name: "DocumentsUI", privileged: true, certificate: "platform", updatable: true, min_sdk 30/31 }`, `required: privapp_whitelist_com.android.documentsui` |
| Privapp allowlist | `frameworks/base/data/etc/com.android.documentsui.xml` (CHANGE_OVERLAY_PACKAGES, INTERACT_ACROSS_USERS, LOG_COMPAT_CHANGE, MODIFY_QUIET_MODE, READ_COMPAT_CHANGE_CONFIG, START_FOREGROUND_SERVICES_FROM_BACKGROUND, READ_DEVICE_CONFIG) |
| Lineage RRO on top | `vendor/lineage/overlay/rro_packages/DocumentsUIOverlay/` → on phone `/product/overlay/DocumentsUIOverlay.apk` (`com.android.documentsui.overlay`, enabled). Sets: search-bar design, default root = internal storage (`.../root/primary`), no ALL CAPS buttons, `force_material3=true`, M3 icons, font families. Targets overlayable `DocumentsUICustomization` — **keep those resource names in the fork or the overlay silently stops applying**. |
| Last Soong build output | `~/homelab/crDroid/out/soong/.intermediates/packages/apps/DocumentsUI/DocumentsUI/android_common/DocumentsUI.apk`; also `out/target/product/blazer/system/priv-app/DocumentsUI/DocumentsUI.apk` |

### Live on the phone (Pixel, crDroid 12.13, Android 16 / SDK 36, `CP1A.260505.005`, `user` build)
Commands used (all read-only): `ssh -p 8022 system@100.69.13.12 'sudo sh -c "..."'`

| Check | Result |
|---|---|
| `pm path com.android.documentsui` | `/system/priv-app/DocumentsUI/DocumentsUI.apk` (7,828,385 bytes) |
| `pm path com.google.android.documentsui` | nothing — Google's Mainline variant is not installed |
| `dumpsys package com.android.documentsui` | versionCode **36**, versionName 16, minSdk 31, targetSdk 36, appId 10251, flags `SYSTEM PRIVILEGED`, **no** `UPDATED_SYSTEM_APP`, `apexModuleName=null`, installer null |
| Signer | `e12e830d` — same as framework `android` and `com.termux` → platform key (`ce89479e…b124`) |
| `ls /apex` | no DocumentsUI apex (only mediaprovider, media, permission … all `@361099999` = factory) |
| `pm get-moduleinfo --all` | empty → Play has no Mainline module list for this device; nothing will "update" DocumentsUI behind your back |
| `aflags list` (docsui) | enabled: `redirect_get_content_ro`, `use_material3`, `visual_signals_ro`. The others (search v2, zip-ng, peek, trash, desktop, home-screen files, single-click) are not enabled |

### Who handles the picker intents (live, `cmd package resolve-activity`)
| Intent | Winner (priority) | Others that also match |
|---|---|---|
| `OPEN_DOCUMENT` | `com.android.documentsui/.picker.PickActivity` (100) | MiXplorer, App Manager, Material Files (all 0) |
| `CREATE_DOCUMENT` | `.picker.PickActivity` (100) | same three (0) |
| `GET_CONTENT */*` | `.picker.TrampolineActivity` (**120**) → decides: photo picker or DocumentsUI | MediaProvider `PhotoPickerGetContentActivity` (105), `PickActivity` (100), 24 more at 0 |
| `OPEN_DOCUMENT_TREE` | `.picker.PickActivity` (100) | App Manager (0) |

### Framework rules that tie these actions to "the system documents app"
1. **Role `android.app.role.SYSTEM_DOCUMENT_MANAGER`** (`packages/modules/Permission/PermissionController/res/xml/roles.xml:1151`): system-only, exclusive, needs an activity for `OPEN_DOCUMENT`+`OPENABLE`+`*/*`, grants `MANAGE_DOCUMENTS`, `CACHE_CONTENT`, `REMOVE_TASKS`. Its behaviour picks a holder only if **exactly one** system package qualifies. **Live: the role has no holder** (`dumpsys role`). DocumentsUI still has `MANAGE_DOCUMENTS` granted because the permission is `signature|role` and it is platform-signed. → A fork **must stay platform-signed**; then the role does not matter.
2. **`MANAGE_DOCUMENTS`** (`frameworks/base/core/res/AndroidManifest.xml:3385`, `signature|role`) — this is what lets the picker talk to every DocumentsProvider (your Termux, Plenum, Cybersyn-stub1 providers all require it).
3. **Hard-coded package name** `DocumentsContract.PACKAGE_DOCUMENTS_UI = "com.android.documentsui"` (`frameworks/base/core/java/android/provider/DocumentsContract.java:276`); the photo picker also refers sessions back to `com.android.documentsui` (`packages/providers/MediaProvider/photopicker/.../MainActivity.kt:173,612,695`); `required_apps_managed_*.xml` list it. → **Keep the package name `com.android.documentsui`.**
4. **Intent priority caps** (`frameworks/base/services/core/java/com/android/server/pm/resolution/ComponentResolver.java` ~L495–665): priority >0 only for privileged apps; for an **updated** (/data) privileged app, a filter keeps its priority only if the **same activity class** with a **matching filter** exists in the /system copy; new activities → priority 0. → In the test phase keep the class names `.picker.PickActivity` / `.picker.TrampolineActivity` and their filters. New/raised priorities only take effect once the fork is in /system (OTA).

---

## 2. How you ship forked system apps today, and whether it fits DocumentsUI

Three existing paths (docs: `docs-consolidated/70-crdroid-rom.md`, `device/google/blazer-secur/SYSTEM_APP_UPDATE_WORKFLOW.md`, `MEDIA_SESSION_FIX.md`):

| Path | How | Fits DocumentsUI? |
|---|---|---|
| **A. `~/bin/blazer-sysapp-update install <pkg> <apk>`** | `adb install -r -t -d` → `/data/app` copy shadows `/system` (`UPDATED_SYSTEM_APP`), checks signer against `APPS_MANIFEST.md`, writes ledger `~/tmp_flash/sysapp-update-ledger.tsv` | **Not today**: the script dies with "package is not in APPS_MANIFEST.md" — there is no `com.android.documentsui` row (rows are only for prebuilts). Needs a manifest row first (e.g. class priv-app, signer `ce89479e…b124`, source = your fork repo). Technically it works: same signer, same package, versionCode must be ≥ 36. Limit: priority caps from §1.4. |
| **B. APatch module overlaying the file** (as done for SystemUI, `MEDIA_SESSION_FIX.md`) | `mka SystemUI`-style single-module build, module in `/data/adb/modules/<id>/system/...` mounted by `hybrid_mount` over the real path | **Works best for "system thinks it's the normal DocumentsUI"**: overlay `/system/priv-app/DocumentsUI/DocumentsUI.apk` → the package stays a pure /system priv-app, so **no priority cap**, new activities allowed, privapp allowlist still read from /system. Needs a reboot per change. Risk: the module shadows the next OTA's DocumentsUI until disabled (memory `reference_apatch_module_shadows_ota_vendor_files.md` — `touch .../disable` + reboot after the OTA). Currently installed modules: Iconify, YetAnotherBootloopProtector (disabled), hybrid_mount, systemless-hosts, zygisk_vector, zygisksu — the old SystemUI module is gone. |
| **C. Durable / OTA** | Either (1) point `packages/apps/DocumentsUI` at your fork (local manifest, like the `frameworks/base` local commits on `local-termux-changes`) and let `blazer-ota-build` build it from source, or (2) Gradle APK → `prebuilts-apk/` + `Android.bp` `android_app_import` + `APPS_MANIFEST.md` row, and remove `DocumentsUI` from `PRODUCT_PACKAGES` | Both work. (1) = no Gradle work, Soong as for SystemUI/Launcher3. (2) = your "ROM-ready APK from Gradle" rule (`feedback_build_rom_ready_apks_in_gradle.md`: `useLegacyPackaging = false` for dex + jniLibs, Termux-key signing, no repack). |

Never: remount `/system` rw (`feedback_blazer_sysapp_update_never_remount.md`), bare `adb install` (blocked by the host wrapper anyway).
Permissions: `ro.control_privapp_permissions=log` → new priv-app permissions are granted without an OTA; **signature** permissions need the separate allowlist (`reference_android_signature_permission_allowlist.md`) — grep `AppIdPermissionPolicy` at install. SELinux runs permissive, so no policy work for the test phase.

---

## 3. Existing provider work + Immich + comrade shares

### What exists
| Thing | Where | What it is |
|---|---|---|
| **ImmichCloudMedia** (`codes.dreaming.cloudmedia` 1.1.0) | ROM: `device/google/blazer-secur/prebuilts-apk/codes.dreaming.cloudmedia.apk`, `Android.bp:307`, `device-secur.mk:76`, `APPS_MANIFEST.md:42` (source **unknown**, original developer signature `5efdda72…`); phone `/system/app/ImmichCloudMedia` | `CloudMediaProvider` for the **photo picker** (MediaProvider). Live: it is the active cloud provider (`mCloudProvider=codes.dreaming.cloudmedia.cloudmedia`, allowlist enforced, collection `immich-cloud-v7`). Not visible in DocumentsUI's roots drawer. |
| Immich app | phone `/system/priv-app/Immich`, `app.alextran.immich` 2.7.5, `APPS_MANIFEST.md:33` | No DocumentsProvider (only FileProviders). |
| `LinuxDocumentsProvider` | `~/builds/crossplatform/cybersyn-monitor/android/app/src/main/kotlin/com/termux/cybersyn/stub1/linux/LinuxDocumentsProvider.kt` (357 lines) | Your newest, cleanest DocumentsProvider template: proot rootfs as SAF roots, safe path resolution, guarded by `MANAGE_DOCUMENTS`. Live authority `com.termux.cybersyn.stub1.linux`. |
| `TermuxDocumentsProvider` | `~/builds/android/termux_build/termux-app/app/src/main/java/com/termux/filepicker/TermuxDocumentsProvider.java` | Termux home as root (`com.termux.documents`), live. |
| `WorkspaceDocumentsProvider` | `~/builds/android/rikkahub/rikkahub/app/src/main/java/me/rerere/rikkahub/service/WorkspaceDocumentsProvider.kt` | Plenum workspaces (`com.termux.plenum.documents`), live. |
| `SandboxDocumentsProvider` | `~/builds/amd/plenum-amd/app/src/desktopMain/kotlin/com/termux/plenum/sandbox/SandboxDocumentsProvider.kt` | desktop variant |

No Immich **DocumentsProvider** exists anywhere (searched `~/builds`, `~/homelab` minus the ROM tree, `~/crdroid_custom`, and the phone's provider list).

### Immich server
- URL: **`http://100.109.55.11:2283`** (comintern, plain HTTP inside the tailnet). Checked live: `GET /api/server/version` → `2.7.5`; features: search + smartSearch (CLIP) + OCR + faces + trash on, OAuth off, password login on.
- Auth: header **`x-api-key: <key>`** (create in Immich UI → Account Settings → API Keys). vault-stream reads `IMMICH_BASE_URL` / `IMMICH_API_KEY` from `~/homelab/vault-stream/.env` (key not printed). Useful endpoints already used by vault-stream: `/api/assets/{id}/original`, `/api/assets/{id}/thumbnail`, albums, search.
- Related on comrade: `vault-stream.service` (127.0.0.1:8460, tailscale :8455), `immich-ml-baremetal.service` (:3003, autostart disabled).

### Comrade shares (for "fast storage access")
- Samba, guest, read-write (`testparm -s`): `[comrade]` = `/home/comrade`, `[pixel]` = `/mnt/pixel`, `[DDRXT4]` = `/mnt/DDRXT4` on `100.108.8.60`. `smb` and `sshd` both active. (Termux ffmpeg rev 4 already reads `smb://100.108.8.60/DDRXT4/...`.)
- Syncthing runs on comrade (UI 127.0.0.1:8384).

### Integration points in the DocumentsUI source
| Goal | Where it plugs in |
|---|---|
| Immich / comrade as roots in the drawer | **Cleanest = separate DocumentsProvider(s)** (own APK or inside the fork's APK, exported, `android.permission.MANAGE_DOCUMENTS`, action `android.content.action.DOCUMENTS_PROVIDER`). DocumentsUI picks them up via `roots/ProvidersCache.java` with no UI change. The fork already ships one in-APK provider the same way: `archives/ArchivesProvider` (manifest `com.android.documentsui.archives`). |
| Immich-specific UI (albums, CLIP search, people) | `queries/` (search chips `SearchChipViewManager`, `SearchOptionsController.kt`), `sidebar/RootsFragment` + `RootItemListBuilder` (drawer order), `dirlist/` (grid `item_photo_grid.xml`, thumbnails `ThumbnailLoader`/`ThumbnailCache`). Provider flag `Root.FLAG_SUPPORTS_SEARCH` gives search for free. |
| Fast storage | `ProvidersCache` already treats `com.android.externalstorage.documents` specially; direct-path fast paths would go in `dirlist/DirectoryLoader` / `loaders/` and `services/` (copy/move jobs). Rust core: JNI `.so` in the APK (keep `jniLibs useLegacyPackaging=false`). |
| Photo-picker side | ImmichCloudMedia already covers it; owning image `GET_CONTENT` needs `picker/TrampolineActivity.kt` changes (see risks). |

---

## 4. Inventory of DocumentsUI

### Size and build
- Repo 30 MB: `src/` 2.8 MB (306 files, 58,998 lines), `res/` 6.5 MB (40 layouts, 8 menus, ~100 `values-*` translation dirs), `tests/` 20 MB, `compose/` 36 KB (3 `.kt`, experimental Compose shell `DocumentsUICompose`, not shipped).
- APK on phone 7.8 MB.
- Soong targets (`Android.bp`): `DocumentsUI-lib` (all code+res), `DocumentsUIManifestLib`, `DocumentsUI` (app), `docsui-flags-aconfig` (+ java lib), `docsui-change-ids` + `documents-ui-compat-config`, `docsui-statsd` + `statslog-docsui-java-gen` (genrule via `stats-log-api-gen`).
- Dependencies: androidx appcompat, legacy-support-core-ui/v13/v4, lifecycle livedata/viewmodel-ktx, recyclerview + recyclerview-selection, transition, material, guava, apache-commons-compress, Glide + exifinterface + media3 exoplayer/ui (only used by Peek; dropped when that flag is off), platform-only: `android.provider.flags-aconfig-java`, `android.multiuser.flags-aconfig-java`, `modules-utils-build_system` (`SdkLevel`), `app-compat-annotations`.
- 10 aconfig flags in `flags.aconfig`; 3 on in this ROM (see §1).

### Gradle standalone — how hard
Medium, roughly 1–2 sessions, no blockers found:
- All normal deps are on Maven (same names).
- Compile against system APIs: use `out/soong/.intermediates/frameworks/base/api/android_system_stubs_current/android_common/turbine-combined/android_system_stubs_current.jar` as `compileOnly` (or SDK `android-36` + hidden-API stubs).
- Replace the platform-only bits: `SdkLevel` (used in 10 files, 1 tiny class — copy it), docsui `Flags` (3 files — generate once with `out/host/linux-x86/bin/aconfig` or hand-write constants), `android.provider.Flags` / `android.multiuser.Flags` (1 file each — constants), `DocumentsStatsLog` (2 files — copy generated `out/soong/.intermediates/packages/apps/DocumentsUI/statslog-docsui-java-gen/gen/com/android/documentsui/DocumentsStatsLog.java` or stub it), `ChangeIds` annotations (compileOnly).
- Manifest merge: two manifests (`AndroidManifestLib.xml` + `AndroidManifest.xml`) and resource dir `flag(com.android.documentsui.flags.use_material3)` (Soong flag-gated resources — Gradle has no equivalent; merge it into `res/` since the flag is on).
- Output must be ROM-ready (uncompressed dex, Termux/platform key, versionCode ≥ 36 — bump it above the ROM copy).
- Alternative with zero Gradle work: `mka DocumentsUI` in the ROM tree (as `mka SystemUI` was done) — writes into `out/`, does not need the gated `mka bacon`.

### Feature checklist (fill the last column: keep / rip / replace)

| # | Feature / screen | Where in source | Notes (cost, annoyance) | keep / rip / replace |
|---|---|---|---|---|
| 1 | **Picker activity** (OPEN_DOCUMENT / CREATE_DOCUMENT / GET_CONTENT / OPEN_DOCUMENT_TREE) | `picker/PickActivity.java`, `picker/Config`, `ActionHandler`, `MenuManager` | The thing that "pops up" for every app's file request. Must exist (role/required-component). Class name must stay for the test phase. | |
| 2 | GET_CONTENT trampoline → photo picker redirect | `picker/TrampolineActivity.kt` (flag `redirect_get_content_ro`, priority 120) | Sends image/video GET_CONTENT to the **photo picker** instead of DocumentsUI. Removing it alone does NOT win images back: MediaProvider's own filter (105) then beats PickActivity (100). | |
| 3 | Save screen (CREATE_DOCUMENT filename box) | `picker/SaveFragment.java`, `fragment_save.xml` | | |
| 4 | "Allow access to this folder" (OPEN_DOCUMENT_TREE) | `picker/PickDirectoryFragment.java`, `ConfirmFragment.java` | Includes the "can't use this folder" blocks for Downloads root / Android/data (enforced here + ExternalStorageProvider). | |
| 5 | Last-visited folder per calling app | `picker/LastAccessedProvider`, `LastAccessedStorage`, `SetLastAccessedStackTask` | Why the picker reopens where it was last time for that app. | |
| 6 | Pick-count records / "Recent" picks | `picker/PickCountRecordProvider`, `PickCountRecordStorage` | | |
| 7 | **Recents** root (default landing view) | `RecentsLoader.java`, `MultiRootDocumentsLoader.java` | Queries every provider's recents on open → slow start, network providers wake up. Lineage overlay makes default root = internal storage. | |
| 8 | **Roots drawer / nav rail** | `sidebar/` (24 files, 3,372 lines), `drawer_layout.xml`, `fragment_roots.xml` | Lists every DocumentsProvider + "other apps" that handle GET_CONTENT (`AppItem`, `RootAndAppItem`). | |
| 9 | "Browse files in other apps" entries | `sidebar/AppItem`, `RootAndAppItem`, `NavRailAppItem` | The list of apps (MiXplorer, Fossify, Glimpse, Kustom …, 27 GET_CONTENT handlers live). | |
| 10 | Directory list / grid views, sorting, column headers | `dirlist/` (38 files, 7,741 lines), `sorting/`, `item_doc_list.xml`, `item_doc_grid.xml`, `item_photo_grid.xml` | Core browser. | |
| 11 | Thumbnails | `ThumbnailLoader`, `ThumbnailCache`, `GridItemThumbnail`, `IconUtils` | Per-item `openTypedDocumentThumbnail` calls; slow on network providers. | |
| 12 | Breadcrumb / up navigation | `HorizontalBreadcrumb`, `NavigationViewManager`, `BreadcrumbHolder` | | |
| 13 | **Search** (search bar, history, chips: type/date/location) | `queries/` (13 files, 2,967 lines), `GlobalSearchLoader`, `SearchHistoryManager` | Search v2 flag OFF. Global search fans out to all roots. `CommandInterceptor` = hidden debug commands. | |
| 14 | Selection, action mode, drag & drop (incl. mouse/desktop) | `DocsSelectionHelper`, `ActionModeController`, `SelectionBarController.kt`, `DragAndDropManager`, `Abstract/ItemDragListener`, `FocusManager`, `SharedInputHandler` | Keyboard/mouse/desktop UX; flags desktop_* OFF. | |
| 15 | **Files app mode** (launcher icon "Files", VIEW root/directory, VIEW_DOWNLOADS) | `files/` (9 files, 2,490 lines), `LauncherActivity` alias `.LauncherActivity`, `.ViewDownloadsActivity` alias | Second app face; you already have MiXplorer (priv-app) + Material Files. | |
| 16 | File operations: copy / move / delete / rename / new folder (foreground service, own process) | `services/` (14 files, 4,790 lines) `FileOperationService` in `:com.android.documentsui.services`, `clipping/` (cut/paste clip storage), `CreateDirectoryFragment`, `OperationDialogFragment` | Progress notifications; "visual_signals" in-app progress panel is ON (`JobPanelController.kt`). | |
| 17 | Compress / extract, browse ZIP as folder | `archives/` (11 files, 2,753 lines, `ArchivesProvider`), `services/CompressJob`, `UnpackJob.kt` | Uses apache-commons-compress. zip-ng flag OFF. | |
| 18 | Trash / restore | `services/TrashJob.kt`, `RestoreJob.kt` | flag `enable_trash_flow_ro` OFF → dormant code. | |
| 19 | Inspector ("Get info": details, EXIF, GPS, media) | `inspector/` (18 files, 2,543 lines), `InspectorActivity` | | |
| 20 | Peek preview (bottom/side sheet, Glide + ExoPlayer) | `peek/` (10 files, 926 lines) | flag `use_peek_preview_ro` OFF → dormant; deps optimized out. | |
| 21 | Quick view (hands file to a viewer app) | `files/QuickViewIntentBuilder.java` | Uses `config_quickViewPackage` from the framework. | |
| 22 | Work profile / multi-user tabs, quiet mode | `ProfileTabs*`, `UserIdManager`, `UserManagerState`, `CrossProfile*`, `RequestQuietModeDisabledTask` | You run a single user; large share of complexity. | |
| 23 | Legacy scoped-directory access (`OPEN_EXTERNAL_DIRECTORY`) | `ScopedAccessActivity.java`, `ScopedAccessMetrics` | Dead API since Android 10, only shows a refusal. | |
| 24 | Launcher shortcuts | `ShortcutsUpdater.java` | Long-press icon shortcuts for roots. | |
| 25 | Eject / storage roots (SD/USB) | `sidebar/EjectRootTask`, `RootsMonitor` | Pixel 10 Pro: USB OTG only. | |
| 26 | Metrics / statsd logging | `Metrics.java`, `MetricConsts`, `DevicePolicyMetricConsts`, `DocumentsStatsLog` (generated) | Pure telemetry. | |
| 27 | Backup agent + Google backup key | `prefs/BackupAgent`, manifest `com.google.android.backup.api_key` | | |
| 28 | Preferences (show hidden files, view mode per root) | `prefs/` | | |
| 29 | Theme: Material 3 (forced by Lineage RRO) | `theme/`, `res/flag(...use_material3)/`, overlay `DocumentsUICustomization` | The "look" complaint lives here + layouts. | |
| 30 | Package receiver / pre-boot / boot receiver | `PackageReceiver`, `PreBootReceiver` (toggles launcher icon), `roots/BootReceiver` (disabled) | | |
| 31 | Compose experiment | `compose/` | Not shipped; a starting point if the UI is rewritten in Compose. | |
| 32 | Tests | `tests/` (20 MB), `perf-tests/`, `app-perf-tests/` | Not needed for a Gradle build. | |

### What you'd add (placeholders for your decisions)
| Addition | Integration point |
|---|---|
| Immich source (albums, timeline, CLIP search) | New DocumentsProvider (template: `LinuxDocumentsProvider.kt`), `x-api-key` to `100.109.55.11:2283`; optional custom drawer item in `sidebar/RootItemListBuilder` |
| comrade shares (SMB `[comrade]` `[pixel]` `[DDRXT4]`, or SFTP) | DocumentsProvider over SMB/SFTP; or reuse stub1's provider pattern |
| Fast storage access | `dirlist/DirectoryLoader`, `loaders/`, `services/` jobs; later Rust core via JNI |

---

## 5. Risks found

1. **`blazer-sysapp-update` blocks DocumentsUI** — no `APPS_MANIFEST.md` row. Add a row (or use the APatch overlay path) before the first test install.
2. **Priority cap in the /data test phase** (`ComponentResolver.java`): new picker activities or higher priorities become 0 until the fork is on /system. Keep `.picker.PickActivity` / `.picker.TrampolineActivity` names and filters during testing; or test with the APatch file overlay (no cap).
3. **Photo picker is a separate component** (MediaProvider, `com.android.mediaprovider` APEX, Google-signed, updatable). Image/video `GET_CONTENT` and all `ACTION_PICK_IMAGES` go there regardless of the fork unless the Trampoline keeps priority 120 and stops redirecting. `ACTION_PICK_IMAGES` cannot be taken over at all without touching MediaProvider. A Play system update could change MediaProvider behaviour (DocumentsUI itself cannot be overridden by Play on this ROM).
4. **Must stay platform-signed and named `com.android.documentsui`**: `MANAGE_DOCUMENTS` is `signature|role` and the role currently has **no holder** — the signature is the only thing granting it. Watch the two-cert trap (`70-crdroid-rom.md`): sign with the on-device cert `ce89479e…b124`.
5. **Role says "exactly one documenter"**: if you ever put a second system app with an `OPEN_DOCUMENT`+`OPENABLE` filter in /system (e.g. a separate "Files" app or a renamed fork alongside the stock one), the role logic finds >1 and logs an error. Today MiXplorer is priv-app and also matches — probably why the holder is empty already; harmless while signature grants the permission.
6. **Lineage RRO dependency**: `/product/overlay/DocumentsUIOverlay.apk` targets overlayable `DocumentsUICustomization`. Renaming/removing those resources breaks it silently (theme/default root revert).
7. **versionCode**: ROM copy is 36. A /data update needs ≥ 36; when promoting, bump so a leftover /data copy does not shadow the OTA (the documented versionCode trap).
8. **APatch module shadows the OTA**: if path B is used, disable the module after the OTA that bakes the fork in (`reference_apatch_module_shadows_ota_vendor_files.md`).
9. **Network providers in the picker**: Recents/global search query every root on open; an Immich or SMB root that is slow or AWAY (off tailnet) will stall the picker unless the provider returns fast/empty (check `pixel-where` HOME vs AWAY).
10. **ImmichCloudMedia source is unknown** (`APPS_MANIFEST.md` row says `source unknown`, foreign signature `5efdda72…`) — it cannot be rebuilt or re-signed into the fork; reuse its idea, not its code.
11. **Gradle port drift**: crDroid merges upstream Lineage DocumentsUI changes each re-sync (last 2026-09-05); a Gradle fork outside the tree has to be rebased by hand.
