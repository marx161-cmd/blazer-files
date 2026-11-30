# 04 — The system picker contract of `com.android.documentsui`

Read-only study, 2026-11-27. Nothing built, run or changed. Builds on
`../FORK_SCOPE_20261120.md` (live phone facts: resolution table, signer, role without holder,
priority caps, RRO) and does not repeat it.

Path abbreviations used below:

- `DUI/` = `/home/comrade/homelab/crDroid/packages/apps/DocumentsUI/`
- `S/` = `DUI/src/com/android/documentsui/`
- `FW/` = `/home/comrade/homelab/crDroid/frameworks/base/`
- `PP/` = `/home/comrade/homelab/crDroid/packages/providers/MediaProvider/photopicker/src/com/android/photopicker/` (one targeted read, the file the 11-20 survey already cites)
- `CTS/` = `/home/comrade/homelab/crDroid/cts/`

`file:N` = line N. **[inferred]** = reasoned from the code but not read directly or not tested.

---

## 0. The short version

1. **Outside callers only need 3 things from this package.** (a) `.picker.PickActivity` with its four filters at priority 100. (b) `.picker.TrampolineActivity` (GET_CONTENT, priority 120) for the photo-picker split. (c) `.files.FilesActivity` and its aliases for VIEW root/directory, VIEW_DOWNLOADS, the launcher and crDroid's pinned shortcuts. Everything else in the manifest is internal (2 private providers, the service, the receivers) or optional (ArchivesProvider, ScopedAccessActivity).
2. **The result is small and exact.** Single pick: `setData(uri)`. Multi pick: `ClipData` only, no data. Grants by action: GET_CONTENT = READ. OPEN and CREATE = READ, WRITE and PERSISTABLE. OPEN_TREE = READ, WRITE, PERSISTABLE and PREFIX on a **tree** URI. The whole thing is one method: `S/picker/ActionHandler.java:532-577`.
3. **Two framework rules matter more than any UI.** (a) Provider roots are only trusted if the provider is exported, has `grantUriPermissions` and is guarded by `MANAGE_DOCUMENTS` (read and write). (b) The "blocked folder" rule for OPEN_TREE comes from the **provider** flag `FLAG_DIR_BLOCKS_OPEN_DOCUMENT_TREE`. The picker only has to obey it, plus one regex for EXTRA_INITIAL_URI.
4. **To keep images with the photo picker, keep the Trampoline.** Lift its 106 lines + 115 helper lines exactly as they are. The photo picker sends the user back by resolving `OPEN_DOCUMENT/OPENABLE/*/*`, so PickActivity must stay the single top-priority match for that intent. Note: `SPEC.md` §4.1 says "Strip Redirect". That contradicts what you want now, so change the spec.
5. **Three surprises in the stock code:**
   - `EXTRA_SHOW_ADVANCED` is **not** honoured by the picker.
   - crDroid added a `DOCUMENT_URI` extra to `BaseActivity`. Any app can launch any exported activity with it, and DocumentsUI then hands out a read grant to a VIEW handler of the caller's choice. That is a confused-deputy hole; do not copy it as it is.
   - OPEN_DOCUMENT grants WRITE even for read-only documents.

---

## 1. Manifest surface (`DUI/AndroidManifest.xml`)

`DUI/AndroidManifestLib.xml` (39 lines) holds only the uses-sdk line and a subset of the uses-permission lines, so it adds nothing.

### 1.1 Components

| # | Component (exact class) | Line | Exported | Filters (action / category / data, priority) | Other attributes | Who depends on it from outside |
|---|---|---|---|---|---|---|
| A | `.picker.TrampolineActivity` | 63-75 | true | GET_CONTENT / DEFAULT+OPENABLE / mimeType `*/*`, **priority 120** | `Theme.NoDisplay`, `android:featureFlag="com.android.documentsui.flags.redirect_get_content_ro"`, `visibleToInstantApps` | Every app's GET_CONTENT (wins at 120 over the photo picker's 105, see the survey). **Keep.** |
| B | `.picker.PickActivity` | 77-104 | true | OPEN_DOCUMENT, CREATE_DOCUMENT and GET_CONTENT, each DEFAULT+OPENABLE with `*/*` at priority 100. OPEN_DOCUMENT_TREE with DEFAULT only, no data, priority 100. | `LauncherTheme`, `visibleToInstantApps` | Every app. The role `SYSTEM_DOCUMENT_MANAGER` qualifies on OPEN_DOCUMENT+OPENABLE+`*/*` (survey §1). The photo picker resolves this exact intent to find us (`PP/MainActivity.kt:678-689`). CTS too. **Keep class + filters.** |
| C | `.files.LauncherActivity` | 106-111 | default (no filter, so not exported) | none | NoDisplay | Only via alias D |
| D | alias `.LauncherActivity` → C | 121-132 | true | MAIN / LAUNCHER + **APP_FILES** | label/icon | Launcher. `CATEGORY_APP_FILES` is how system UI finds "the files app" **[inferred: the users are in Settings/SystemUI, outside the allowed dirs]**. `Shared.LAUNCHER_TARGET_CLASS` toggles it (`S/base/Shared.java:145`, `S/PreBootReceiver.java:86-111`). Keep if Files mode stays. |
| E | `.files.FilesActivity` | 134-152 | true | MAIN; VIEW + DEFAULT + `vnd.android.document/root`; VIEW + DEFAULT + `vnd.android.document/directory` | `documentLaunchMode="intoExisting"` | Settings storage "Browse" / other apps opening a root or folder **[inferred caller]**. CTS `DocumentsClientTest.java:902-903` (VIEW root with `setPackage`). crDroid pinned file shortcuts (MAIN + `DOCUMENT_URI`, §4.6). Dynamic root shortcuts (`S/ShortcutsUpdater.java:128`). **Keep the class name**, or pinned shortcuts break. |
| F | alias `.ViewDownloadsActivity` → E | 154-162 | true, `enabled=@bool/handle_view_downloads_intent` (true, `DUI/res/values/config.xml:23`) | VIEW_DOWNLOADS / DEFAULT | toggled by PreBootReceiver (`S/PreBootReceiver.java:46-47,88-89`) | DownloadManager notification / "Downloads" launches (`DownloadManager.ACTION_VIEW_DOWNLOADS`) **[inferred caller]** |
| G | `.ScopedAccessActivity` | 164-172 | true | `android.os.storage.action.OPEN_EXTERNAL_DIRECTORY` / DEFAULT | translucent | Dead API. Only answers `RESULT_CANCELED` (`S/ScopedAccessActivity.java:37-38`). Can be dropped, or kept as a 10-line stub so old apps get a clean cancel. |
| H | `.inspector.InspectorActivity` | 113-118 | not exported | none | | internal |
| I | provider `.picker.LastAccessedProvider`, authority `com.android.documentsui.lastAccessed` | 174-177 | **false** | — | | internal only (no outside caller is possible) → may rename or drop |
| J | provider `.picker.PickCountRecordProvider`, authority `com.android.documentsui.pickCountRecord` | 179-182 | **false** | — | | internal, metrics only → drop |
| K | provider `.archives.ArchivesProvider`, authority `com.android.documentsui.archives` | 184-193 | true | `android.content.action.DOCUMENTS_PROVIDER` | `grantUriPermissions=true`, `permission=MANAGE_DOCUMENTS` | Has no roots (`queryRoots` returns empty, `S/archives/ArchivesProvider.java:90-94`), so it never shows in anyone's picker. An outside app only reaches it through URIs that DocumentsUI granted it (Files mode share/open of a file inside a zip; persisted grants). Optional. |
| L | receiver `.PackageReceiver` | 195-202 | true | PACKAGE_FULLY_REMOVED, PACKAGE_DATA_CLEARED, scheme `package` | | System broadcasts. Only purges I (`S/PackageReceiver.java:39-52`). |
| M | receiver `.roots.BootReceiver` | 204-209 | true, **enabled=false** | BOOT_COMPLETED | | none (disabled) |
| N | receiver `.PreBootReceiver` | 211-216 | true | PRE_BOOT_COMPLETED | | System at OTA/first boot. Reads the RRO bools `is_launcher_enabled` / `handle_view_downloads_intent` and enables or disables D/F. Forces the launcher icon off on S+ without `FEATURE_PC` (`S/PreBootReceiver.java:98-103`). |
| O | service `.services.FileOperationService` | 221-226 | **false** | — | `foregroundServiceType="dataSync"`, `android:process=":com.android.documentsui.services"` | internal only |
| — | `<application>` | 47-57 | | | `name=.DocumentsApplication`, `allowBackup=true`, `backupAgent=.prefs.BackupAgent`, `fullBackupOnly=false`, `crossProfile=true`, `enableOnBackInvokedCallback=false`, `appCategory=productivity`; meta-data `com.google.android.backup.api_key` (59-61) | BackupManager calls the agent (prefs only, `S/prefs/BackupAgent.java:68-92`). Optional. |

