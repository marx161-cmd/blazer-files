package dev.blazer.files.logic

import dev.blazer.files.wire.ChangedPaths
import dev.blazer.files.wire.JobSnapshot
import dev.blazer.files.wire.PathChange

/**
 * "Retry these" after a copy or move that left items out (round 3).
 *
 * The core records, per job, the paths it changed (`record_change`: a
 * `Created` destination per copied file or created folder, a `Removed`
 * source per moved item) — up to 10,000 of them, with a truncation flag.  It
 * does **not** record which top-level source finished: there is no per-item
 * outcome.  So the unfinished items are derived from the change list, and a
 * retry is offered **only for an item it can redo exactly** (lead's
 * decision, fix round 2026-12-16).  Everything else is listed as "not
 * retried: copy it again by hand".
 *
 * - **Move, a file: exact.**  Done when its own `Removed` record exists
 *   (full source path, so same names from different folders never mix).
 * - **Copy, a file: exact up to renames.**  Done when a `Created` record lands
 *   directly in the destination under its name, or under a "Keep both" name
 *   derived from it (`name (1).ext`).  When two or more sources of the job
 *   could produce the same destination name (the same name from different
 *   folders, or `a.jpg` next to `a (1).jpg`), a record cannot be pinned on
 *   one of them: that whole group is "cannot tell" -> not retried.
 * - **A folder (copy or move).**  A failed child leaves no trace, so a
 *   folder is never proven complete by its records except by a clean run to
 *   the end (copy) or its own `Removed` record (move).  An unfinished folder
 *   is retried only when the retry merges into a folder **the first run
 *   created**: it arrived under its own name (or not at all) in a destination
 *   that did not hold that name before the run ([Spec.preexisting], probed at
 *   submit).  A folder that arrived under a "Keep both" name, or whose name
 *   the destination already held (a Merge / Replace answer, or unknown), is
 *   not retried: re-submitting it would ask DirOntoDir against the user's own
 *   folder, and redoing only its missing children needs their names, which
 *   the change list never has (MISSING.md: needs a per-item result).
 */
object RetryRules {

    /** [plan]'s list status: what `nativeJobResultsTruncated` reported. */
    const val LIST_COMPLETE = 0
    const val LIST_TRUNCATED = 1
    /** The core does not know the job (forgotten) or the context is closed. */
    const val LIST_UNKNOWN = -1

    /** What a copy/move was submitted with, kept on the job for a retry. */
    class Spec(
        val move: Boolean,
        /** Bridge locations, in submission order. */
        val sources: List<ByteArray>,
        val isDir: List<Boolean>,
        /** The destination folder's bridge location and path. */
        val target: ByteArray,
        val targetPath: PathBytes,
        /** The clipboard generation of a paste (a retried cut clears it when done). */
        val clipGeneration: Long? = null,
        /**
         * Per source: true when the destination held the source's name before
         * the run **or that is not known** (probe failed / not probed).  Only
         * false lets an unfinished folder be retried.  Ignored for files.
         */
        val preexisting: List<Boolean> = List(sources.size) { true },
    ) {
        init {
            require(sources.size == isDir.size) { "one isDir per source" }
            require(sources.size == preexisting.size) { "one preexisting per source" }
        }
    }

    sealed class Outcome {
        /** The change list cannot tell anything ([reason]: LIST_TRUNCATED / LIST_UNKNOWN). */
        data class CannotTell(val reason: Int) : Outcome()

        /** [retry]: sources to resubmit as they are; [byHand]: unfinished, not retried. */
        data class Plan(val retry: List<Int>, val byHand: List<Int>) : Outcome() {
            val isEmpty: Boolean get() = retry.isEmpty() && byHand.isEmpty()
        }
    }

    /**
     * True when a finished copy/move should offer "Retry these": it failed,
     * or it finished with errors (items the user had to skip).  A cancel is
     * the user's own decision and a clean finish has nothing to retry.
     */
    fun worthOffering(state: Int, errors: Long): Boolean =
        state == JobSnapshot.STATE_FAILED || (state == JobSnapshot.STATE_DONE && errors > 0)

