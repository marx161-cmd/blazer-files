package dev.blazer.files

/**
 * The whole JNI surface.  One method per bridge call, all coarse: buffers in
 * the 7.5 wire formats, jobs polled, questions answered by id.
 *
 * Do not add per-entry methods here.  The Kotlin side reads the listing buffer
 * by index instead (see `wire.ListingModel`).
 */
object NativeBridge {

    init {
        System.loadLibrary("blazer_fs_core")
    }

    external fun nativeAbiVersion(): Int
    external fun nativeContextNew(workers: Int): Long
    external fun nativeContextFree(ctx: Long)

    /** Where the shipped root daemon was extracted to (see RootSupport). */
    external fun nativeSetRootdPath(ctx: Long, path: ByteArray): Int
    external fun nativeLastError(): String?

    /** The typed error code behind [nativeLastError] (see logic/NetStates). */
    external fun nativeLastErrorCode(): Int

    // network places (SFTP and SMB); all of these are off the main thread.
    // `secret` is a password, or null when the place has none; it is never
    // logged and never part of `spec`.
    external fun nativeNetPlaceSet(
        ctx: Long,
        id: Int,
        spec: ByteArray,
        identity: ByteArray?,
        knownHosts: ByteArray?,
        secret: ByteArray?,
    ): Int
    external fun nativeNetPlaceClear(ctx: Long, id: Int): Int
    external fun nativeNetProbe(ctx: Long, id: Int, timeoutMs: Long): Int
    external fun nativeNetHostKeyOffer(ctx: Long, id: Int): ByteArray?
    external fun nativeNetHostKeyAccept(ctx: Long, id: Int, fingerprint: ByteArray): Int
    external fun nativeNetHostKeyReplace(ctx: Long, id: Int, fingerprint: ByteArray): Int
    external fun nativeNetDisconnect(ctx: Long, id: Int): Int

    /**
     * The disk shares of the SMB server in [spec] (`smb://[domain\\]user@host:port`),
     * as JSON `[{"name":…,"remark":…}]`, logging in once with [secret]; null on
     * error ([nativeLastError]).  Blocking network call: off the main thread.
     */
    external fun nativeSmbShares(spec: ByteArray, secret: ByteArray?): ByteArray?

    /** The app's cache folder: Immich uploads are staged under it. */
    external fun nativeSetCacheDir(ctx: Long, path: ByteArray): Int

    /** An Immich asset's server thumbnail (WebP; [large] = JPEG preview), or null. */
    external fun nativeImmichThumb(ctx: Long, location: ByteArray, large: Boolean): ByteArray?

    // listings
    external fun nativeList(
        ctx: Long,
        location: ByteArray,
        sort: Int,
        reverse: Boolean,
        showHidden: Boolean,
    ): Long
    external fun nativeListBytes(ctx: Long, listing: Long): ByteArray?
    external fun nativeResort(
        ctx: Long,
        listing: Long,
        sort: Int,
        reverse: Boolean,
        showHidden: Boolean,
    ): IntArray?
    external fun nativeListFree(ctx: Long, listing: Long): Int
    external fun nativeMimeTable(ctx: Long): ByteArray?

    // properties / capacity / caps
    external fun nativeProperties(ctx: Long, location: ByteArray, recursive: Boolean): ByteArray?
    external fun nativeStatfs(ctx: Long, location: ByteArray): ByteArray?
    external fun nativeCaps(ctx: Long, location: ByteArray): Long

    // document handles (provider IO; read and write since phase 3b)
    /**
     * Handle id (> 0), or a negative typed error code.  [mode] is one of the
     * `OpenMode.NATIVE_*` codes (0 read, 1 write+truncate, 2 read+write,
     * 3 append, 4 read+write+truncate).  Creating a document is not part of an
     * open: a write mode on a missing document is `NotFound`.
     */
    external fun nativeDocOpen(ctx: Long, location: ByteArray, mode: Int): Long

    /** Fills [buf] from [offset]; bytes read (0 at EOF), negative on error. */
    external fun nativeDocRead(handle: Long, offset: Long, buf: ByteArray): Int