Only the GET_CONTENT and OPEN_DOCUMENT_TREE priorities really matter.

### 1.2 Permissions requested (`AndroidManifest.xml:24-45`)

How each one is granted (protection levels read from `FW/core/res/AndroidManifest.xml`) and whether the picker contract needs it:

| Permission | Granted via | Needed for the contract? | Used by |
|---|---|---|---|
| `MANAGE_DOCUMENTS` | `signature\|role` (`:3386`) → platform key | **Yes, core.** It is the read/write permission of every DocumentsProvider. It lets us grant URIs onward (`FW/services/core/java/com/android/server/uri/UriGrantsManagerService.java:1448-1466`) and call `findDocumentPath` on non-tree URIs (`FW/core/java/android/provider/DocumentsProvider.java:1331-1334`) | all provider access |
| `CACHE_CONTENT` | `signature\|role` (`:3402-3403`) | Soft. Only `ContentResolver.putCache/getCache` of the roots (`@SystemApi`, `FW/core/java/android/content/ContentResolver.java:3758-3780`; enforced at `FW/services/core/java/com/android/server/content/ContentService.java:1393-1396`) | `S/roots/ProvidersCache.java:389-434` |
| `QUERY_ALL_PACKAGES` | normal | Yes in practice: listing the "other apps" for GET_CONTENT; resolving provider packages **[inferred: package visibility]** | `S/sidebar/RootsFragment.java:588-601` |
| `HIDE_OVERLAY_WINDOWS` | normal | Yes (security): hides overlays over the picker and over the OPEN_TREE confirm dialog | `S/BaseActivity.java:197-199`, `S/picker/ConfirmFragment.java:115-117` |
| `REMOVE_TASKS` | `signature\|recents\|role` (`:4418`) | not found in use in `S/` (granted by the role definition) | — |
| `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_DATA_SYNC`, `WAKE_LOCK`, `POST_NOTIFICATIONS`, `START_FOREGROUND_SERVICES_FROM_BACKGROUND` (privapp-allowlisted) | | file operations only | service O |
| `INTERACT_ACROSS_USERS`, `MODIFY_QUIET_MODE` (both allowlisted) | | multi-user / work profile only | UserId*, quiet mode |
| `CHANGE_OVERLAY_PACKAGES` (allowlisted) | `signature\|privileged` | PreBootReceiver / ThemeOverlayManager only | N |
| `LOG_COMPAT_CHANGE`, `READ_COMPAT_CHANGE_CONFIG` | | Only on Android R. On S+ `shouldRestrictStorageAccessFramework` returns true without asking (`S/base/Shared.java:166-169`) | — |
| `READ_DEVICE_CONFIG` | `signature\|preinstalled` | ConfigStore flags only | — |
| `RECEIVE_BOOT_COMPLETED` | | BootReceiver (disabled) | M |

The privapp allowlist (`FW/data/etc/com.android.documentsui.xml:17-28`) lists 7 of these. A replacement must not request a privileged permission that is missing there; that matters once `ro.control_privapp_permissions` is enforcing. This device is on `log` (survey §2).

### 1.3 Outside references to the package name (framework side, searched)

- `FW/core/java/android/provider/DocumentsContract.java:276`: `PACKAGE_DOCUMENTS_UI` (hidden). No users of it found in `FW/` outside the definition.
- `FW/core/res/res/values/required_apps_managed_{device,profile,user}.xml:30/28/30`: the package must exist for managed provisioning.
- `FW/core/res/res/values/themes_device_defaults.xml:2697-2698`: `Theme.DeviceDefault.DocumentsUI` (public style id 0x010302e2). Usable, not required.
- `FW/data/etc/com.android.documentsui.xml`: privapp allowlist.
- The photo picker finds us **by intent resolution, not by name** (`PP/MainActivity.kt:678-689`). It then compares referrer host == our package (`:699-701`).
- No framework `config_*` names this package (searched `FW/` for documentsui, `PACKAGE_DOCUMENTS_UI`, `SYSTEM_DOCUMENT_MANAGER`). The role lives in PermissionController (survey §1).

---

## 2. Per-action contract

### 2.1 Common intake (all PickActivity actions)

| Input | Read at | Effect |
|---|---|---|
| action | `S/picker/PickActivity.java:322-333` | OPEN→`ACTION_OPEN`(3), CREATE→4, GET_CONTENT→5, OPEN_TREE→6, `com.android.documentsui.PICK_COPY_DESTINATION`→2 (internal, explicit only) (`S/base/State.java:59-65`, `S/base/Shared.java:68-69`) |
| `intent.getType()` | `PickActivity.java:319-320` | default accept mime is `*/*` if the type is null |
| `EXTRA_MIME_TYPES` (String[]) | `S/base/State.java:150-156` | **Replaces** the type entirely when present (the type is then ignored for filtering) |
| `CATEGORY_OPENABLE` | `PickActivity.java:345-348` | `openableOnly` for OPEN/GET_CONTENT/CREATE. Virtual docs are disabled when set (`S/picker/Config.java:71-76`). |
| `EXTRA_ALLOW_MULTIPLE` | `PickActivity.java:335-338` | only for OPEN and GET_CONTENT |
| `EXTRA_LOCAL_ONLY` | `S/BaseActivity.java:583` | roots without `Root.FLAG_LOCAL_ONLY` are hidden (`S/roots/ProvidersAccess.java:123-126`) |
| `DocumentsContract.EXTRA_EXCLUDE_SELF` | `S/BaseActivity.java:835-851`, `S/sidebar/RootsFragment.java:306-309` | hides every provider authority of the calling package (via `GET_PROVIDERS`), and hides the caller in the "apps" list |
| `DocumentsContract.EXTRA_INITIAL_URI` (Parcelable Uri) | `S/picker/ActionHandler.java:176-203` | Root URI: open that root. Document or tree URI: build the stack via `findDocumentPath`; if the top is not a directory, pop one (`S/AbstractActionHandler.java:857-900`). An archive URI is ignored (`:863-866`). The restriction check is in §2.6. It is used for **every** picker action, not only the three the API doc lists. Gated by `feature_launch_to_document=true` (`DUI/res/values/config.xml:66`). |
| `DocumentsContract.EXTRA_PROMPT` | `PickActivity.java:374-398` | drawer title. An int resource id is tried first (internal), then a String. Defaults: "Open" for OPEN/GET_CONTENT/OPEN_TREE, "Save" for CREATE. |
| `Intent.EXTRA_TITLE` | `PickActivity.java:259-262` | CREATE only: initial file name in SaveFragment |
| `Intent.EXTRA_CONTENT_QUERY` | `S/BaseActivity.java:380`, `S/queries/SearchViewManager.java:182-191` | OPEN/GET_CONTENT only: pre-fills and runs a search (CTS `testGetContentWithQuery_matchingFileShowing`) |
| `DocumentsContract.EXTRA_EXCLUDED_USERS` (`@SystemApi`) | `PickActivity.java:340-344,558-590` | multi-user only; the caller needs `INTERACT_ACROSS_USERS(_FULL)` |
| `Intent.EXTRA_PACKAGE_NAME` | `S/base/Shared.java:237-272` | **Callers signed with the platform key** can override the "calling package". That covers Termux on this phone. It changes last-accessed and exclude-self. |
| `DocumentsContract.EXTRA_SHOW_ADVANCED` | only copied in `S/files/LauncherActivity.java:57-59` | **Not honoured by the picker.** Device storage is always listed; `Root.FLAG_ADVANCED` is only read by `S/ShortcutsUpdater.java:93-96`. |
| `com.android.documentsui.benchmark` | `S/BaseActivity.java:1181` | test only, from `BENCHMARK_TESTING_PACKAGE` |
| `"DOCUMENT_URI"` + `"DOCUMENT_MIME"` (crDroid) | `S/BaseActivity.java:177-192` | see §4.6, a security problem |
| incoming `FLAG_GRANT_*` | — | ignored. Only `openRoot(ResolveInfo)` strips them before forwarding (`S/picker/ActionHandler.java:369-376`). |

