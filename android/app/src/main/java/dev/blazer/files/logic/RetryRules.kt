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
 * outcome and copy/move add no warning texts.  So the unfinished items are
 * derived from the change list:
 *
 * - **Move: exact.**  A source is done when its own `Removed` record exists;
 *   a folder is removed only after every child moved (`all_ok`), so a folder
 *   with one failed child stays unfinished.
 * - **Copy, a file: exact** up to renames.  Done when a `Created` record lands
 *   directly in the destination under its name, or under a name a "Keep
 *   both" answer derived from it (`name (1).ext`).  A typed rename that is not
 *   derived from the name cannot be matched: that file is offered again (the
 *   copy then asks about the existing file).
 * - **Copy, a folder: not decidable.**  Its `Created` record is written when
 *   the folder is made, before its children; a failed child leaves no trace.
 *   A folder is therefore offered again whenever the job had errors or did
 *   not run to its end — the retry merges it and asks about each file that
 *   already arrived ("Skip" + "Apply to all" keeps them).
 */
object RetryRules {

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
    ) {
        init {
            require(sources.size == isDir.size) { "one isDir per source" }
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
     * The indices of [spec]'s sources that did not complete, or null when the
     * change list cannot tell ([truncated]: more than the core keeps).
     *
     * [finished] = the job ran to its end (state DONE); [errors] = the
     * snapshot's error count.
     */
    fun unfinished(
        spec: Spec,
        changes: List<PathChange>,
        truncated: Boolean,
        finished: Boolean,
        errors: Long,
    ): List<Int>? {
        if (truncated) return null
        val paths = spec.sources.map { pathOf(it) }
        if (spec.move) {
            val removed = changes.filter { it.kind == ChangedPaths.REMOVED }.map { it.path }.toHashSet()
            return paths.indices.filter { i ->
                val p = paths[i] ?: return@filter true
                // Moving onto its own folder is a no-op, never "unfinished".
                if (p.parent == spec.targetPath) return@filter false
                p.display !in removed
            }
        }
        val target = spec.targetPath.display
        // Names created directly in the destination, in order.
        val created = changes
            .filter { it.kind == ChangedPaths.CREATED && parentOf(it.path) == target }
            .map { nameOf(it.path) }
            .toMutableList()
        val done = BooleanArray(paths.size)
        // 1) exact names
        for (i in paths.indices) {
            if (spec.isDir[i]) continue
            val name = paths[i]?.name ?: continue
            val at = created.indexOf(name)
            if (at >= 0) {
                done[i] = true
                created.removeAt(at)
            }
        }
        // 2) "Keep both" names derived from the source name
        for (i in paths.indices) {
            if (done[i] || spec.isDir[i]) continue
            val name = paths[i]?.name ?: continue
            val at = created.indexOfFirst { keptBothName(name, it) }
            if (at >= 0) {
                done[i] = true
                created.removeAt(at)
            }
        }
        // 3) folders: only a clean, complete run proves them
        val foldersProven = finished && errors == 0L
        for (i in paths.indices) {
            if (!spec.isDir[i]) continue
            val name = paths[i]?.name ?: continue
            val made = changes.any { it.kind == ChangedPaths.CREATED && parentOf(it.path) == target && (nameOf(it.path) == name || keptBothName(name, nameOf(it.path))) }
            done[i] = made && foldersProven
        }
        return paths.indices.filter { !done[it] }
    }

    /** `photo (1).jpg` / `photo (12).jpg` / `dir (2)` for `photo.jpg` / `dir`. */
    fun keptBothName(original: String, candidate: String): Boolean {
        if (candidate == original) return false
        val dot = original.lastIndexOf('.')
        val stem = if (dot > 0) original.substring(0, dot) else original
        val ext = if (dot > 0) original.substring(dot) else ""
        if (!candidate.startsWith(stem) || !candidate.endsWith(ext)) return false
        val middle = candidate.substring(stem.length, candidate.length - ext.length)
        // fs-jobs `dupname`: "stem (n).ext"
        return Regex(""" \(\d+\)""").matches(middle)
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
                if (location.size < 3) return null
                val len = (location[1].toInt() and 0xFF) or ((location[2].toInt() and 0xFF) shl 8)
                if (3 + len > location.size) return null
                PathBytes.of(location.copyOfRange(3 + len, location.size))
            }
            else -> null
        }?.takeIf { it.bytes.isNotEmpty() }
    }

    private fun parentOf(path: String): String {
        val trimmed = path.trimEnd('/')
        val i = trimmed.lastIndexOf('/')
        return if (i <= 0) "/" else trimmed.substring(0, i)
    }

    private fun nameOf(path: String): String = path.trimEnd('/').substringAfterLast('/')
}