    /** Writes [buf] at [offset]; the whole array written, negative on error. */
    external fun nativeDocWrite(handle: Long, offset: Long, buf: ByteArray): Int

    /** Flushes without closing (a read-only handle refuses); 0 or negative. */
    external fun nativeDocFsync(handle: Long): Int

    /**
     * Truncates the handle's document to 0 bytes; 0 or a negative typed code (a
     * read-only handle refuses).
     *
     * Separate from [nativeDocOpen] on purpose: the provider opens **without**
     * truncating, creates the proxy fd, and only then truncates, so a failure
     * before this call (including a refused fd) leaves the file intact.
     */
    external fun nativeDocTruncate(handle: Long): Int

    /** The size a proxy fd reports, or -1 when unknown (check the error code). */
    external fun nativeDocSize(handle: Long): Long

    /**
     * 0, or a negative typed error code (a second close is a typed error).
     * Closing a write handle finishes it: the flush the caller asked for, or
     * would have asked for had it not crashed.
     */
    external fun nativeDocClose(handle: Long): Int

    // one-shot filesystem operations (provider create / delete / rename)
    /**
     * One operation on one location: `op` is `DocumentOps.FS_OP_*` (1 mkdir,
     * 2 exclusive empty file, 3 remove a file or empty directory, 4 rename),
     * `other` is the rename destination (null otherwise), `mode` is creation
     * mode bits (0 = default).  Returns 0, or a negative typed error code that
     * `documentOps` maps; the text is in [nativeLastError].
     *
     * Every one of these is refused for a network place before any connection
     * is opened, and a rename never replaces an existing name.
     */
    external fun nativeFsOp(
        ctx: Long,
        op: Int,
        location: ByteArray,
        other: ByteArray?,
        mode: Int,
    ): Int

    // live refresh
    external fun nativeWatchStart(ctx: Long, location: ByteArray): Long
    external fun nativeWatchPoll(handle: Long): ByteArray?
    external fun nativeWatchEnded(handle: Long): Boolean
    external fun nativeWatchStop(handle: Long)

    // search
    external fun nativeSearchStart(ctx: Long, root: ByteArray, query: ByteArray, maxResults: Int): Long
    external fun nativeSearchPoll(ctx: Long, handle: Long): ByteArray?
    external fun nativeSearchDone(handle: Long): Boolean
    external fun nativeSearchCancel(handle: Long)
    external fun nativeSearchError(handle: Long): ByteArray?
    external fun nativeSearchFree(handle: Long)

    // jobs
    external fun nativeJobSubmit(
        ctx: Long,
        kind: Int,
        target: ByteArray,
        sources: Array<ByteArray>,
        extra: ByteArray?,
    ): Long
    external fun nativeJobSnapshot(ctx: Long, job: Long): ByteArray?
    external fun nativeJobSnapshots(ctx: Long): ByteArray?
    external fun nativeJobQuestion(ctx: Long, job: Long): ByteArray?
    external fun nativeJobAnswer(
        ctx: Long,
        job: Long,
        questionId: Int,
        bit: Int,
        all: Boolean,
        name: ByteArray?,
    ): Int
    external fun nativeJobPause(ctx: Long, job: Long): Int
    external fun nativeJobResume(ctx: Long, job: Long): Int
    external fun nativeJobCancel(ctx: Long, job: Long): Int
    external fun nativeJobResults(ctx: Long, job: Long): ByteArray?
    external fun nativeJobError(ctx: Long, job: Long): ByteArray?

    /**
     * 1 when the job's changed-path list ([nativeJobResults]) was cut at the
     * core's cap, 0 when complete, -1 when it cannot tell: a closed context or
     * a job the core does not know (`job_extras.rs`).  Only 0 lets a retry
     * be derived from the list ([dev.blazer.files.logic.RetryRules]).
     */
    external fun nativeJobResultsTruncated(ctx: Long, job: Long): Int

    // -- round 4: exact "Retry these" + planned size (rust-jni job_extras.rs) --

    /**
     * The per-item outcomes of a copy/move ('BLO1', decoded by
     * [dev.blazer.files.logic.RetryRules.decode]); null for a closed context
     * or a job the core does not know (cannot tell).
     */
    external fun nativeJobOutcomes(ctx: Long, job: Long): ByteArray?