Calling-package identity comes from `Activity.getCallingPackage()`. That is the package of the `resultTo` activity, so it survives `FLAG_ACTIVITY_FORWARD_RESULT` hops (`FW/services/core/java/com/android/server/wm/ActivityClientController.java:762-770`). The **referrer**, however, stays the trampolining package unless the uids match (`FW/services/core/java/com/android/server/wm/ActivityStarter.java:1132-1160`). **[inferred]** With `am start` (no result requested) `getCallingPackage()` is null, so last-accessed and exclude-self cannot be tested from the shell; use the probe app (§7).

Window: `setHideOverlayWindows(true)` on every activity (`S/BaseActivity.java:197-199`).

### 2.2 Starting location (no EXTRA_INITIAL_URI, or it failed)

Order: 1. restored state. 2. INITIAL_URI. 3. last accessed for the calling package (`S/picker/ActionHandler.java:124-155,257-284`), skipped if its top is a restricted path (`:277-279`). 4. per-action default (`:315-330`):

- CREATE → "home" = `@string/default_root_uri`. The stock value is the Downloads root (`DUI/res/values/config.xml:44`); the Lineage RRO changes it to `externalstorage/root/primary` (survey). If it is not a valid root, the code falls back to Downloads (`S/base/Shared.java:308-318`).
- OPEN_TREE → `com.android.externalstorage.documents` root `primary` (`S/AbstractActionHandler.java:952-955`, `S/base/Providers.java:30-31`). A root without `FLAG_SUPPORTS_IS_CHILD` also falls back here (`:902-915`).
- OPEN / GET_CONTENT → the synthetic **Recents** root (`:961-964`). Recents is shown as a grid when the accept mimes are visual (`S/picker/PickActivity.java:429-438`).
- PICK_COPY_DESTINATION → home, never last-accessed (`S/picker/ActionHandler.java:162-174`).

### 2.3 Which roots are offered (`S/roots/ProvidersAccess.java:77-167`)

Exclusion rules, applied per root:

- trash for OPEN/GET_CONTENT/OPEN_TREE
- for CREATE (and copy destination) without `Root.FLAG_SUPPORTS_CREATE`
- for OPEN_TREE without `FLAG_SUPPORTS_IS_CHILD`, and Recents for OPEN_TREE
- localOnly && !`FLAG_LOCAL_ONLY`
- `FLAG_EMPTY` for OPEN and GET_CONTENT (**not** for CREATE/OPEN_TREE)
- other-user roots unless cross-profile
- no MIME overlap in either direction between `Root.COLUMN_MIME_TYPES` (newline-separated, `S/base/RootInfo.java:249-250`) and the accept mimes
- authority in `excludedAuthorities`

The match function is `S/base/MimeTypes.java:157-205`: `*/*` matches everything, `type/*` is a prefix match, otherwise exact. A null filter list matches, a null test fails.

### 2.4 Which documents are pickable (`S/picker/Config.java:36-80`)

- Directories are always enabled (navigable), never selectable.
- CREATE: a document needs `FLAG_SUPPORTS_WRITE` to be enabled. It is then picked as an overwrite target.
- OPEN / GET_CONTENT / CREATE: a virtual doc is disabled if `openableOnly`.
- Everything else: `mimeMatches(acceptMimes, doc.mimeType)`.
- OPEN_TREE and copy destination: nothing is selectable.
- Hidden files (name starting with `.`) are filtered unless the user turns them on (`S/base/FilteringCursorWrapper.java:74-85`).
- "Photo picking" (every accept mime is `image/*`) also filters the listing to dirs + `image/*` (`S/DirectoryLoader.java:62-63,200-202`, `S/base/State.java:174-185`).

### 2.5 What is returned — `S/picker/ActionHandler.java:532-577` (the single place)

| Action | Success path | Result Intent | Grant flags on the result |
|---|---|---|---|
| OPEN_DOCUMENT, 1 doc | `PickActivity.onDocumentPicked` → `finishPicking(doc.getDocumentUri())` (`S/picker/PickActivity.java:476-486`) | `setData(content://<authority>/document/<docId>)` (`S/base/DocumentInfo.java:362-367`) | READ \| WRITE \| PERSISTABLE (`:569-573`). WRITE is set **even for read-only docs**; the provider enforces this later. |
| OPEN_DOCUMENT, n>1 | `onDocumentsPicked` (`PickActivity.java:494-516`) | `ClipData(label=null, mimeTypes=acceptMimes, items…)`, **no `setData`** (`:540-547`) | same |
| GET_CONTENT, 1 / n | same as OPEN | same shape | **READ only** (`:557-558`), not persistable |
| CREATE_DOCUMENT, new | SaveFragment → `saveDocument(mime, name)` → `DocumentsContract.createDocument(cwd, intent.getType(), name)` (`S/picker/CreatePickedDocumentTask.java:73-83`, `S/DocumentsAccess.java:152-160`) | `setData(<uri the provider returned>)`. The provider may rename; the name is not checked. On null: a "save error" snackbar and **no result** (the activity stays). | READ \| WRITE \| PERSISTABLE |
| CREATE_DOCUMENT, overwrite | tap an enabled file → `setReplaceTarget` → Save → confirm dialog (`feature_overwrite_confirmation=true`, `S/picker/ActionHandler.java:493-505`, `S/picker/ConfirmFragment.java:72-84`) | `setData(existing doc uri)`. **The file is not truncated by the picker**; the caller writes. | READ \| WRITE \| PERSISTABLE |
| OPEN_DOCUMENT_TREE | pick button → confirm dialog "Allow <app> to access <dir>" (`S/picker/ConfirmFragment.java:85-107`) | `setData(buildTreeDocumentUri(authority, docId))` = `content://<auth>/tree/<docId>` (`S/base/DocumentInfo.java:373-378`) | READ \| WRITE \| PERSISTABLE \| **PREFIX** (`:559-563`) |
| PICK_COPY_DESTINATION (internal) | `pickDocument` (`:443-446`) | `setData(derivedUri)` + extras `com.android.documentsui.STACK`, `com.android.documentsui.OPERATION_TYPE` (`:564-568`) | none |
| Cancel / back | `cancelPicking` → `RESULT_CANCELED`, null data (`:508-519`); Back → `RESULT_CANCELED` (Activity default) | — | — |
| User picks "another app" (GET_CONTENT drawer) | `openRoot(ResolveInfo)` (`:357-392`) | The original intent is re-sent to that app with grant flags stripped, plus `FORWARD_RESULT|PREVIOUS_IS_TOP`. The other app answers the caller directly; we `finish()`. | whatever the other app sets |

Ordering side effect: before every success or cancel, the stack is saved for the calling package (`SetLastAccessedStackTask`, `:508-530`). Before returning, a cross-user check (`PickActivity.java:518-525`).