    /**
     * The unfinished sources of [spec], split into what a retry redoes exactly
     * and what it must leave to the user.  [listStatus] is the core's flag for
     * [changes] (only [LIST_COMPLETE] can be read); [finished] = the job ran
     * to its end (state DONE); [errors] = the snapshot's error count.
     *
     * Linear in sources + changes: the lookups are built once (10k changes
     * cost a few ms, so this runs on the main thread).
     */
    fun plan(
        spec: Spec,
        changes: List<PathChange>,
        listStatus: Int,
        finished: Boolean,
        errors: Long,
    ): Outcome {
        if (listStatus != LIST_COMPLETE) {
            return Outcome.CannotTell(if (listStatus == LIST_TRUNCATED) LIST_TRUNCATED else LIST_UNKNOWN)
        }
        val n = spec.sources.size
        val paths = spec.sources.map { pathOf(it) }
        val names = paths.map { it?.name }

        // Names created directly in the destination: exact, and by the name a
        // "Keep both" record was derived from.
        val target = spec.targetPath.display.trimEnd('/')
        val createdExact = HashSet<String>()
        val createdKeptBoth = HashSet<String>()
        var removed: HashSet<String>? = null
        if (spec.move) removed = HashSet()
        for (c in changes) {
            when (c.kind) {
                ChangedPaths.CREATED -> {
                    val name = directChildName(target, c.path) ?: continue
                    createdExact.add(name)
                    keptBothBase(name)?.let { createdKeptBoth.add(it) }
                }
                ChangedPaths.REMOVED -> removed?.add(c.path)
            }
        }

        // Sources whose destination names can be confused with another source's.
        val confusable = confusableSources(names)
        val foldersProven = finished && errors == 0L
        val retry = ArrayList<Int>()
        val byHand = ArrayList<Int>()
        for (i in 0 until n) {
            val p = paths[i]
            val name = names[i]
            if (p == null || name == null) {
                // No path to match: a file is resubmitted (the copy asks about
                // an existing one), a folder cannot be placed.
                if (spec.isDir[i]) byHand.add(i) else retry.add(i)
                continue
            }
            if (spec.move) {
                // Moving onto its own folder (same backend, same place) is a
                // no-op, never "unfinished".
                if (p.parent == spec.targetPath && sameBackend(spec.sources[i], spec.target)) continue
                if (p.display in removed!!) continue
                if (!spec.isDir[i]) {
                    retry.add(i)
                    continue
                }
            } else if (!spec.isDir[i]) {
                when {
                    confusable[i] -> byHand.add(i)
                    name in createdExact || name in createdKeptBoth -> {}
                    else -> retry.add(i)
                }
                continue
            }
            // A folder, not proven done by a Removed record (move).
            if (confusable[i]) {
                byHand.add(i)
                continue
            }
            val arrivedExact = name in createdExact
            val arrivedRenamed = name in createdKeptBoth
            if (!spec.move && foldersProven && (arrivedExact || arrivedRenamed)) continue
            when {
                arrivedRenamed -> byHand.add(i)
                spec.preexisting[i] -> byHand.add(i)
                // New in the destination: a retry merges into the folder the
                // first run created (or creates it).
                else -> retry.add(i)
            }
        }
        return Outcome.Plan(retry, byHand)
    }

    /**
     * Per source: true when another source of the job could produce the same
     * destination name — the same name, or one is a "Keep both" form of the
     * other (`a.jpg` / `a (1).jpg`).  Linear: counts by name and by base.
     */
    fun confusableSources(names: List<String?>): BooleanArray {
        val count = HashMap<String, Int>()
        val baseCount = HashMap<String, Int>()
        for (nm in names) {
            if (nm == null) continue
            count[nm] = (count[nm] ?: 0) + 1
            keptBothBase(nm)?.let { baseCount[it] = (baseCount[it] ?: 0) + 1 }
        }
        return BooleanArray(names.size) { i ->
            val nm = names[i] ?: return@BooleanArray false
            (count[nm] ?: 0) > 1 ||
                (baseCount[nm] ?: 0) > 0 ||
                keptBothBase(nm)?.let { (count[it] ?: 0) > 0 } == true
        }
    }