    /**
     * A copy/move ([kind]) like [nativeJobSubmit], plus [policy] (the sticky
     * "apply to all" bits of `fs_jobs::policy`) and, when [targets] is not
     * null, one exact destination path per source on the target folder's
     * backend (an empty entry = folder + name) with one [replace] flag each
     * (the user already answered Replace / Merge for it).  [prune] (a move
     * retry only, null = none): bridge locations of source folders the core
     * removes afterwards IF they are then empty, deepest first; a plain
     * rmdir each, never recursive.  Job id or a negative error code.
     */
    external fun nativeJobSubmitEx(
        ctx: Long,
        kind: Int,
        target: ByteArray,
        sources: Array<ByteArray>,
        targets: Array<ByteArray>?,
        replace: BooleanArray?,
        policy: Int,
        prune: Array<ByteArray>?,
        extra: ByteArray?,
    ): Long

    /** Counts files / folders / bytes of [sources] on a core thread (0 = default limits); id > 0 or a negative code. */
    external fun nativePrescanStart(ctx: Long, sources: Array<ByteArray>, maxEntries: Long, maxMillis: Long): Long

    /** `state u8 | complete u8 | files | dirs | bytes | unreadable` (u64 LE); null for an unknown id. */
    external fun nativePrescanPoll(id: Long): ByteArray?

    /** Cancels and forgets the pre-scan. */
    external fun nativePrescanFree(id: Long)

    // -- checksums on demand (rust-jni hashing.rs, round 3) -------------------

    /** Starts BLAKE3 / SHA-256 ([dev.blazer.files.logic.PropertyFacts] bits) of [location]; id > 0 or a negative code. */
    external fun nativeChecksumStart(ctx: Long, location: ByteArray, algos: Int): Long

    /** The session's status record (`PropertyFacts.decodeStatus`), null for an unknown id. */
    external fun nativeChecksumPoll(id: Long): ByteArray?

    external fun nativeChecksumCancel(id: Long)

    /** Cancels and forgets the session. */
    external fun nativeChecksumFree(id: Long)

    // -- batch rename RegEx (rust-jni batch_rename.rs, round 4 fix) ----------

    /**
     * Every match of [pattern] in each of the [count] NUL-joined [names]
     * replaced by [replacement], in the linear-time `regex` crate (never
     * hangs); answer decoded by [dev.blazer.files.logic.RegexRename.decode].
     * Pure CPU, no context.
     */
    external fun nativeRegexRename(names: ByteArray, count: Int, pattern: ByteArray, replacement: ByteArray): ByteArray?

    // -- folder row counts (rust-jni counts.rs, round 4 fix) ----------------

    /** A new cancel token for [nativeCountEntries] (> 0). */
    external fun nativeCountToken(): Long

    /** Stops a running count at its next entry. */
    external fun nativeCountCancel(token: Long)

    /** Cancels and forgets the token. */
    external fun nativeCountFree(token: Long)

    /**
     * The entries of the folder at [location] (dot-names only when [hidden]),
     * names only, no listing built; stops past [cap] (a result above it =
     * "more").  Phone storage, or the root daemon only when it already runs;
     * negative code otherwise.  Blocking: off the main thread.
     */
    external fun nativeCountEntries(ctx: Long, token: Long, location: ByteArray, hidden: Boolean, cap: Long): Long
    external fun nativeJobForget(ctx: Long, job: Long): Int

    // archives as folders (location tag 4)
    /**
     * Gives the archive that [location] (tag 4) points into a password, or
     * clears it when [password] is null/empty.  0 or a negative typed code.
     */
    external fun nativeArchivePassword(ctx: Long, location: ByteArray, password: ByteArray?): Int

    /** Closes an archive the pane no longer shows: 1 was open, 0 was not, negative on error. */
    external fun nativeArchiveForget(ctx: Long, location: ByteArray): Int

    // the sorter (a rule is fs_sort::SortRule's serde JSON, see logic/SortRules)
    /**
     * Dry run: JSON with `errors`, counts and up to 400 items; lists files (off
     * main).  [trash] = a trash root for a Delete rule, or null for the source
     * volume's own `.blazer-trash` (a rename, no copy).
     */
    external fun nativeSortPlan(ctx: Long, rule: ByteArray, trash: ByteArray?): ByteArray?