Why the grants work: the result is delivered from our uid. The framework checks that **we** hold access to each URI (MANAGE_DOCUMENTS = the provider's read/write permission) and that the provider has `grantUriPermissions` (`FW/.../UriGrantsManagerService.java:1435-1466`). The grants cover ClipData items as well as data **[inferred: standard Intent grant handling]**.

### 2.6 Blocked trees and restricted paths

- `restrictScopeStorage` is **always true** on S+ (`S/base/Shared.java:166-169`, set at `S/BaseActivity.java:585`).
- OPEN_TREE: if the current directory has `Document.FLAG_DIR_BLOCKS_OPEN_DOCUMENT_TREE`, the "Use this folder" button is disabled with an overlay and snackbar (`S/picker/PickDirectoryFragment.java:60-70,182-207`). A header message offers "create new folder" (`S/dirlist/Message.java:189-196`). Flag read at `S/base/DocumentInfo.java:336-342`.
- Who sets the flag: `FileSystemProvider` builds it from `shouldBlockDirectoryFromTree` (`FW/core/java/com/android/internal/content/storage/FileSystemProvider.java:784-785`). ExternalStorageProvider blocks the **storage root**, `/Download`, `/Android` and hidden/restricted dirs (`FW/packages/ExternalStorageProvider/src/com/android/externalstorage/ExternalStorageProvider.java:393-430`). It hides `Android/data|obb|sandbox` and everything below them (`:312-378`). USB volumes are exempt (`:398-401`). The Downloads provider root sets the same flag **[inferred; DownloadProvider is outside the allowed dirs]**.
- Picker-side extra check, because ESP only hides the top dirs: `EXTRA_INITIAL_URI` (or the restored last stack) on authority `com.android.externalstorage.documents` whose path matches `^/Android/(?:data|obb|sandbox).*` (case-insensitive) is ignored, and the picker falls back to the default location (`S/picker/ActionHandler.java:97-98,218-255,277-279`). An unparsable doc id also counts as restricted (`:247-250`).
- CTS: `testRestrictStorageAccessFrameworkEnabled_blockFromTree`, `testScopeStorageAtInitLocation{RootWithDot,AndroidData,AndroidObb}_blockFromTree`, `testOpenDocumentTreeWithScopedStorage` (§7.3).

---

## 3. Talking to other providers

### 3.1 Discovery (`S/roots/ProvidersCache.java`)

- **Enumerate:** `pm.queryIntentContentProviders(new Intent("android.content.action.DOCUMENTS_PROVIDER"), 0)`, per user (`:604-616`). Fan-out runs on 10 threads. It waits 5 s on the first load and 15 s later, then proceeds without the stragglers (`:99-102,618-640`).
- **Stopped packages** (`ApplicationInfo.FLAG_STOPPED`) are skipped on the first pass and loaded lazily on UI interaction (`:682-694,309-336`).
- **Trust gate per authority (`:351-371`, mirroring `FW/core/java/android/provider/DocumentsProvider.java:180-182`):** the provider is resolved via `resolveContentProvider(GET_META_DATA)`. It must be `exported`, have `grantUriPermissions`, and have `readPermission == writePermission == MANAGE_DOCUMENTS`. Anything else is ignored.
- **Query:** `acquireUnstableContentProviderClient(authority)` with an ANR timeout (`S/DocumentsApplication.java:99-108`). Then `client.query(DocumentsContract.buildRootsUri(authority), null projection)` (`ProvidersCache.java:405-413`).
- **Root columns read** (`S/base/RootInfo.java:232-246`): `COLUMN_ROOT_ID, COLUMN_FLAGS, COLUMN_ICON, COLUMN_TITLE, COLUMN_SUMMARY, COLUMN_DOCUMENT_ID, COLUMN_AVAILABLE_BYTES, COLUMN_MIME_TYPES, COLUMN_QUERY_ARGS`.
- **Root flags understood** (`RootInfo.java:388-438`): `FLAG_SUPPORTS_IS_CHILD` (needed for OPEN_TREE), `FLAG_SUPPORTS_CREATE` (CREATE), `FLAG_SUPPORTS_RECENTS`, `FLAG_SUPPORTS_SEARCH`, `FLAG_LOCAL_ONLY`, `FLAG_EMPTY`, `FLAG_SUPPORTS_EJECT`, `FLAG_HAS_SETTINGS`, `FLAG_REMOVABLE_SD/USB`, `FLAG_ADVANCED` (shortcuts only).
- **Query args understood:** `COLUMN_QUERY_ARGS` containing `android:query-arg-mime-types` or `android:content-arg-limit` turns on mime-search and the result limit (`:408-418`).
- **Special-cased authorities:** externalstorage, downloads, media, mtp, bugreport (`S/base/RootInfo.java:251-291`, `S/base/Providers.java:28-63`). The media "Documents" root mimes are replaced by a document list (`RootInfo.java:276-280`).
- **Roots cache:** results are stored in the system process with `ContentResolver.putCache(rootsUri, Bundle)` (needs CACHE_CONTENT). An empty result is not cached except for mtp and archives (`:94-98,388-434`). The system invalidates the cache on `notifyChange(rootsUri)`.
- **Roots observer:** `registerContentObserver(buildRootsUri(authority), notifyForDescendants=true, …)` once per authority (`:381-385`). `onChange(uri)` re-queries **that** authority (`:206-226`). A provider must `notifyChange(DocumentsContract.buildRootsUri(auth))` when its roots change (Termux, Plenum, the Immich/SMB providers).
- **Synthetic roots:** Recents (`FLAG_LOCAL_ONLY|FLAG_SUPPORTS_IS_CHILD|FLAG_SUPPORTS_SEARCH`, `:139-155`) and Trash (only with the trash flag, `:163-179`).

### 3.2 Listing / search / recents

- **Children:** `client.query(buildChildDocumentsUri(auth, docId) or buildSearchDocumentsUri(...), projection=null, queryArgs Bundle, CancellationSignal)` (`S/AbstractActionHandler.java:1066-1072`, `S/DirectoryLoader.java:234-263`). `queryArgs` carries sort (`QUERY_ARG_SORT_COLUMNS/DIRECTION`, `S/sorting/SortModel.java:237-266`). If the returned cursor's extras contain `QUERY_ARG_SORT_COLUMNS`, local sorting is skipped (`DirectoryLoader.java:205-212`). Paging args come only from debug flags.
- **Document columns read** (`S/base/DocumentInfo.java:164-188`): `COLUMN_DOCUMENT_ID, COLUMN_MIME_TYPE, COLUMN_DISPLAY_NAME, COLUMN_LAST_MODIFIED, COLUMN_FLAGS, COLUMN_SUMMARY, COLUMN_SIZE, COLUMN_ICON`. Each cursor is wrapped with the synthetic columns authority/root id/user id (`S/roots/RootCursorWrapper.java`).
- **Document flags understood** (`S/base/DocumentInfo.java:261-354`, `S/dirlist/SelectionMetadata.java`): `FLAG_DIR_SUPPORTS_CREATE`, `FLAG_DIR_BLOCKS_OPEN_DOCUMENT_TREE`, `FLAG_DIR_PREFERS_LAST_MODIFIED`, `FLAG_SUPPORTS_WRITE`, `_DELETE`, `_RENAME`, `_COPY`, `_MOVE`, `_REMOVE`, `_THUMBNAIL`, `_METADATA`, `_SETTINGS`, `_TRASH/_RESTORE` (trash flag), `FLAG_VIRTUAL_DOCUMENT`, `FLAG_PARTIAL`, `FLAG_WEB_LINKABLE`. The picker needs WRITE, VIRTUAL, BLOCKS_OPEN_DOCUMENT_TREE, DIR_SUPPORTS_CREATE (enables Save, `S/picker/SaveFragment.java:236-238`) and THUMBNAIL. The rest is Files mode.
- **Recents:** for every matching root with `FLAG_LOCAL_ONLY && FLAG_SUPPORTS_RECENTS`, `buildRecentDocumentsUri(auth, rootId)`, at most 64 docs per root, older than 45 days dropped, directories dropped (`S/RecentsLoader.java:40-46,72-83,99-105`). At most 4 parallel queries; the first pass waits 500 ms (`S/MultiRootDocumentsLoader.java:75-81,167`). The merged cursor gets `EXTRA_LOADING=true` until all roots answered (`:256-258`). Recents strips DELETE/REMOVE/MOVE from flags (`:387-389`). **Only local-only roots are asked**, so a network provider without `FLAG_LOCAL_ONLY` never slows Recents. This is the opposite of survey risk 9; that risk only holds if the provider sets LOCAL_ONLY.
- **Global search:** local-only + `FLAG_SUPPORTS_SEARCH` roots, minus the storage root (`S/GlobalSearchLoader.java:68-87`). Uses `buildSearchDocumentsUri(auth, rootId, "")` with `QUERY_ARG_DISPLAY_NAME` / `QUERY_ARG_MIME_TYPES` / `QUERY_ARG_LAST_MODIFIED_AFTER` / `QUERY_ARG_FILE_SIZE_OVER` / `QUERY_ARG_EXCLUDE_MEDIA=true` / `ContentResolver.QUERY_ARG_LIMIT` (`:101-111`, `S/queries/SearchChipViewManager.java:194-210`, `S/loaders/SearchLoader.kt:282-310`).

### 3.3 Cursor extras and notifications

- **Extras:** `EXTRA_INFO` / `EXTRA_ERROR` (String) are shown as a header, error first, with info/alert icons. `EXTRA_LOADING` (bool) shows a spinner and keeps the loader alive (`S/Model.java:143-152`, `S/dirlist/Message.java:175-196`). Missing extras = not loading. ArchivesProvider is the reference producer (`S/archives/ArchivesProvider.java:108-130`).
- **Observer:** `cursor.registerContentObserver(observer)` on every listing cursor (`S/DirectoryLoader.java:192`, `S/MultiRootDocumentsLoader.java:475`). Any `notifyChange` on the cursor's notification URI triggers a reload. A provider must `setNotificationUri` and notify when `EXTRA_LOADING` ends. That is the documented "loading → notify → re-query" protocol (`ArchivesProvider.java:117-120`). The file-op copy job does the same wait-on-loading loop (`S/services/CopyJob.java:853-860`).

### 3.4 Thumbnails, icons, virtual files, typed streams

- **Thumbnails:** only if `FLAG_SUPPORTS_THUMBNAIL` and (grid mode or visual mime) (`S/dirlist/IconHelper.java:201-204`). Call: `DocumentsContract.getDocumentThumbnail(client, uri, Point size, CancellationSignal)` (`S/ThumbnailLoader.java:107-126`). In the framework that is `ContentResolver.loadThumbnail` → `openTypedAssetFile(uri, "image/*", {EXTRA_SIZE: Point})`, honouring `EXTRA_ORIENTATION` in the AFD extras (`FW/core/java/android/provider/DocumentsContract.java:1423`, `FW/core/java/android/content/ContentResolver.java:4170-4177`). Cached by (uri, user, size, lastModified).
- **Doc icons:** `COLUMN_ICON` is a drawable id in the provider's package; otherwise a MIME icon. Root icons are loaded the same way (`RootInfo.java`, `IconUtils`).
- **Virtual files:** the picker returns them unless `CATEGORY_OPENABLE` (`Config.java:71-76`). The caller then uses `getStreamTypes` / `openTypedAssetFileDescriptor` directly with the provider; DocumentsUI plays no part (CTS `testOpenVirtual`, `DocumentsClientTest.java:292-327`). DocumentsUI itself uses typed streams only when copying virtual files (`S/services/CopyJob.java:442,596`) and for clip MIME descriptions (`S/base/DocumentInfo.java:476-490`).
- **Create:** `DocumentsContract.createDocument(client, parentUri, mime, name)` (`S/DocumentsAccess.java:152-160`). Other provider calls (rename, delete, move, copy, eject, `isChildDocument`, `findDocumentPath`, metadata) are Files mode, except `findDocumentPath`, which the picker needs for EXTRA_INITIAL_URI and last-accessed stacks (`S/LoadDocStackTask.java:80-84`). It requires MANAGE_DOCUMENTS for non-tree URIs (`FW/.../DocumentsProvider.java:1331-1334`).

---

## 4. Things that call INTO this package

| # | Entry point | Outside caller? | Notes |
|---|---|---|---|
| 4.1 | `content://com.android.documentsui.lastAccessed/lastAccessed/<pkg>` (query/insert/call `purge`, `purgePackage`, `closeDatabase`) | **No**: `exported=false` (`AndroidManifest.xml:174-177`). Only our own `LastAccessedStorage` (`S/picker/LastAccessedStorage.java:58-90`) and `PackageReceiver`. | DB `lastAccess.db` v6, table (package_name PK, stack BLOB via DurableUtils, timestamp, external) (`S/picker/LastAccessedProvider.java:85-117`). A replacement may store this anywhere; the stock DB is wiped on upgrade anyway (`:111-116`). |
| 4.2 | `content://com.android.documentsui.pickCountRecord/...` | **No** (not exported). Metrics only. | drop |
| 4.3 | `com.android.documentsui.archives` DocumentsProvider | **Indirect only**: holders of grants DocumentsUI gave out (Files mode open/share of an entry inside a zip). No roots, so it is never listed (§1.1 K). Its `call` methods `acquireArchive` / `releaseArchive` are internal (`S/archives/ArchivesProvider.java:65-82,253-283`). | Note: `Providers.isSystemProvider` treats any authority starting with `com.android.documentsui` as system (`S/base/Providers.java:59-63`). |
| 4.4 | `FileOperationService` intents (`EXTRA_OPERATION`, `EXTRA_JOB_ID`, `EXTRA_SRC_LIST`=`com.android.documentsui.SRC_LIST`, cancel) | **No** (`exported=false`). Own notifications' PendingIntents only. Progress broadcast `com.android.documentsui.action.PROGRESS` with `setPackage(self)` (`S/services/FileOperationService.java:73,642-647`), received by `S/JobPanelController.kt:332`. | internal; rewrite freely |
| 4.5 | Clipboard: `ClipboardManager.setPrimaryClip` with doc URIs + description extra `clipper:opType` (`S/clipping/RuntimeDocumentClipper.java:55,198,214,259`); "jumbo" clips >500 URIs go to a file store (`:119-160`, `S/base/Shared.java:135`) | **Inbound: no.** Paste only reads our own clip format. Outbound: other apps can see the clip URIs, but grants only come via `ClipData` grant rules **[inferred]**. | Files mode only |
| 4.6 | `FilesActivity` / any `BaseActivity` with String extras `DOCUMENT_URI` + `DOCUMENT_MIME` (crDroid commit `12dabaa77` "add feature for adding shortcuts to launcher") | **Yes**: the launcher fires pinned shortcuts built in `S/AbstractActionHandler.java:733-748` (explicit `FilesActivity`, `ACTION_MAIN`). | `S/BaseActivity.java:177-192` builds `VIEW(uri, mime)` with `FLAG_GRANT_READ_URI_PERMISSION | NEW_TASK | MULTIPLE_TASK` and starts it **for any caller**. PickActivity and FilesActivity are exported, so any app can name an arbitrary content URI and a MIME only its own activity handles. DocumentsUI (holding MANAGE_DOCUMENTS) then grants that app read access. **[inferred, not tested]** A replacement must keep the shortcut format working (or migrate the shortcuts). Accept it only on FilesActivity, and only for URIs the app itself created a shortcut for (e.g. a signed token), never on PickActivity. |
| 4.7 | `PackageReceiver` (PACKAGE_FULLY_REMOVED / DATA_CLEARED) | system broadcast | purge last-accessed (4.1). Keep the idea. |
| 4.8 | `PreBootReceiver` (PRE_BOOT_COMPLETED) | system | sets component state of the launcher alias / ViewDownloads from RRO bools (§1.1 N) |
| 4.9 | Backup agent `.prefs.BackupAgent` | BackupManager | prefs only (`S/prefs/BackupAgent.java:50-92`); optional |
| 4.10 | Shortcuts (`ShortcutManager` dynamic, roots as `ACTION_VIEW` on FilesActivity, `S/ShortcutsUpdater.java:93-128`) | launcher | Files mode |
| 4.11 | Photo picker → us | **Yes** | `PP/MainActivity.kt:616-635`: it re-sends the unmodified GET_CONTENT intent with `FORWARD_RESULT|PREVIOUS_IS_TOP` and `setComponent(<resolution of OPEN_DOCUMENT/OPENABLE/*/*>)`. It does this for non-media types automatically, and when the user taps "Browse". See §5. |
| 4.12 | Explicit `setPackage("com.android.documentsui")` VIEW root (CTS) and VIEW_DOWNLOADS / VIEW root / directory | Settings, DownloadManager UI, other apps **[inferred callers]** | §1.1 E/F; handling in `S/files/ActionHandler.java:519-642` (EXTRA_STACK → root URI → roots URI (first root) → document URI → VIEW_DOWNLOADS → home). Note: an unknown root makes FilesActivity `finish()` on resume (`S/files/FilesActivity.java:388-399`). |
| 4.13 | Outbound intents we fire that providers listen for | — | `DocumentsContract.ACTION_MANAGE_DOCUMENT` for APK/partial files in Downloads (`S/AbstractActionHandler.java:539-583`), `ACTION_DOCUMENT_SETTINGS` (`S/files/ActionHandler.java:308`), `ACTION_DOCUMENT_ROOT_SETTINGS` (`:166`), `ACTION_QUICK_VIEW` (`S/files/QuickViewIntentBuilder.java:117`). VIEW of a picked doc grants READ (+WRITE if `FLAG_SUPPORTS_WRITE`) (`S/AbstractActionHandler.java:587-597`). Files mode only. |

---

## 5. The photo-picker redirect (`S/picker/TrampolineActivity.kt`, 106 lines; `S/util/ComponentUtils.kt`, 115 lines)

### 5.1 Exact rule

1. The Trampoline adds `FORWARD_RESULT | PREVIOUS_IS_TOP` to the incoming intent (`TrampolineActivity.kt:39-42`).
2. **Find the photo picker** (`ComponentUtils.kt:35-77`):
   - If `SdkExtensions.getExtensionVersion(R) < 2` → none.
   - Resolve `MediaStore.ACTION_PICK_IMAGES` + DEFAULT → package P.
   - Resolve `GET_CONTENT` with `setType(intent.type)` and `setPackage(P)` → component C.
   - C must be enabled (an explicit ENABLED setting, or DEFAULT with the manifest `enabled`), else none (`:79-115`).
3. If there is no C → forward to `PickActivity` (`setClass`, `startActivity`, `finish`) (`TrampolineActivity.kt:45-50,66-70`).
4. If `referrer.host == C.packageName` (the user came *from* the photo picker) → PickActivity (`:54-58`).
5. Otherwise `shouldForwardIntentToPhotopicker` (`:73-100`). Media means the mime starts with `image/` or `video/` (`:102-106`):
   - action != GET_CONTENT → false
   - type not media **and** type != `*/*` → false (e.g. `audio/*`, `application/pdf`, null)
   - type == `*/*` and no `EXTRA_MIME_TYPES` → false
   - no `EXTRA_MIME_TYPES` → true iff the type is media
   - else → true iff `EXTRA_MIME_TYPES` is non-empty and **all** entries are media. The type is not considered here, so `image/*` + `{video/*, audio/*}` → DocumentsUI.
6. If true: `intent.setComponent(C); startActivity; finish` (`:60-63`). Else PickActivity.

The activity only exists if aconfig `redirect_get_content_ro` is on (manifest `android:featureFlag`, line 67). It is on here (survey).

### 5.2 The photo picker's side (`PP/MainActivity.kt`)

- Its GET_CONTENT filter has higher priority than ours for media; it also matches `*/*` (comment `:172-176`). Survey: priority 105.
- On GET_CONTENT it reroutes to DocumentsUI unless the referrer is DocumentsUI or it can handle the mimes (`:653-668`).
- The DocumentsUI component = `resolveActivity(OPEN_DOCUMENT + OPENABLE + */*)` (`:678-689`). "Referred by DocumentsUI" = `referrer.host ==` that component's package (`:699-701`).
- The reroute keeps the intent unchanged, adds `FORWARD_RESULT|PREVIOUS_IS_TOP` and starts it as the process owner user (`:616-626`).

### 5.3 What a replacement must do so that images stay with the photo picker

1. Ship `.picker.TrampolineActivity` with **the same filter at priority 120** and lift the logic **verbatim** (incl. the enabled-component check and the referrer check). Dropping the `android:featureFlag` attribute is fine (always on).
2. Keep `.picker.PickActivity` as the **unique top** match for `OPEN_DOCUMENT/OPENABLE/*/*` (priority 100 > MiXplorer/App Manager/Material Files at 0, survey). If it ties, `resolveActivity` returns the system ResolverActivity. The photo picker would then forward into the chooser, and its referrer check would compare against `android` **[inferred from resolveActivity semantics]**.
3. PickActivity must accept `GET_CONTENT` when launched **explicitly** (the photo picker sets the component), with any media type, and must **not** bounce it back. It does not pass through the Trampoline, so this holds automatically as long as the redirect stays out of PickActivity.
4. Our package name must stay `com.android.documentsui` and our referrer must be our package. When we forward to the photo picker ourselves (step 6 above, or a drawer "Photos" entry), we must start it from our own activity. Then `getReferrer()` = us and the photo picker does not reroute (`PP/MainActivity.kt:661-665`).
5. Do not list the photo picker as a GET_CONTENT "app" root (stock hides the ACTION_PICK_IMAGES package, `S/sidebar/RootsFragment.java:591-623`).
6. Side note: even without the Trampoline, images would still end at the photo picker (105 > 100) and non-media `*/*` would bounce back through the photo picker's reroute. The Trampoline only removes that extra hop. Keeping it is still the safe, exact option.
7. `ACTION_PICK_IMAGES` is never ours (survey risk 3).

---

## 6. What to lift vs rewrite

Apache-2.0: keep the license headers on lifted files and add a NOTICE entry.

### 6.1 Lift nearly as-is

| Code | Lines | Depends on | Effort |
|---|---|---|---|
| `S/picker/TrampolineActivity.kt` | 106 | `PickActivity` class ref, `getPhotopickerGetContentComponentNameForType` | copy; change the PickActivity reference to ours |
| `S/util/ComponentUtils.kt` | 115 | `SharedMinimal.DEBUG`, `TrampolineActivity.TAG` | copy; inline the DEBUG const |
| `S/base/MimeTypes.java` `mimeMatches` family | 157-205 (≈50) | none | copy (the rest of the file is constants and type lists) |
| `S/picker/Config.java` (`canSelectType` / `isDocumentEnabled`) | 81 | `ActivityConfig` (54), `State`, `MimeTypes` | port to ~30 lines of Kotlin, or copy with a tiny State |
| `S/roots/ProvidersAccess.java` `getMatchingRoots` + `getDefaultRoot` | 77-182 (≈105) | `RootInfo`, `State`, `MimeTypes`, `UserId` | port; drop the user/trash parts |
| `S/picker/ActionHandler.java` `onPickFinished` (532-577), `launchToInitialUri` + `shouldPreemptivelyRestrictRequestedInitialUri` + `PATTERN_RESTRICTED_INITIAL_PATH` (97-98, 176-255), `loadDefaultLocation` (315-330), `openRoot(ResolveInfo)` (357-392) | ≈190 of 598 | `FileUtils.getPathFromStorageDocId` (`S/util/FileUtils.java`, 80), `State`, `Shared` | **The contract core.** Copy these method bodies into the Kotlin shell. |
| `S/picker/PickActivity.java` `includeState` (316-359), `getDrawerTitle` (374-398), `onDocumentPicked/onDocumentsPicked` (469-516) | ≈110 of 591 | State, DocumentInfo | port |
| `S/BaseActivity.java` `getState` (569-607) + `getExcludedAuthorities` (835-851) + `setHideOverlayWindows` (197-199) | ≈60 of 1248 | | port |
| `S/base/Shared.java` `getCallingPackageName` / `isTrustedSystemSignature` / `getCallingAppName` / `shouldRestrictStorageAccessFramework` / `getDefaultRootUri` | ≈100 of 399 | `R.string.anonymous_application`, `R.string.default_root_uri` | copy. Keep the `default_root_uri` resource name, because the RRO overrides it. |
| `S/picker/ConfirmFragment.java` OPEN_TREE branch (85-107) | ≈25 | | rewrite the UI, keep: tree URI from `getTreeDocumentUri`, an explicit Allow step, `setHideOverlayWindows(true)` |
| `S/roots/ProvidersCache.java` `loadRootsForAuthority` (342-437) + the trust gate + discovery (604-616) + stopped handling (682-694) | ≈150 of 769 | Guava Multimap, LocalBroadcastManager, `UserId`, `RootInfo`, `ArchivesProvider` | port to Kotlin (or a Kotlin provider bridge feeding Rust). Keep the putCache/getCache and roots-observer behaviour. |
| `S/base/RootInfo.java` `fromRootsCursor` + flag accessors | ≈120 of 555 | R/IconUtils for icons | rewrite as a small data class |
| `S/base/DocumentInfo.java` `updateFromCursor`, `getDocumentUri`, `getTreeDocumentUri`, flag accessors | ≈120 of 503 | `DocumentsApplication`, `RootCursorWrapper` | rewrite as a small data class |
| `S/files/ActionHandler.java` `initLocation` + `launchToStackLocation/Root/Document/Downloads` | 519-642 (≈120) of 722 | AbstractActionHandler load* helpers | port, if Files mode stays in this package |
| `S/PackageReceiver.java` | 54 | LastAccessedProvider | rewrite against our own store |
| `S/PreBootReceiver.java` | 114 | `ThemeOverlayManager` (hidden `OverlayManager`) | lift only if the launcher icon / VIEW_DOWNLOADS toggles must stay RRO-driven |
| `S/ScopedAccessActivity.java` | 40 | — | lift as a stub or drop |

Total of real contract logic: about **1,100–1,300 lines** of Java/Kotlin. Much of that is method bodies, not whole classes.

### 6.2 Cheaper to rewrite or drop

- `BaseActivity` (1248), `AbstractActionHandler` (1259), `Injector`, `DirectoryFragment`, `Model`, the loaders (`DirectoryLoader`, `MultiRootDocumentsLoader`, `RecentsLoader`, `GlobalSearchLoader`, `loaders/*.kt`), `sidebar/` (3,372), `dirlist/` (7,741), `queries/` (2,967). This is UI and state glue, tangled together. Re-implement behind the contract and copy the **rules** listed in §2–3: root filter, Recents rules (local-only + supports-recents, 64 per root, 45 days), search exclusions, cursor-extras handling.
- `LastAccessedProvider` (277) / `LastAccessedStorage` (92) / `DocumentStack` (366) / `DurableUtils` (101): internal. A Rust/SQLite store keyed by calling package is enough. Keep the purge-on-uninstall behaviour.
- `PickCountRecord*`, `PickResult` (253), `UpdatePickResultTask`, `Metrics`, statsd: drop.
- `archives/` (2,753 + commons-compress): only if Files mode browses archives. Replace with Rust `fs-archive` behind a DocumentsProvider using the same `EXTRA_LOADING` + notify protocol (§3.3). If you keep the authority `com.android.documentsui.archives`, old persisted grants keep resolving **[inferred benefit; probably none exist]**.
- `services/` (4,790) + `clipping/`: internal, rewrite (Rust jobs).
- Cross-profile / private-space / quiet-mode code: single user here. Keep only `getDocumentUri()` without user encoding, and accept-but-ignore `EXTRA_EXCLUDED_USERS`.

---

## 7. Contract tests

### 7.1 Shell checks (resolution and launch, no result capture)

Run as `adb -s 100.69.13.12:5555 shell …` (or `ssh -p 8022 system@100.69.13.12 'sudo sh -c "…"'`). `am start` does not request a result. Use these lines to check resolution and launch only. The calling package is null for them (see §2.1).

```sh
# Resolution (record the stock answers first, then compare)
cmd package resolve-activity --brief -a android.intent.action.OPEN_DOCUMENT -c android.intent.category.OPENABLE -t '*/*'
#   expect com.android.documentsui/.picker.PickActivity  (the photo picker depends on this one)
cmd package resolve-activity --brief -a android.intent.action.OPEN_DOCUMENT -t '*/*'          # CTS PhotoPickerPackageUtils:44-50 form
cmd package resolve-activity --brief -a android.intent.action.CREATE_DOCUMENT -c android.intent.category.OPENABLE -t text/plain
cmd package resolve-activity --brief -a android.intent.action.OPEN_DOCUMENT_TREE
cmd package resolve-activity --brief -a android.intent.action.GET_CONTENT -c android.intent.category.OPENABLE -t '*/*'
#   expect .picker.TrampolineActivity
cmd package query-activities --brief -a android.intent.action.GET_CONTENT -c android.intent.category.OPENABLE -t 'image/*'
#   expect the order Trampoline(120) > PhotoPicker(105) > PickActivity(100); check priorities with dumpsys package com.android.documentsui
cmd package resolve-activity --brief -a android.intent.action.VIEW -t vnd.android.document/root -d content://com.android.externalstorage.documents/root/primary
cmd package resolve-activity --brief -a android.intent.action.VIEW_DOWNLOADS
cmd package resolve-activity --brief -a android.intent.action.MAIN -c android.intent.category.APP_FILES
cmd package query-content-providers --brief -a android.content.action.DOCUMENTS_PROVIDER 2>/dev/null || dumpsys package providers | grep -A2 documentsui   # archives authority still published?

# Trampoline routing: after each, read the top activity:
#   dumpsys activity activities | grep -m1 topResumedActivity
am start -W -a android.intent.action.GET_CONTENT -c android.intent.category.OPENABLE -t 'image/*'                        # -> photo picker
am start -W -a android.intent.action.GET_CONTENT -c android.intent.category.OPENABLE -t 'video/mp4'                      # -> photo picker
am start -W -a android.intent.action.GET_CONTENT -c android.intent.category.OPENABLE -t '*/*'                            # -> PickActivity
am start -W -a android.intent.action.GET_CONTENT -c android.intent.category.OPENABLE -t '*/*' --esa android.intent.extra.MIME_TYPES 'image/*,video/*'    # -> photo picker
am start -W -a android.intent.action.GET_CONTENT -c android.intent.category.OPENABLE -t 'image/*' --esa android.intent.extra.MIME_TYPES 'video/*,audio/*' # -> PickActivity (CTS testExtraMimeTypeFilter)
am start -W -a android.intent.action.GET_CONTENT -c android.intent.category.OPENABLE -t 'audio/*'                        # -> PickActivity (CTS testMimeTypeFilter)
am start -W -a android.intent.action.GET_CONTENT -c android.intent.category.OPENABLE -t 'application/pdf'                # -> PickActivity
am start -W -n com.android.documentsui/.picker.TrampolineActivity -a android.intent.action.GET_CONTENT                    # type null -> PickActivity

# Picker launches (visual checks: start location, roots shown, title)
am start -W -a android.intent.action.OPEN_DOCUMENT -c android.intent.category.OPENABLE -t '*/*'                          # Recents (or last for caller)
am start -W -a android.intent.action.OPEN_DOCUMENT -c android.intent.category.OPENABLE -t '*/*' --ez android.intent.extra.LOCAL_ONLY true   # non-local roots hidden
am start -W -a android.intent.action.OPEN_DOCUMENT -c android.intent.category.OPENABLE -t '*/*' --es android.provider.extra.PROMPT 'Contract test'  # title
am start -W -a android.intent.action.OPEN_DOCUMENT -c android.intent.category.OPENABLE -t '*/*' --eu android.provider.extra.INITIAL_URI 'content://com.android.externalstorage.documents/document/primary%3ADCIM'
am start -W -a android.intent.action.OPEN_DOCUMENT_TREE --eu android.provider.extra.INITIAL_URI 'content://com.android.externalstorage.documents/document/primary%3AAndroid%2Fdata'  # must NOT land in Android/data
am start -W -a android.intent.action.OPEN_DOCUMENT_TREE                                                                  # device root; "Use this folder" disabled at root, /Download, /Android
am start -W -a android.intent.action.CREATE_DOCUMENT -c android.intent.category.OPENABLE -t text/plain --es android.intent.extra.TITLE probe.txt   # name pre-filled; read-only roots hidden
am start -W -a android.intent.action.GET_CONTENT -c android.intent.category.OPENABLE -t '*/*' --es android.intent.extra.CONTENT_QUERY probe     # search pre-filled
am start -W -a android.os.storage.action.OPEN_EXTERNAL_DIRECTORY                                                         # returns cancel immediately
am start -W -a android.intent.action.VIEW -t vnd.android.document/root -d content://com.android.externalstorage.documents/root/primary
am start -W -a android.intent.action.VIEW -t vnd.android.document/directory -d 'content://com.android.externalstorage.documents/document/primary%3ADownload'
am start -W -a android.intent.action.VIEW -t vnd.android.document/root -d content://com.termux.documents/root   # roots URI -> first root
am start -W -a android.intent.action.VIEW_DOWNLOADS
```

### 7.2 Probe app ("SafProbe", a tiny test APK, any signature, **not** platform-signed)

It must not be platform-signed, so that `EXTRA_PACKAGE_NAME` spoofing stays off and permissions behave like a normal app. It should also ship one DocumentsProvider of its own with 2 roots, for the EXCLUDE_SELF and provider-contract cases.

The app is one activity. For each case it calls `startActivityForResult`, the user (or uiautomator) picks, and it logs JSON: resultCode, `data`, `clipData` count + description mimes, `result.flags & 0xC3` (READ=1, WRITE=2, PERSISTABLE=0x40, PREFIX=0x80), `checkUriPermission(uri, myPid, myUid, READ/WRITE)`, success of `takePersistableUriPermission(uri, R|W)`, `persistedUriPermissions`, `DocumentsContract.isTreeUri`, and for trees a `buildChildDocumentsUriUsingTree` query.

The test then asserts on that log:

| # | Intent | Assert |
|---|---|---|
| P1 | OPEN `*/*` OPENABLE, pick 1 | OK; `data`=document URI; no ClipData; R+W checks pass; persist R\|W succeeds; flags contain R\|W\|PERSISTABLE, not PREFIX |
| P2 | OPEN + `ALLOW_MULTIPLE`, pick 3 | `data`==null; ClipData 3 items; description mimes == accept mimes; each item readable |
| P3 | OPEN + `ALLOW_MULTIPLE`, pick 1 | `data` set, **no** ClipData (stock behaviour, `ActionHandler.java:538-547`) |
| P4 | GET_CONTENT `*/*` OPENABLE, pick 1 (non-media) | R granted, W **not** granted, persist fails (SecurityException) |
| P5 | GET_CONTENT + MIME_TYPES {`application/pdf`,`text/*`} | only matching files enabled; others shown greyed; result as P4 |
| P6 | OPEN without OPENABLE on a provider with a virtual file | virtual file pickable; `getStreamTypes` non-empty (CTS `testOpenVirtual`) |
| P7 | OPEN **with** OPENABLE | the same virtual file is disabled |
| P8 | CREATE `text/plain` TITLE `probe.txt` | the new doc exists, named by the provider; R\|W\|PERSISTABLE; writable |
| P9 | CREATE over an existing file | confirm dialog; result = the existing URI; content unchanged until the caller writes (CTS `testCreateExisting`) |
| P10 | CREATE into a root without `FLAG_SUPPORTS_CREATE` | root not offered; dir without `FLAG_DIR_SUPPORTS_CREATE` → Save disabled |
| P11 | OPEN_TREE, choose `/DCIM` | `isTreeUri`; R\|W\|PERSISTABLE\|PREFIX; child query via tree works; persisting works |
| P12 | OPEN_TREE at device root, `/Download`, `/Android` | the pick is blocked; no result returned (CTS `testRestrictStorageAccessFrameworkEnabled_blockFromTree`) |
| P13 | OPEN_TREE + INITIAL_URI `primary:Android/data` / `primary:Android/obb` / `primary:.` | does not land there; Save disabled at the fallback root (CTS `testScopeStorageAtInitLocation*`) |
| P14 | OPEN + INITIAL_URI to a file | lands in its parent (`AbstractActionHandler.java:892-895`); CTS `testOpenDocumentAtInitialLocation` |
| P15 | OPEN + INITIAL_URI root URI of the probe's own provider | lands on that root (CTS `testOpenRootWithoutRootIdAtInitialLocation` covers the roots-URI case for VIEW) |
| P16 | OPEN + `EXCLUDE_SELF` | the probe's own roots are absent; with false they are present |
| P17 | OPEN + `LOCAL_ONLY` | the probe root without `FLAG_LOCAL_ONLY` is hidden |
| P18 | Two runs: navigate to X, pick; then relaunch | the second launch opens at X (last-accessed per package); uninstall + reinstall → default again (PackageReceiver purge) |
| P19 | Cancel / Back | `RESULT_CANCELED`, data null |
| P20 | GET_CONTENT `*/*`, tap another app in the drawer (a probe "GetContent" activity returning action "ReSuLt") | the probe receives that app's result directly (CTS `testGetContent_rootsShowing`, `testGetContent_returnsResultToCallingActivity`) |
| P21 | GET_CONTENT `image/*` from the probe | the photo picker opens; its "Browse" → our PickActivity, **not** back to the photo picker; picking there returns to the probe with R (CTS `ActionGetContentOnlyTest.testBrowse_singleSelect/multiSelect`) |
| P22 | Provider contract: the probe provider returns `EXTRA_LOADING=true`, then `notifyChange` after 2 s; one dir with `EXTRA_ERROR`, one with `EXTRA_INFO`; the roots change at runtime with `notifyChange(buildRootsUri)` | spinner then items; error/info header shown; roots drawer updates without relaunch |
| P23 | Provider without `MANAGE_DOCUMENTS` or without `grantUriPermissions` | its roots never appear |
| P24 | Thumbnail: a doc with `FLAG_SUPPORTS_THUMBNAIL` | `openTypedAssetFile("image/*", EXTRA_SIZE)` is called on the probe provider (log it) |
| P25 | Security regression: launch `PickActivity` explicitly with `--es DOCUMENT_URI content://com.android.externalstorage.documents/document/primary%3ADownload%2Fx --es DOCUMENT_MIME application/x-probe` while the probe has a VIEW filter for `application/x-probe` | **Stock: the probe receives a read grant [inferred, verify].** Replacement: must not. |

Outside the picker: run `dumpsys activity permissions | grep -A5 <probe uid>` after P1/P4/P11 to see the live grants. Persisted grants are visible to root in `/data/system/urigrants.xml`.

### 7.3 CTS in the tree (to borrow from or run)

- `CTS/hostsidetests/appsecurity/test-apps/DocumentClient/src/com/android/cts/documentclient/DocumentsClientTest.java` (1080 lines; the main SAF suite, outside `cts/tests` but present). Tests: OpenSimple 244, OpenVirtual 292, CreateNew 329, CreateExisting 356, Tree 387, RestrictSAF block/notBlock 461/518, InitLocation blockFromTree 572/584/593, GetContent_rootsShowing 602, GetContentWithQuery 634, GetContent_returnsResult 667, TransferDocument 691, FindDocumentPathInScopedAccess 806, Open/OpenTree/CreateAtInitialLocation 850/868/910, OpenTreeWithScopedStorage 876, OpenRootWithoutRootId 894, CreateWebLink 928, Eject 974, revokeUriPermission 994.
  - **Caveat:** it drives the UI with UiAutomator resource ids in our package: `container_roots`, `roots_list`, `toolbar`, `option_menu_search`, `search_src_text`, `action_icon_area`, `dir_list`, `sub_menu_list`, `container_save` + `android:id/button1` (`:83-208`). A new UI passes these only if it keeps those ids. Otherwise treat the suite as a spec and port its asserts into SafProbe.
  - Test provider: `com.android.cts.documentprovider` (`DocumentsClientTestCase.java:52`).
- `CTS/tests/tests/content/src/android/content/cts/AvailableDocumentIntentsTest.java:48-71`: OPEN `*/*`, OPEN `image/*`, CREATE `text/plain` must each resolve to at least one activity.
- `CTS/tests/PhotoPicker/src/android/photopicker/cts/ActionGetContentOnlyTest.java`: testMimeTypeFilter 100, testExtraMimeTypeFilter 118, testBrowse_singleSelect 137, testBrowse_multiSelect 169, testChooserIntent_mediaFilter/nonMediaFilter 205/215. It asserts DocumentsUI by resource ids `header_title` and `container_save` (`:240-262`), and finds our package via `PhotoPickerPackageUtils.getDocumentsUiPackageName()` (`util/PhotoPickerPackageUtils.java:44-50`).
- `CTS/tests/providerui/src/android/providerui/cts/DocumentsUICrossProfileTest.java` (EXCLUDED_USERS / exclude-self for work/private profiles; not applicable to a single user), `CTS/tests/app/DownloadManagerTest/.../DownloadManagerTest.java:843,885` (OPEN_DOCUMENT on Downloads), `CTS/tests/devicepolicy/src/android/devicepolicy/cts/CrossProfileSharingTest.java`.

---

## 8. Open points / things to verify on the phone

1. P25 (the `DOCUMENT_URI` confused-deputy) is inferred from the code. Verify against the stock picker before deciding how to handle the shortcut format.
2. Does the DownloadStorageProvider root carry `FLAG_DIR_BLOCKS_OPEN_DOCUMENT_TREE` on this build? Its source is outside the allowed dirs; P12 settles it.
3. Settings' "Browse"/storage entry points and the users of `CATEGORY_APP_FILES` were not read (outside the allowed dirs). Record them with `logcat -b events | grep am_` while tapping Settings → Storage, and check which of §1.1 D/E/F they hit.
4. `SPEC.md` §4.1 "Strip Redirect" conflicts with the wanted behaviour (§5); update the spec.
5. `REVIEW_CLAUDE_20261126.md` warns that preserving `DocumentsUICustomization` ids and a new UI pull against each other. The same now applies to the CTS UI ids (§7.3). Decide whether CTS-by-ids is a goal.