    /** `photo (1).jpg` / `photo (12).jpg` / `dir (2)` for `photo.jpg` / `dir`. */
    fun keptBothName(original: String, candidate: String): Boolean {
        if (candidate == original) return false
        val dot = original.lastIndexOf('.')
        val stem = if (dot > 0) original.substring(0, dot) else original
        val ext = if (dot > 0) original.substring(dot) else ""
        if (!candidate.startsWith(stem) || !candidate.endsWith(ext)) return false
        if (candidate.length < stem.length + ext.length) return false
        val middle = candidate.substring(stem.length, candidate.length - ext.length)
        // fs-jobs `dupname`: "stem (n).ext"
        return KEEP_BOTH_SUFFIX.matches(middle)
    }

    /**
     * The name a "Keep both" [candidate] was derived from (`photo (1).jpg` ->
     * `photo.jpg`), or null when it is not of that form.  Inverse of
     * [keptBothName]: `keptBothName(keptBothBase(c)!!, c)` holds.
     */
    fun keptBothBase(candidate: String): String? {
        val dot = candidate.lastIndexOf('.')
        val stem = if (dot > 0) candidate.substring(0, dot) else candidate
        val ext = if (dot > 0) candidate.substring(dot) else ""
        val m = KEEP_BOTH_TAIL.find(stem) ?: return null
        val base = stem.substring(0, m.range.first) + ext
        return base.takeIf { it.isNotEmpty() && keptBothName(it, candidate) }
    }

    /**
     * True when two bridge locations live in the same backend and place: the
     * same tag, and for a network place (3) / an archive (4) the same spec /
     * archive file.  A root (2) and a device (0) path are different places.
     */
    fun sameBackend(a: ByteArray, b: ByteArray): Boolean {
        if (a.isEmpty() || b.isEmpty() || a[0] != b[0]) return false
        return when (a[0].toInt()) {
            3, 4 -> {
                val pa = prefixLen(a) ?: return false
                val pb = prefixLen(b) ?: return false
                pa == pb && a.copyOfRange(0, pa).contentEquals(b.copyOfRange(0, pb))
            }
            else -> true
        }
    }

    /** Tag + length + spec bytes of a tag 3 / 4 location, or null when malformed. */
    private fun prefixLen(location: ByteArray): Int? {
        if (location.size < 3) return null
        val len = (location[1].toInt() and 0xFF) or ((location[2].toInt() and 0xFF) shl 8)
        return (3 + len).takeIf { it <= location.size }
    }

    /**
     * The backend path of a bridge location: tags 0 / 2 carry the path, tag 3
     * puts the place spec in front, tag 4 the archive file (its inner path is
     * the path).  Null for anything else.
     */
    fun pathOf(location: ByteArray): PathBytes? {
        if (location.isEmpty()) return null
        return when (location[0].toInt()) {
            0, 2 -> PathBytes.of(location.copyOfRange(1, location.size))
            3, 4 -> {
                val start = prefixLen(location) ?: return null
                PathBytes.of(location.copyOfRange(start, location.size))
            }
            else -> null
        }?.takeIf { it.bytes.isNotEmpty() }
    }

    /**
     * The name of [path] when it sits directly in [dir] (given without a
     * trailing slash; "" for `/`), else null.  No substring per non-match.
     */
    private fun directChildName(dir: String, path: String): String? {
        val end = if (path.endsWith('/')) path.trimEnd('/').length else path.length
        if (end <= dir.length + 1) return null
        if (!path.startsWith(dir) || path[dir.length] != '/') return null
        val start = dir.length + 1
        if (path.indexOf('/', start).let { it in 0 until end }) return null
        return path.substring(start, end)
    }

    private val KEEP_BOTH_SUFFIX = Regex(""" \(\d+\)""")
    private val KEEP_BOTH_TAIL = Regex(""" \(\d+\)$""")
}