    /**
     * Plans afresh and starts the run as one job: job id, 0 when there is
     * nothing to do (no job, no journal run), or a negative typed code.  A
     * Delete rule moves into `trash/<run id>/`.
     */
    external fun nativeSortRun(ctx: Long, rule: ByteArray, journal: ByteArray, trash: ByteArray?): Long

    /** Starts a sort-on-arrival watcher for one rule: a watch id (> 0) or a negative code. */
    external fun nativeSortWatchStart(ctx: Long, rule: ByteArray, journal: ByteArray, trash: ByteArray?): Long

    /** Stops a watcher: 1 stopped, 0 unknown. */
    external fun nativeSortWatchStop(id: Long): Int

    /** The trash: 0 usage, 1 empty, 2 expire > 30 days; JSON `{files, bytes, removed, roots}`. */
    external fun nativeSortTrash(journal: ByteArray, action: Int): ByteArray?

    /** The journal's runs, newest first (JSON array). */
    external fun nativeSortHistory(journal: ByteArray): ByteArray?

    /**
     * History's actions on a file kept aside and left in the trash (a run's
     * `kept_files`): [action] 1 Restore ([asName] = "Restore as" that name,
     * null = its own), 2 Delete.  JSON `{restored}`, `{taken, suggest}` or
     * `{deleted}`; null on error.  Blocking: off the main thread.
     */
    external fun nativeSortKept(journal: ByteArray, action: Int, runId: Long, kept: ByteArray, asName: ByteArray?): ByteArray?

    /** Undoes one run; a JSON report.  Synchronous (off main). */
    external fun nativeSortUndo(ctx: Long, journal: ByteArray, runId: Long): ByteArray?

    /** Validation only, no listing: JSON `{"errors":[…]}`. */
    external fun nativeSortValidate(rule: ByteArray): ByteArray?

    /**
     * A preview Run can execute as shown: JSON with EVERY item and a
     * `plan_id` (kept 30 min); lists files (off main).
     */
    external fun nativeSortPreview(ctx: Long, rule: ByteArray, journal: ByteArray, trash: ByteArray?): ByteArray?

    /**
     * Runs exactly the previewed plan: JSON `{job, stale_count, stale}`
     * (files changed since the preview are left out); null + error when the
     * preview expired, was used, or the rule changed since.
     */
    external fun nativeSortRunPreview(ctx: Long, planId: Long, rule: ByteArray, journal: ByteArray): ByteArray?

    /** Drops journal runs older than 90 days (never one whose trash exists): count or negative code. */
    external fun nativeSortPrune(journal: ByteArray): Long

    /** The running arrival watchers: JSON `[{id, folders, partial, ready}]` (partial = folder limit hit). */
    external fun nativeSortWatchStatus(): ByteArray?

    /**
     * Overlap warnings for [rule] next to [others] (a JSON array of rules):
     * JSON `[{rule_id, rule_name, kind, certain, why}]`; kind `same_files`,
     * `feeds` or `fed_by`.  No listing.
     */
    external fun nativeSortOverlaps(rule: ByteArray, others: ByteArray): ByteArray?

    /**
     * A run started in the background ([trigger] 1 catch-up, 2 schedule):
     * like [nativeSortRun]; its result comes through [nativeSortEventsWait].
     */
    external fun nativeSortRunBackground(ctx: Long, rule: ByteArray, journal: ByteArray, trash: ByteArray?, trigger: Int): Long

    /**
     * Background runs (on arrival, catch-up, schedule) finished since the last
     * call: JSON `[{rule_id, rule_name, run_id, op, done, failed, skipped,
     * replaced, trigger}]`.  BLOCKS until one finishes, [timeoutMs] passes
     * (0 = no limit) or [nativeSortEventsInterrupt]; then `[]`.
     */
    external fun nativeSortEventsWait(timeoutMs: Long): ByteArray?

    /** Wakes every waiting [nativeSortEventsWait]. */
    external fun nativeSortEventsInterrupt(): Int
}
