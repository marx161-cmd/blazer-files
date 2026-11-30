# 03 — FilePipe rule engine: extraction for a native (Rust) re-implementation

Study date: 2026-11-27. Source: `/home/comrade/builds/android/filemanagers/FilePipe`, HEAD `f0e10b2`
("Fix FAQ focus replay and generalize settings section highlight"). Licence GPL-3.0: this file
describes behaviour so it can be rebuilt; it copies no code beyond identifiers and constants.

Path shorthand: **`P/` = `app/src/main/java/dev/bikram/filepipe/`**. Every other path is relative to the
repo root. "(inferred)" marks a conclusion drawn from the code but not stated in it or tested.

---

## 0. Headline findings

1. **FilePipe has no destination templates.** There is no by-date, by-type or by-extension sub-folder
   template. The only destination shaping is the boolean `recreateDestinationSubfolders` ("Mirror
   subfolders to destination"), which re-creates the source-relative path under the destination root.
   Everything else is a flat drop into one destination folder. Templates in our version are new work (§7.3).
2. **There is no MIME-group matching.** Matching uses an extension list (with `*` = all and `[no_ext]`
   tokens), an optional name glob/regex, exclude globs/regexes, size, age (mtime, whole days) and
   image/video orientation. MIME is only used to pick a `createFile` type for SAF writes.
3. **There is no guard for files still being written**, and hidden, `.nomedia` and temp files get no
   special handling. A file that is still being downloaded is moved if it matches. The only
   protections are (a) the user can set a min-age in whole days, and (b) for SAF *stream* copies the
   bytes copied are compared with the size seen at scan time (`isCompleteCopy`). The filesystem→filesystem
   path uses `Files.move` (a rename on the same volume) and has no such check.
4. **No folder watching.** Triggers are: manual run (in-app, launcher shortcut) and AlarmManager
   alarms that enqueue a one-shot WorkManager job. No FileObserver/inotify, no ContentObserver.
5. **Undo exists and is the most carefully engineered part**: there is a per-file journal (`files_moved`)
   with a per-file `undoStatus` state machine, and a sweep that removes destination folders the run created.
6. About 40 % of the transfer code exists only because of SAF (4 transfer variants, the URI↔path mapping,
   grant bookkeeping, the in-provider move fast path, URI re-scoping). With POSIX paths this collapses
   to one path→path transfer that the existing job engine already does.

---

## 1. Rule model

### 1.1 Kotlin domain type — `P/domain/model/Models.kt`

`data class Rule` (lines 12–58):

| Field | Type / default | Meaning |
|---|---|---|
| `id` | `Long = 0` | Room PK |
| `name` | `String` | required, not blank |
| `sourceFolderPaths` | `List<String>` | one or more; each is a SAF tree URI `content://…/tree/…` **or** an absolute path `/storage/...` |
| `destinationFolderPath` | `String` | same two forms; `""` for DELETE |
| `fileExtensions` | `List<String>` | stored as `".jpg"` style (lowercase, leading dot, normalised by the editor, `P/ui/screens/ruledetail/RuleDetailViewModel.kt` `addExtension`); special tokens `"*"` (`ALL_FILES_EXTENSION`) and `"[no_ext]"` (`NO_EXTENSION_TOKEN`). Choosing `*` replaces the whole list |
| `isEnabled` | `Boolean = true` | gates scheduling and "run previewed"; manual "Run now" on a single rule does not re-check it (inferred from `RulesViewModel.runRule` → `enqueueManualRunAfterPreview`) |
| `sortOrder` | `Int = 0` | user ordering |
| `lastRunStartedAt` | `Long?` | set at the start of **every** run, including no-op runs (`RuleRepository.markRuleRan`) |
| `cardModeOverride` | `Boolean` | UI only |
| `createdAt`, `updatedAt` | `Long` epoch ms | |
| `trashedAt` | `Long?` | soft delete; trash is auto-emptied after 30 days (`P/data/repository/RuleRepository.kt` `TRASH_RETENTION_MILLIS`, `P/worker/RuleTrashSweepWorker.kt`) |
| `schedule` | `RuleSchedule?` | null = manual only |
| `conflictPolicy` | `enum ConflictPolicy { SKIP, OVERWRITE, RENAME_SUFFIX }`, default `RENAME_SUFFIX` | |
| `operationMode` | `enum OperationMode { MOVE, COPY, DELETE }`, default `MOVE` | |
| `scanSubdirectories` | `Boolean = false` | recursive scan, max depth 32 (`MAX_SCAN_DEPTH`, `P/data/repository/FileScanHelper.kt`) |
| `recreateDestinationSubfolders` | `Boolean = false` | only effective when `scanSubdirectories`; the editor forces it to follow the scan toggle (`setScanSubdirectories`) and `buildRuleFromState` ANDs the two |
| `suppressMissingSourceFolderCardWarning` | `Boolean` | UI only |
| `icon`, `iconEmoji` | `RuleIcon`, `String?` | UI only (`P/domain/model/RuleIcon.kt`) |
| `filenamePattern` | `String?` | comma-separated globs, or one regex when `isRegexPattern` |
| `minFileSizeBytes`, `maxFileSizeBytes` | `Long?` | editor takes MiB (×1 048 576, `parseFileSizeMegabytes`; ≤0 → null) |
| `minAgeDays`, `maxAgeDays` | `Int?` | 1..36 500 (`MAX_FILE_AGE_DAYS`); ≤0 → null |
| `excludePatterns` | `List<String>` | editor splits a comma-separated text field; globs, or regexes when `isExcludeRegexPattern` |
| `orientation` | `enum FileOrientation { PORTRAIT, LANDSCAPE }?` | only allowed when **every** extension is in `IMAGE_EXTENSIONS ∪ VIDEO_EXTENSIONS` (`appliesToImageAndVideoOnly`) |
| `isRegexPattern`, `isExcludeRegexPattern` | `Boolean` | switch name/exclude fields to regex |

`IMAGE_EXTENSIONS = jpg jpeg png gif heic webp bmp tiff heif`,
`VIDEO_EXTENSIONS = mp4 mov mkv avi webm 3gp ts m4v` (Models.kt 299–300).

`data class RuleSchedule` (Models.kt 62–166):
- `type: ScheduleType { DAILY, WEEKLY, EVERY_N_HOURS }`
- `dayOfWeek: Int?`. WEEKLY uses a **bitmask** with bit 8 set as a marker, plus bit `d` for each
  `Calendar` day (SUNDAY=1 … SATURDAY=7). Legacy values 1..7 without bit 8 mean a single day. A null or
  empty mask decodes to Monday (`bitmaskToDaysOfWeek` / `daysOfWeekToBitmask`).
- `hour`, `minute` (0–23 / 0–59).
- `repeatInterval: Int?` in the unit of the type: hours 1–24, days 1–365, weeks 1–52.
- `usesStartTime: Boolean = true`. Only meaningful for EVERY_N_HOURS (false = "every N h from now").

Templates (`P/domain/model/RuleTemplate.kt`) are presets of name, extensions and icon. Screenshots and
Downloads also auto-fill the source with `Environment.DIRECTORY_SCREENSHOTS` / `DIRECTORY_DOWNLOADS`
when all-files mode is on (`RuleDetailViewModel.applyTemplateInternal`).

### 1.2 Room schema — DB `filepipe.db`, version 12 (`P/AppDatabase.kt`; exact DDL in `app/schemas/*/12.json`)

**`rules`**: `id INTEGER PK AUTOINCREMENT`, `name TEXT NN`, `sourceFolderPaths TEXT NN` (JSON array),
`destinationFolderPath TEXT NN`, `fileExtensions TEXT NN` (JSON), `isEnabled INT NN`,
`sortOrder INT NN DEFAULT 0`, `lastRunStartedAt INT`, `cardModeOverride INT NN DEFAULT 0`,
`createdAt INT NN`, `updatedAt INT NN`, `trashedAt INT`, `scheduleType TEXT`, `scheduleDayOfWeek INT`,
`scheduleHour INT`, `scheduleMinute INT`, `scheduleIntervalHours INT` (holds the interval for **all**
types, despite the name), `workManagerTag TEXT` (`"rule_<id>"`, vestigial), `conflictPolicy TEXT NN`,
`operationMode TEXT NN`, `scanSubdirectories INT NN`, `recreateDestinationSubfolders INT NN DEFAULT 0`,
`suppress_missing_source_folder_card INT NN DEFAULT 0`, `iconKey TEXT NN`, `iconEmoji TEXT`,
`filenamePattern TEXT`, `minFileSizeBytes INT`, `maxFileSizeBytes INT`, `minAgeDays INT`,
`maxAgeDays INT`, `excludePatterns TEXT NN DEFAULT '[]'`, `orientation TEXT`,
`isRegexPattern INT NN DEFAULT 0`, `isExcludeRegexPattern INT NN DEFAULT 0`.
(`P/data/local/entity/RuleEntity.kt`.) An EVERY_N_HOURS schedule without a start time is stored as
`scheduleHour/Minute = NULL`, which decodes back to `usesStartTime=false` (RuleEntity.kt `toDomain`/`toEntity`).

**`run_history`**: `id PK`, `ruleId INT` (nullable, **no FK**, so history outlives deleted rules), `ruleName TEXT NN`,
`triggeredBy TEXT NN` (`MANUAL|SCHEDULED`), `startedAt INT NN`, `completedAt INT`, `status TEXT NN`
(`IN_PROGRESS|SUCCESS|PARTIAL_FAILURE|FAILED|CANCELLED|UNDONE|PARTIAL_UNDONE`), `totalFilesFound INT NN`,
`cancelledUnprocessedCount INT NN DEFAULT 0`, `totalFilesMoved INT NN`, `totalFilesFailed INT NN`,
`errorMessage TEXT`, `isReversed INT NN` (legacy undo flag), `operationMode TEXT NN DEFAULT 'MOVE'`,
`copyCreatedDestFolderUris TEXT NN DEFAULT '[]'` (folders the run created, for MOVE as well despite the name).
Index on `ruleId`. (`P/data/local/entity/RunHistoryEntity.kt`.)

**`files_moved`**: `id PK`, `runHistoryId INT NN` FK → `run_history.id` ON DELETE CASCADE (indexed),
`fileName TEXT NN`, `sourceUri TEXT NN`, `destinationUri TEXT NN` (`""` when nothing landed),
`fileSizeBytes INT NN`, `relativeParentSegments TEXT NN DEFAULT '[]'`, `movedAt INT NN`, `success INT NN`,
`skipped INT NN`, `errorMessage TEXT`, `undoStatus TEXT NN DEFAULT 'PENDING'`
(`PENDING|IN_PROGRESS|UNDONE|FAILED`). (`P/data/local/entity/FileMovedEntity.kt`.)

Converters: `P/data/local/database/Converters.kt` (lists → JSON, enums → name). Migrations:
`P/di/DatabaseModule.kt` (manual 2→3, 5→12) and auto-migrations 1→2, 3→4, 4→5. The build fails closed
and never does a destructive migration.

---

## 2. Execution algorithm

Entry point: `P/domain/usecase/ExecuteRulesUseCase.kt`. Rules run **strictly one after another**
(`executeSequentially`), in the order given. Per rule:

1. `markRuleRan(id, now)`, then insert a `run_history` row with `IN_PROGRESS` (`RunHistoryRepository.startRun`).
2. **Decide the access mode**: `isFilesystemAccessEffective` = the user chose "All files" mode **and**
   `Environment.isExternalStorageManager()` (`P/data/storage/FilesystemStoragePaths.kt` last line).
   In that mode, stored SAF tree URIs for `com.android.externalstorage.documents` are mapped to paths
   (`primary:X` → `/storage/emulated/0/X`, `<vol>:X` → `/storage/<vol>/X`;
   `P/data/storage/PrimaryStoragePaths.kt` `safTreeUriToPath` / `folderPathForFilesystemAccess`).
3. **Enumerate**: when the run was prepared by a preview/delete confirmation, its file list is reused
   (`preparedFileEntries`). Otherwise the sources are de-duplicated by canonical identity
   (`normalizeSourcePath`: `File.canonicalPath` for paths, `authority/decodedDocId` for SAF) and each is
   listed (`FileOperationRepository.listMatchingFiles` → `FileScanHelper.listMatchingFilesScan`):
   - Path mode: the path must normalise (no `..`, canonical) **and** sit under primary shared storage or
     an adoptable SD root matching `^/storage/XXXX-XXXX` (`isCanonicalPathUnderAllowedSharedStorage`).
     Otherwise the result is an **empty list, silently**.
   - Non-recursive: `File.listFiles()` keeping `isFile` only. Recursive: `walkDiskFilesWithRelativeParents`,
     depth-first, up to 32 levels; skips child dirs named empty/`.`/`..`. Each file carries its
     `relativeParentSegments` (dir names below the source root). Reaching the depth limit logs one diagnostic.
   - SAF mode: `DocumentsContract` child queries (id, name, size, mtime, mime, flags); directories are
     those with `MIME_TYPE_DIR`; `FLAG_SUPPORTS_MOVE` is recorded.
   - **Symlinks**: `File.isFile/isDirectory` follow links, so linked dirs are walked (inferred; no loop
     guard beyond the depth cap).
   - **Hidden files / `.nomedia`: no special case.** A `*` rule matches `.nomedia`; `.nomedia` has no
     extension under the rules below, so a `[no_ext]` rule also matches it. The UI hints at excluding it
     manually (exclude placeholder `e.g. .nomedia`, `app/src/main/res/values/strings.xml`).
4. **Filter** (`P/data/repository/FileScanFilters.kt` `passesCheapScanFilters`, in this order):
   1. Extensions (`matchesExtensions`): empty list → no match; any `*` → match. The extension is the
      text from the **last** dot. A name counts as having **no extension** when `lastDot <= 0`
      (dotfiles like `.gitignore`, names without a dot) or when it ends with `.`. Such names match only
      `[no_ext]`. Otherwise the lowercase `.ext` is compared with the lowercased and dot-prefixed list
      (case-insensitive). `.config.json` → `json`. `archive.tar.gz` → `gz` only.
   2. Name pattern (`buildFilenameRegexes`/`matchesFilename`): blank → pass. Glob mode: split on `,`,
      trim, each glob → anchored, case-insensitive regex (`*`→`.*`, `?`→`.`, regex metachars escaped;
      `globToRegex`), **any** glob must **fully** match. Regex mode: one case-insensitive regex, `containsMatchIn`
      (unanchored). An invalid regex → empty list → **matches nothing**.
   3. Exclude (`buildExcludeRegexes`/`shouldExclude`): globs anchored, full match. Regex is unanchored
      `containsMatchIn`. Any hit excludes the file. **An invalid exclude regex excludes everything.**
      The editor blocks saving either invalid regex (`ValidateRuleUseCase`), and import rejects them
      (`findRulesWithInvalidRegexPatterns`).
   4. Size: `min <= size <= max` (inclusive, bytes).
   5. Age: `ageMs = now - lastModified`; `ageMs >= minAgeDays·86400000` and `<= maxAgeDays·86400000`.
      `now` is taken once per source scan.
   6. Orientation (expensive, after the cheap filters; `P/data/repository/FileOrientationProbe.kt`):
      images use EXIF width/length + EXIF orientation swap (90/270/transpose/transverse), falling back
      to `BitmapFactory` bounds. Videos use `MediaMetadataRetriever` width/height/rotation. **Square or
      unreadable → null → excluded** under either orientation filter.
5. **Order**: none is applied. The order is `listFiles()`/cursor order, concatenated per source, then
   `distinctBy(canonicalIdentity)` (first occurrence wins). Rust's `read_dir` is just as unordered; sort
   for determinism (§7).
6. **Scan cache**: a result is cached for 5 min keyed by every filter field (`SCAN_CACHE_TTL_MS`,
   `FileOperationRepository.kt`). Preview → "Run" consumes the cached entry once (`useCache=true`), so
   the run acts on what the preview showed.
7. **Per file** (`ExecuteRulesUseCase` loop → `FileOperationRepository.moveFile`, `withContext(NonCancellable)`):
   - Unless `recreateDestinationSubfolders`, the segments are dropped (flat drop).
   - **Destination path** = `destRoot / normalised(relativeParentSegments) / name` (segments are trimmed;
     empty/`.`/`..` dropped; `normalizeDestinationParentSegments`, `P/data/repository/DestinationFolderCache.kt`).
     The destination root must also be under allowed shared storage, be a directory and be writable.
     Intermediate dirs are created (`ensureDestParentFolderFile`); **if a path component exists as a file
     the transfer fails** ("Could not create destination folder structure"). Every dir it creates is
     recorded in `copyCreatedDestFolders` (for undo).
   - **Conflict** (path variant, `FileTransferHelper.kt` `moveFileFilesystemToFilesystem`): check
     whether `dest` exists, then:
     - `SKIP` → record `success=true, skipped=true, destinationUri=<existing>`; nothing is touched.
     - `OVERWRITE` → `Files.move/copy(..., REPLACE_EXISTING)`.
     - `RENAME_SUFFIX` → `resolveRenameSuffixName` (`P/domain/model/RuleConflictResolver.kt`):
       `base(1).ext`, `base(2).ext`, … with **no space**. The split is on the last dot (`a.tar.gz` → `a.tar(1).gz`).
       No extension → `name(1)`. The check is exists-then-write (TOCTOU, inferred).
   - **MOVE (path→path)**: `Files.move(REPLACE_EXISTING)`. Same volume = rename. Across volumes the JDK
     does copy+delete. **No completeness or "source unchanged" check.**
   - **COPY (path→path)**: `Files.copy(REPLACE_EXISTING, COPY_ATTRIBUTES)`, then
     `preserveLastModified` re-stamps the mtime if it differs by more than 2 s (FAT/exFAT tolerance).
   - **DELETE**: `File.delete()`. Only when the list came from a confirmed preview
     (`requireUnchangedSource`) is it skipped as "changed after confirmation" if size or mtime differ from the scan.
   - **SAF variants** (3 more functions in the same file): stream copy with an 8 KiB buffer.
     `isCompleteCopy(expected, copied, sizeKnown)`: on a mismatch the partial destination is deleted and
     the file fails ("incomplete copy"). For MOVE the source is deleted only after a complete copy; if
     that delete fails the result is `success=false` **but `destinationUri` is set** (a copy exists).
     For SAF→SAF MOVE with unchanged name and `FLAG_SUPPORTS_MOVE`, `DocumentsContract.moveDocument` is
     tried first (`tryMoveDocumentInProvider`). OVERWRITE on SAF deletes the existing doc first, then creates.
   - Each outcome is a `FileMoved` record, kept in memory and written to the DB **only at the end of the
     run** (`completeRun`, one transaction). A process death mid-run therefore loses the per-file journal.
     On the next app start, `FilePipeApp.onCreate` marks stale `IN_PROGRESS` rows `FAILED` "interrupted"
     (`RunHistoryDao.markInterruptedRunsFailed`), but **the files already moved have no undo record**
     (inferred).
8. **Partial failures**: per-file errors never abort the run. Run status (`RunResult.status`, Models.kt 247–253):
   no files → `SUCCESS` (shown as "No changes"); `failed==0` → `SUCCESS`; `moved==0 && skipped==0` →
   `FAILED`; else `PARTIAL_FAILURE`. `totalMoved` counts records with a non-blank destination that are
   not skipped, so a MOVE whose source delete failed counts as both moved and failed (inferred quirk).
   An exception outside `moveFile` ends the loop, and the partial result is saved via `completeRun`
   **without an errorMessage** (ExecuteRulesUseCase.kt 192–213).
9. **Cancellation** (user): `CancellationException` → `CANCELLED`. Records so far are stored, plus
   `cancelledUnprocessedCount = planned - processed` (`completeRunUserCancelledPartial`). The file in
   flight always completes (NonCancellable).
10. **MediaStore**: in path mode every touched directory (the dest parent; for MOVE/DELETE also the
    source parent) is queued and flushed **once per run** with `MediaScannerConnection.scanFile(dirs)`
    (`flushMediaScans`). SAF mode relies on the provider. Undo flushes the same way.
11. **Empty folders left behind**: source folders emptied by a MOVE are **never** removed. Only undo
    removes destination folders that FilePipe created, and only if they are empty (§3.4).
12. **Duplicate detection**: none by content. The only checks are "same canonical file listed twice"
    and "a name exists at the destination".
13. **Safety guards that exist**:
    - Validation (`P/domain/usecase/ValidateRuleUseCase.kt`): name, ≥1 source, destination unless DELETE,
      ≥1 extension, **source ≠ destination** (exact canonical identity only), schedule ranges, regex syntax.
    - Editor: when recursive, a source that is a descendant of another source is removed
      ("Removed redundant subfolder(s)", `RuleDetailViewModel.removeRedundantPaths`).
    - Warnings that do not block (`P/domain/usecase/RuleConflictDetector.kt`): min>max size, min>max age,
      exclude `*`/`.*`, filename pattern that pins an extension not in the list.
    - Paths are confined to `/storage/emulated/0/**` and `/storage/XXXX-XXXX/**`; `..` is rejected.
    - Manual DELETE runs need a confirmation (count + 5 sample names; the prepared list expires after 5 min).
      Scheduled DELETE runs need none (`RulesViewModel.requestDeleteConfirmation`, `docs/HELP.md`).
    - **Missing guards**: destination *inside* a recursive source (with mirroring, files nest one level
      deeper on each run: `src/Dest/x` → `Dest/Dest/x`; without mirroring, already-sorted files collide
      with themselves and RENAME makes `x(1)`; both inferred). Source inside the destination. System or
      app-private dirs such as `Android/data` and `Android/obb` (they are under the allowed root;
      MANAGE_EXTERNAL_STORAGE cannot read them on Android 11+, so they fail as unreadable, inferred).
      Files still being written. Cross-rule interaction (rule A's output is rule B's input in the same batch).

### 2.1 Preview / dry run — `P/domain/usecase/SimulateRuleUseCase.kt`, `FileTransferHelper.simulate*`

Same enumeration, then per file a `PreviewFileResult(fileName, sourcePath, simulatedDestPath, wouldSkip,
wouldOverwrite, renamedTo, sizeBytes)` (Models.kt 258–266). Conflicts are evaluated against the
**current** disk only, so two matched files with the same name are not detected as colliding with each
other. Both show as "no conflict", and at run time the second gets RENAME/SKIP/OVERWRITE (inferred).
For DELETE the preview is the unchanged list. When a destination sub-path is only partially present
or is blocked by a file, the preview shows "no conflict" (`DestParentFilePreview.Partial/BlockedByFile`).

---

## 3. Scheduling, triggers, state

### 3.1 Schedules — AlarmManager, not periodic WorkManager

- `P/domain/usecase/ScheduleRulesUseCase.kt`: one alarm per rule. The `PendingIntent` broadcast goes to
  `ScheduledRuleAlarmReceiver` with request code `ruleId.hashCode()` and extras `ruleId`,
  `expectedScheduleKey`, `triggerAt`. It uses `setExactAndAllowWhileIdle(RTC_WAKEUP)` when
  `canScheduleExactAlarms()`, else `setAndAllowWhileIdle`. Permissions: `USE_EXACT_ALARM` for the
  github/fdroid/offline flavours, `SCHEDULE_EXACT_ALARM` for playstore (`app/src/*/AndroidManifest.xml`,
  `docs/FLAVOR_DIFFERENCES.md`).
- Next-fire computation: `nextRunAtMillis` in `P/domain/usecase/RuleScheduleBatching.kt`:
  - EVERY_N_HOURS without a start time: `now` on save (runs immediately), then `now + N h` after each fire.
    With a start time: today's `hh:mm` anchor; if it is still ahead → anchor; otherwise on save → `now`
    (immediate), and when rescheduling after a fire → `anchor + k·N h`, the first value after now.
  - DAILY: today's `hh:mm` if still ahead, else `anchor + k·N days`. The anchor is "today", so for N>1
    the phase restarts whenever the rule is saved (inferred).
  - WEEKLY: weeks are counted from the local Monday 1970-01-05. A week qualifies if `weekIndex % N == 0`.
    The earliest selected day/time in the future wins. The search covers up to 260 weeks, else `now + 1 h`.
  - Local time via `Calendar` (DST follows the calendar; inferred).
- Coalescing: rules with identical `scheduleKey` (`type_hour_minute_dayOfWeek_interval_usesStartTime`)
  can share one batch alarm and worker. The only caller is `DevOptionsViewModel` ("Sync scheduled
  rules"), so normal saves use per-rule alarms.
- `P/receiver/ScheduledRuleAlarmReceiver.kt` (`goAsync`):
  1. Reloads the rule. Drops the alarm if the rule is gone, disabled or its schedule key changed (stale alarm).
  2. **Arms the next alarm first**, then enqueues unique one-time work `scheduled_rule_run_<id>`
     (`ExistingWorkPolicy.KEEP`, expedited, falling back to non-expedited when out of quota).
  3. It skips if the same work is already RUNNING and replaces it if it is ENQUEUED/BLOCKED
     (`prepareScheduledWorkSlot`).
- **No WorkManager constraints** (charging, idle, battery, storage). None are set anywhere.
- `P/worker/FileOrganizerWorker.kt` (and the batch twin `P/worker/RunAllScheduledRulesWorker.kt`):
  - Runs as a `dataSync` foreground service and calls `ExecuteRulesUseCase(TriggerType.SCHEDULED)`.
  - Updates a progress notification and finishes with a summary notification: moved/failed counts, the
    first 3 names in InboxStyle, a tap that opens the run detail, and an "Undo" action that opens the
    run detail.
  - Retries at most twice, and only on an exception that escapes the use case.
- Boot/time: `P/receiver/ScheduledRulesBootReceiver.kt` re-arms every enabled scheduled rule on
  `BOOT_COMPLETED`, `MY_PACKAGE_REPLACED`, `TIME_SET`, `TIMEZONE_CHANGED` and
  `SCHEDULE_EXACT_ALARM_PERMISSION_STATE_CHANGED` (the last one only in the playstore manifest). Missed
  runs are **not** caught up (the next future slot is chosen).
- Periodic housekeeping (`P/FilePipeApp.kt`): `LogPruneWorker` every 1 day deletes `run_history` older
  than `logRetentionDays` (default 30; 0 = keep), with files cascading. `RuleTrashSweepWorker` every
  1 day purges trashed rules older than 30 days. `ScheduledRulesExportWorker` (daily, opt-in) writes a backup JSON.

### 3.2 Manual runs

- `P/ui/screens/rules/RulesViewModel.kt`: the run happens in `viewModelScope`, not in a worker. While it
  runs, `P/manualrun/ManualRunForegroundCoordinator.kt` keeps `P/manualrun/ManualRunForegroundService.kt`
  (a `dataSync` FGS with a fixed notification, `START_NOT_STICKY`) alive so the process survives
  backgrounding. Only one manual run at a time: a new run cancels and joins the previous one.
- Flows:
  - "Run now" on a card: simulate, then run with `useCache=true`. If nothing would be affected, the run
    still executes (a "No changes" history row) and a snackbar replaces the navigation.
  - "Preview" sheet → "Run": runs only the rules in the preview that have a non-skip file.
  - Multi-select "Run selected" / "Preview selected".
  - After a run, navigation goes to the run detail (one rule) or the History list (several rules).
- Launcher shortcuts: `P/shortcuts/AppShortcutsManager.kt` publishes dynamic shortcuts for the first 4
  enabled rules (`rule_<id>`, intent extra `extra_shortcut_rule_id`). `MainActivity.handleShortcutIntent`
  → `PendingShortcutRepository.requestRunRule` → `RulesViewModel.runRule` (same path as "Run now").

### 3.3 State kept between runs

`rules.lastRunStartedAt`; `run_history` + `files_moved` (the journal, pruned by retention, user-deletable by
status filter, `RunHistoryDao.deleteFilteredHistory`); the diagnostic log file
`filesDir/diagnostics/filepipe-diagnostics.log` (256 KiB cap, trimmed, includes crash handler and system
snapshot; `P/diagnostics/DiagnosticLog.kt`); DataStore preferences (`P/data/preferences/UserPreferencesRepository.kt`).
No per-file "already processed" memory: a COPY rule re-evaluates every file on every run and relies on
the conflict policy (SKIP makes COPY idempotent by name).

### 3.4 Undo — `P/domain/usecase/UndoRunUseCase.kt`

- One undo at a time (a `Mutex`, tryLock). DELETE runs cannot be undone. Already-undone runs are refused.
- The targets are `files_moved` rows with a non-blank destination that are not skipped and whose
  `undoStatus != UNDONE`. Per file: mark `IN_PROGRESS`, act, mark `UNDONE`/`FAILED`. This is persisted
  per file, so an interrupted undo can resume.
  - COPY, or a MOVE that failed after copying: delete the destination file (a missing destination counts as already undone).
  - MOVE: move the file back with `ConflictPolicy.SKIP` into the original root plus the same relative
    segments (`restoreTargetForUndo` strips the segments back off the source path). If the destination
    is gone but the file already sits at the original source with the same size and the row was
    `IN_PROGRESS`, it counts as reversed (crash recovery).
- Afterwards it sweeps **empty** destination folders recorded as created by this run **or any run of
  the same rule**, deepest first, re-checking that each is empty, and never touching folders the user had.
- Run status: all reversed → `UNDONE`; some → `PARTIAL_UNDONE` (`syncRunUndoStatus`).
- Undo does **not** check whether a copied destination was modified since, so a user's edits to a copy are lost.

---

## 4. Storage access, and what becomes unnecessary with POSIX paths

There are two access modes (`P/data/preferences/FolderAccessMode.kt`): `SAF_ONLY` (default; also
`DEFERRED`), and `ALL_FILES_PREFERRED` (requires MANAGE_EXTERNAL_STORAGE, granted in system Settings).
Rules store whichever string the picker produced. A rule made in SAF mode keeps its tree URI and is
translated to a path at run time when all-files mode is on.

Code that exists **only** because of Android storage restrictions, and can be dropped (all under `P/`):

| Code | Why it exists |
|---|---|
| `data/repository/FileTransferHelper.kt`: `moveFileFilesystemToDocument`, `moveFileDocumentToFilesystem`, `moveFileDocumentToDocument`, `tryMoveDocumentInProvider`, `destinationUriForMovedDocument`, `parentDocumentUriUnderSameTree`, `documentIdWithoutTrailingSegments`, `parentDocumentIdOrNull`, `simulateSafMove`, `peekDestParentForPreview`, `canUseInProviderMove`, `isCompleteCopy` | SAF has no rename/move across trees; stream copies over Binder; tree-scoped URI grants |
| `data/repository/FileScanHelper.kt`: `querySafChildren`, `collectSafFiles`, `isSafFolderEmpty`, `queryDocumentMetadata`, `SafDocEntry` | listing via DocumentsProvider cursors |
| `data/repository/DestinationFolderCache.kt` | `DocumentFile.findFile` is O(n) per lookup |
| `data/storage/PersistedUriGrantManager.kt`, `RuleRepository.releaseUnusedRuleGrants` | persisted URI permission bookkeeping (Android limits these grants) |
| `data/storage/PrimaryStoragePaths.kt` (`safTreeUriToPath`, `absoluteStoragePathToTreeUri`) and most of `FilesystemStoragePaths.kt` (`isSafTreeUriBlockedForRules`, `isPublicDownloadsDirectoryOnUserAccessibleVolume`, `isFolderPathAllFilesAccessLocationForRules`) | Download and storage root are not grantable as SAF trees on Android 11+ |
| `data/preferences/FolderAccessMode.kt`, `domain/RuleFolderAccessAssessment.kt`, `docs/FOLDER_ACCESS_ERRORS.md` | the red/amber "re-grant access" matrix; reduce to "folder missing / unreadable" |
| `canonicalSafTreeIdentity`, the `content://` branch of `FileEntry.canonicalIdentity` | URI identity |
| `FileEntry.sizeKnown/lastModifiedKnown/parentDocumentUri/supportsMove` | provider-dependent metadata |
| MOVE that fails after copying (copy done, source delete failed) | only reachable through stream copy (path-mode MOVE on one volume is atomic rename) |
| Onboarding permission screens (`ui/screens/onboarding/OnboardingPermissionsScreen.kt`, 1717 lines) | asking for SAF / all-files access |
| The `MediaScannerConnection` flush | **keep conditionally**. On Android 11+, `/storage/emulated/0` is FUSE and MediaProvider updates its DB on create/rename/unlink done through FUSE (inferred from platform behaviour, **verify on blazer**). A scan is still needed if the core writes via the lower FS (`/data/media/0`, root helper). |

What remains is pure logic: match, compute destination, resolve conflict, call the job engine, write the journal.

---

## 5. UI screens (for rebuilding the editor, log and diagnostics)

- **Rule editor**: `P/ui/screens/ruledetail/RuleDetailScreen.kt` (2867 lines) + `RuleDetailViewModel.kt`.
  Sections in order (string keys in `app/src/main/res/values/strings.xml`):
  1. Name + icon/emoji picker.
  2. **Source folders** (multi, add/replace/remove, bookmarks, per-folder access highlight).
  3. **Destination** (hidden for DELETE).
  4. **File extensions**: chips, templates, "All files", "No extension"; `P/ui/components/FileExtensionChip.kt`.
  5. **Operation**: Mode Move/Copy/Delete (Delete shows a permanent-loss warning); "If file already exists"
     Skip/Overwrite/Rename; "Scan subfolders" (32 levels); "Mirror subfolders to destination".
  6. **Schedule** (optional): `P/ui/components/ScheduleDialog.kt` — frequency Hours/Days/Weeks, "Every N"
     with ranges 1–24/1–365/1–52, weekday multi-select, start time (optional for hours), time dial or keyboard.
  7. **Advanced filters**: filename patterns (glob, comma-separated; RegEx chip), exclude patterns (RegEx
     chip), min/max size in MB, min/max age in days, orientation Any/Portrait/Landscape (only for
     image/video-only rules), live conflict warnings from `RuleConflictDetector`.
  8. "Hide missing source folder warnings".
  9. **Preview matching files** (sheet: file name, `To: <dest>`, "Would skip"/"Would overwrite"/renamed-to).
  10. Save / Save & exit / unsaved-changes dialog; trash restore / delete forever.
- **Folder picker (path mode)**: `P/ui/components/FilesystemFolderPickerSheet.kt` (Internal storage, SD card,
  create folder, "Use this folder"), and `FolderPickerButton.kt` (SAF `OpenDocumentTree`). Our file
  manager has its own picker, so neither is needed.
- **Rules list**: `P/ui/screens/rules/RulesScreen.kt`, `P/ui/components/RuleCard.kt` — card with From/To/types,
  schedule chip, enable toggle, "Run now", live progress ("Moving x (n / m)", "Scanning…", "No matching
  files"), stale-folder warning, swipe actions (edit/trash/history), multi-select run/preview,
  sort (my order/last run/name), duplicate, delete-confirmation dialog for DELETE rules.
- **Onboarding wizard**: `P/ui/screens/onboarding/OnboardingRuleWizardScreen.kt` (template / blank / skip).
- **History list**: `P/ui/screens/history/HistoryScreen.kt` + `HistoryViewModel.kt`, `P/ui/components/HistoryCard.kt`.
  Each run shows rule name, mode, trigger Manual/Scheduled and status chip (Success / No changes /
  Partial / Failed / Cancelled / Undone / Partially undone / Running). There is filtering per rule and
  by status, grouping by date/rule/status, sorting by time/name, clear all or filtered, and a Trash tab
  for deleted rules (30-day notice). Paged via raw SQL (`RunHistoryRepository.buildHistoryQuery`).
- **Run detail**: `P/ui/screens/historydetail/HistoryDetailScreen.kt` + VM. It shows started, completed,
  duration, trigger, counts (moved/copied/deleted, failed, "Not processed (cancelled)"), error, and the
  "This run has been undone" banner. The paged per-file list has name, `From:`, `To:`, Skipped/Failed
  plus error, and tap-to-open (FileProvider/URI). Undo has progress (`UndoRunUseCase.activeUndoProgress`).
- **Diagnostics**: `P/ui/screens/devoptions/DevOptionsScreen.kt` (hidden developer page). It has
  copy/share/clear for the diagnostic log, a list of folder access grants per rule, "Sync scheduled
  rules" (coalesced reschedule), "Sync log pruning", battery-optimisation/notification/all-files shortcuts,
  and mock rules. What matters for us is the **log contents**: alarm received/delay, worker start delay,
  per-run failure summaries, depth-limit hits, first-occurrence transfer failures (`recordDiagnosticOnce`),
  undo sweep result.
- Settings that touch the engine (`P/ui/screens/settings/`): access mode, log retention days, backup
  folder(s) + auto-export on change + daily scheduled export.

---

## 6. Import/export format — `P/domain/export/RulesBackupJson.kt`

- File `filepipe_backup_<stamp>.json`, written atomically (temp `.<name>.<uuid>.partial`, then rename;
  `P/domain/usecase/ExportRulesUseCase.kt`). kotlinx.serialization with pretty-print,
  `encodeDefaults=true` and `ignoreUnknownKeys=true`.
- Root `AppBackup { version: Int (=12), exportedAtMillis, rules: [RuleBackupDto], history: [RunHistoryBackupDto], settings: SettingsBackupDto? }`.
- `RuleBackupDto` is the `Rule` field list minus `id/createdAt/updatedAt/trashedAt`.
  `recreateDestinationSubfolders` is nullable (null → copy `scanSubdirectories`). Enums are names.
  `schedule = { type, dayOfWeek, hour, minute, intervalHours, usesStartTime? }`.
- `RunHistoryBackupDto` carries `ruleIndexInBackup` (maps history to rules when names repeat) and embeds
  `files: [FileMovedBackupDto]`. Undo statuses are normalised on export.
- Import (`P/domain/usecase/ImportRulesUseCase.kt`):
  - **Merge**: by rule **name**; the last duplicate in the file wins; updates keep the local id,
    sortOrder and createdAt.
  - **Full restore**: replaces rules + history (+ settings) in one transaction, rolls back on failure,
    re-arms schedules and releases old grants.
  - Both reject rules with invalid regexes. Folder grants are not portable.
- For us: the format is a reasonable interchange target. A Rust `serde` model with the same field names
  could read FilePipe backups for migration (optional).

---

## 7. Proposed design for our version (Rust core + Kotlin editor)

### 7.1 Rule struct (serde; stored as JSON or a single SQLite row with a JSON column in the core's DB)

```rust
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields = false)]
pub struct SortRule {
    pub id: RuleId,                     // u64 or UUID; stable across export
    pub name: String,
    pub enabled: bool,
    pub sources: Vec<SourceSpec>,       // absolute paths, canonicalised on save
    pub action: Action,                 // Move { dest: DestSpec } | Copy { dest: DestSpec } | Delete
    pub matcher: Matcher,
    pub conflict: ConflictPolicy,       // Skip | Overwrite | RenameSuffix { style: SuffixStyle } | SkipIfIdentical
    pub triggers: Triggers,
    pub schema_version: u32,
}
pub struct SourceSpec { pub path: Utf8PathBuf, pub recursive: bool, pub max_depth: u8 /* default 32 */ }
pub struct DestSpec {
    pub root: Utf8PathBuf,
    pub template: DestTemplate,         // NEW vs FilePipe; default Flat
    pub mirror_source_subdirs: bool,    // FilePipe's recreateDestinationSubfolders
}
pub enum DestTemplate { Flat, Pattern(String) }   // e.g. "{year}/{month:02}", "{ext}", "{kind}/{year}"
pub struct Matcher {
    pub extensions: ExtSet,             // Any | NoExt | Set(BTreeSet<String>) (+ allow NoExt alongside Set)
    pub kinds: BTreeSet<Kind>,          // NEW: Image|Video|Audio|Document|Archive|Apk… (ext table, optional MIME sniff)
    pub name: Option<NamePattern>,      // Globs(Vec<String>) | Regex(String) — keep FilePipe semantics (globs anchored, regex unanchored, case-insensitive)
    pub exclude: Vec<NamePattern>,
    pub size: RangeInclusiveOpt<u64>,
    pub age: Option<AgeRange>,          // min/max as Duration (not only days); basis = Mtime
    pub orientation: Option<Orientation>,
    pub include_hidden: bool,           // NEW, default false
    pub skip_incomplete: bool,          // NEW, default true (temp-name list, §7.6)
}
pub struct Triggers {
    pub schedule: Option<Schedule>,     // FilePipe's RuleSchedule semantics incl. weekday bitmask → Vec<Weekday>
    pub on_arrival: Option<ArrivalCfg>, // NEW: { quiet_ms: u32 /* 5000 */, settle_checks: u8 /* 2 */ }
    pub shortcut: bool,
}
```

Save-time validation (pure `fn validate(&SortRule) -> Vec<RuleError>`):
- Everything `ValidateRuleUseCase` checks.
- The `RuleConflictDetector` warnings.
- **Plus**: destination equals a source; destination is a descendant of a recursive source (error, or
  auto-add an exclude for the dest subtree); a source is a descendant of the destination; a source or
  destination outside `/storage/emulated/0` or `/storage/XXXX-XXXX`; paths under `Android/data`,
  `Android/obb`, `Android/media`; sources that overlap within a recursive rule (FilePipe's
  redundant-subfolder pruning); a template that renders an absolute path or `..`.

### 7.2 Pure functions (no I/O; host tests via `cargo test` on comrade)

```rust
pub struct FileFacts<'a> { pub rel_path: &'a Utf8Path /* below source root */, pub name: &'a str,
    pub size: u64, pub mtime: SystemTime, pub is_hidden_path: bool, pub orientation: Option<Orientation> }
pub fn extension_of(name: &str) -> Ext;                       // last-dot rule, dotfile = NoExt, trailing '.' = NoExt
pub fn compile(m: &Matcher) -> Result<CompiledMatcher, MatchError>;
pub fn matches(cm: &CompiledMatcher, f: &FileFacts, now: SystemTime) -> MatchVerdict; // Match | Reject(Reason)
pub fn render_dest(d: &DestSpec, f: &FileFacts, src_root: &Utf8Path, tz: &Tz) -> Result<Utf8PathBuf, TemplateError>;
pub fn resolve_conflict(policy: &ConflictPolicy, wanted: &Utf8Path, exists: impl Fn(&Utf8Path) -> bool,
    reserved: &HashSet<Utf8PathBuf>) -> ConflictOutcome;   // Proceed(path) | Overwrite(path) | Skip
pub fn plan(rule: &SortRule, listing: &[ListedFile], dest_view: &dyn DestView, now: SystemTime) -> Plan;
```

- `matches` returns the **reason** for a rejection (extension / name / excluded / size / age /
  orientation / hidden / incomplete), so the preview can explain "why not".
- Orientation stays I/O (EXIF/video header read). The rule asks for it only after the cheap filters
  pass, as FilePipe does; on `FileFacts` it is a lazy field.
- `render_dest` placeholders (proposal):
  - `{year} {month} {day}` from **mtime** (optionally EXIF `DateTimeOriginal` → `{taken_year}`);
  - `{ext}` (lowercase, no dot); `{kind}`; `{source}` (last component of the source root);
  - `{rel_dir}` (the mirror path).
  - Output segments are sanitised: no `/`, `..`, NUL or leading/trailing spaces, FAT-illegal chars
    replaced on `/storage/XXXX-XXXX` targets.
- `plan` is **the** dry run. It resolves conflicts against the disk **and** against names already
  reserved earlier in the same plan (fixes FilePipe's same-name-in-one-batch preview gap). It sorts its
  input (by source index, then by rel_path bytes) so plans are deterministic. Output:
  `Plan { items: Vec<PlanItem { src, dst, op, conflict: ConflictOutcome, size }>, rejected: Vec<(path, Reason)>, warnings }`.

### 7.3 From plan to jobs

- `execute(plan) -> JobId`: **one job per rule run** in the existing engine (`fs-core` job registry; the
  `SPEC.md` §3.2 states and conflict enum). Each `PlanItem` becomes a per-entry op inside the job, not a
  job per file. A batch of rules (schedule coalescing) is several jobs queued one after another (FilePipe
  runs rules strictly in sequence; keep that so rule B sees rule A's output, documented).
- Each item resolves its conflict again **at execution time** (`exists` re-check, atomic create via
  `renameat2(RENAME_NOREPLACE)` / `linkat`, or `O_EXCL` for copies), so the plan is a forecast, not a
  lock. MOVE on the same mount = `renameat2`. Cross-mount (emulated ↔ SD) = copy (`copy_file_range`) +
  fsync + verify size (+ optional BLAKE3) + unlink. Preserve the mtime (`utimensat`; FilePipe's 2 s tolerance).
- "Source unchanged since plan" guard: carry `(size, mtime, ino)` from the listing and skip the item if
  they changed. FilePipe does this only for DELETE; do it for every op.
- **Journal per item, written as each item completes** (not at the end like FilePipe):
  `run_items(run_id, src, dst, size, mtime, outcome, error, undo_state)`. Use the FilePipe statuses
  verbatim for runs (`IN_PROGRESS|SUCCESS|PARTIAL_FAILURE|FAILED|CANCELLED|UNDONE|PARTIAL_UNDONE`) and per
  file (`PENDING|IN_PROGRESS|UNDONE|FAILED`). Record dirs created by the run (`created_dirs`). On startup,
  reconcile `IN_PROGRESS` runs to `FAILED(interrupted)`; their items remain undoable because they were
  journalled.
- Undo = a new job built from the journal, with FilePipe's rules: SKIP on the way back, an already-reverted
  state counts as done, then sweep empty recorded dirs deepest-first. Add a content check before deleting
  a COPY's destination (size+mtime still equal), which FilePipe lacks.
- Optional "remove emptied source dirs" toggle (FilePipe never does this): only dirs below the source
  root, only if empty after the run, never the root itself.
- MediaStore: first verify on blazer whether FUSE-side renames already update MediaStore. If not (or
  for writes via a root helper on `/data/media/0`), batch-notify the touched directories once per job.
  As a platform-signed app, `MediaStore.scanFile` / `MediaScannerConnection` are both available (inferred).

### 7.4 Run log

Rust-side tables `rule_runs` + `run_items` (above) + `rule_state(rule_id, last_run_started_at,
last_run_id, last_arrival_at)`. Retention prune by days, as in `LogPruneWorker`. The Kotlin screens only
read paged slices over JNI (a `ListRequest`-style batch per SPEC §2).

### 7.5 Scheduling on Android

- Keep FilePipe's model: AlarmManager (`setExactAndAllowWhileIdle`; as a platform app, grant
  `SCHEDULE_EXACT_ALARM`/`USE_EXACT_ALARM`) → receiver → re-arm the next alarm first → one-time expedited
  work, unique per rule with KEEP → FGS `dataSync` → JNI `run_rule(rule_id, trigger)`.
- Stale-alarm guard via the schedule key. Re-arm on boot/package-replaced/time/timezone. No catch-up for missed slots.
- Port `nextRunAtMillis` into Rust as a pure function with `chrono-tz` so it is host-tested (DST, the
  week-interval epoch, a multi-day bitmask). Fix the DAILY N>1 phase drift by storing an `anchor_date`.
- Add opt-in constraints (charging / battery-not-low) for heavy COPY rules. FilePipe has none.

### 7.6 "Sort on arrival" via inotify

- Watcher: one Rust thread, the `inotify` crate. Watch each enabled arrival-rule source (recursively
  when `recursive`, adding watches on `IN_CREATE|IN_ISDIR`) for
  `IN_CLOSE_WRITE | IN_MOVED_TO | IN_CREATE | IN_MODIFY | IN_ATTRIB | IN_DELETE_SELF | IN_MOVE_SELF | IN_Q_OVERFLOW`.
- **Completion decision** (pure state machine `ArrivalTracker`, host-testable with a fake clock):
  1. Candidate on `IN_CLOSE_WRITE` or `IN_MOVED_TO` (browsers write `x.crdownload` and then rename to
     `x`, so the final name arrives via `MOVED_TO`).
  2. Ignore names that are hidden (leading `.`, unless `include_hidden`) or that match the temp list:
     `*.crdownload`, `*.part`, `*.partial`, `*.download`, `*.tmp`, `*.temp`, `*.opdownload`, `*.!ut`,
     `*.aria2` (and the file next to a sibling `.aria2`), `~$*`, `.pending-<digits>-*` (MediaStore
     IS_PENDING items on disk), `.trashed-<digits>-*` (MediaStore trash), `*.filepart`, `.nomedia`.
     The list is user-editable and kept in the rule-engine config.
  3. Quiet period: the debounce resets on any `IN_MODIFY`/`IN_CLOSE_WRITE` for that path. Fire after
     `quiet_ms` (default 5 s) of silence.
  4. Settle check: two `statx` reads `settle_ms` apart with equal `(size, mtime, ino)` and `size > 0`
     (empty files are configurable).
  5. Then run the normal `matches` → `plan` (single-file plan) → job. The age filter still applies;
     an arrival rule with min-age is re-checked by a timer instead of being dropped.
- `IN_Q_OVERFLOW`, a watch lost on `DELETE_SELF/MOVE_SELF`, or a process restart → fall back to a full
  scan of that source (the same code path as a scheduled run). Also run a low-frequency safety scan,
  e.g. hourly, because inotify is not a guarantee.
- **Android caveat (inferred, must be verified on blazer before building on it)**: watching
  `/storage/emulated/0/...` watches FUSE inodes. Writes from apps that bypass FUSE (MediaProvider and
  DownloadProvider write to the lower FS on Android 11+) may produce **no** events there. Two options:
  (a) run the watcher in the root helper on `/data/media/0/...`, which sees every write; or (b) add a
  `ContentObserver` on `MediaStore.Files` as a second trigger.
  Test matrix: a Chrome download, a Firefox download, a screenshot, a camera photo, an `adb push`, a
  Termux `cp`, and a share-to-save from another app.
- Process lifetime: the watcher only runs while the process lives. Keep it in the existing file-operation
  FGS only while arrival rules exist (a persistent low-importance notification), or accept "sorted at
  the next schedule/safety scan" when the process is dead. Re-arm the watches on boot via the same receiver.
- Loop guard: the job's own writes into a watched directory are suppressed by keeping a set of
  `(dev, ino)` / destination paths produced by running jobs and dropping their events. Validation already
  forbids dest ⊂ source.

### 7.7 Edge cases host tests must cover

Matching:
- `extension_of`: `a.JPG`, `.gitignore`, `.config.json`, `file.`, `archive.tar.gz`, `noext`, `a..b`,
  unicode names, `[no_ext]` together with real extensions.
- Globs: `*`, `?`, metachars in globs (`a+b(1).jpg`), comma lists with spaces, case-insensitivity, glob
  anchoring vs regex unanchored, an invalid regex rejected at compile (not silently empty).
- Exclude beats include; exclude `*` flagged.
- Size boundaries inclusive (0, equal min=max); age boundaries (exactly N days, future mtime → negative
  age, mtime = 0); min>max flagged.
- Orientation on square, rotated EXIF, unreadable → no match.
- Hidden files and hidden *directories* in a recursive walk; `.nomedia` never moved by an `Any` rule
  unless `include_hidden`.

Destination and conflicts:
- Flat vs mirrored segments; segments with `.`/`..`/empty/whitespace; a template rendering `..` or an
  absolute path → error.
- FAT-illegal chars on SD; date placeholders across DST and timezones; a path component exists as a file.
- `RenameSuffix`: `a.jpg`→`a(1).jpg`, `a(1).jpg` existing → `a(2).jpg`, `a.tar.gz`→`a.tar(1).gz`,
  no extension, dotfile.
- Two sources yielding the same name in one plan (in-plan reservation). Overwrite onto itself (src == dst) must be a no-op/skip.
- SkipIfIdentical by size+hash.

Planning and safety:
- dest == source; dest inside recursive source; source inside dest; overlapping sources dedup
  (canonicalised, symlinked paths); depth limit 32; symlink loop.
- Paths outside the allowed roots, `Android/data`, and `..` rejected.
- A deterministic plan order.
- A file deleted, grown or replaced between plan and execute (the `(size, mtime, ino)` guard).
- Cancellation mid-run (the in-flight item completes, the rest are counted as unprocessed).

Status and journal:
- Every `RunStatus` derivation (empty, all skipped, all failed, mixed, a MOVE whose copy succeeded but
  unlink failed).
- Undo idempotence and resumption from `IN_PROGRESS`.
- An undo where the original slot is now occupied (SKIP → FAILED).
- The empty-dir sweep never deletes pre-existing or non-empty dirs.

Schedules (port of `RuleScheduleBatching`):
- Hours with and without a start time.
- DAILY N>1 anchor.
- WEEKLY multi-day bitmask incl. legacy single-day values, N-week parity from the 1970-01-05 epoch,
  DST transitions, and a "now exactly at slot" boundary.

Arrival tracker:
- `.crdownload`→final rename.
- Repeated `CLOSE_WRITE` (apps that reopen to append).
- Size still changing at the quiet deadline.
- A zero-byte file.
- `IN_Q_OVERFLOW` → full rescan.
- Events from our own job suppressed.
- A watched directory deleted and recreated.

---

## 8. Leave out (unrelated to the engine)

All under `P/` unless noted:
- `update/*` (GitHub/F-Droid/Play/ObtainX update checkers, APK cache, `UpdateCheckWorker`,
  `UpdateAvailableNotifier`, `InAppRatingAutoPrompt`, `AppReviewLauncher`) and
  `app/src/playstore/**` (Play in-app updates and review prompts).
- The cross-promo cards (`ui/screens/settings/AboutSection.kt`), changelog/`SettingsUpdateSection`, and
  the INTERNET permission.
- Theming and appearance: `ui/theme/*`, `AppearanceSection.kt`, custom fonts, seed colours, progressive
  blur, haptics, UI scale, gradient background.
- Onboarding title and permission screens, FAQ/help (`ui/screens/help/*`), `SimpleMarkdown`.
- Dev options mock rules (`devtools/DevMockFileMove.kt` and its branches in `RulesViewModel`/`UndoRunUseCase`).
- The SAF/access-mode machinery listed in §4.
- Rule icon/emoji, card compact mode, swipe-action settings (cosmetic; reuse our file manager's conventions).
- The legacy DB rename `media_organizer.db` → `filepipe.db` and its migrations 1→12 (we start fresh;
  only the JSON backup reader is worth keeping, and only if FilePipe import is wanted).
