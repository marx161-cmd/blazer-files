package dev.blazer.files.logic

/**
 * Range ticking (round 3): a long press on a row's icon while something is
 * ticked ticks every row between the last ticked row (the anchor) and that
 * row — the visible rows of the **same folder** only.  Rows of an expanded
 * subfolder in between, root rows and rows of other folders are skipped, and
 * the anchor must be in the same folder as the target.
 */
object RangeSelect {

    sealed class Result {
        /** Indices (into the visible rows) to tick, anchor and target included. */
        class Tick(val indices: List<Int>) : Result()

        /** Nothing ticked, or the anchor is no longer on screen. */
        object NoAnchor : Result()

        /** The anchor lives in another folder than the target. */
        object OtherFolder : Result()
    }

    /**
     * @param rows the visible rows, in screen order
     * @param anchor the last ticked entry (parent + raw name), or null
     * @param target the long-pressed row's index
     * @param isEntry true for a row that can be ticked at all (not a root row,
     *   not a search header); a picker also passes its type filter here
     */
    fun between(
        rows: List<RowSelection>,
        anchor: PathKey?,
        target: Int,
        isEntry: (Int) -> Boolean,
    ): Result {
        if (anchor == null || target !in rows.indices) return Result.NoAnchor
        val folder = rows[target].parentPath
        val a = rows.indices.firstOrNull { i ->
            isEntry(i) && rows[i].parentPath == anchor.parent && rows[i].rawName.contentEquals(anchor.name)
        } ?: return Result.NoAnchor
        if (anchor.parent != folder) return Result.OtherFolder
        val lo = minOf(a, target)
        val hi = maxOf(a, target)
        val out = ArrayList<Int>(hi - lo + 1)
        for (i in lo..hi) {
            if (rows[i].parentPath == folder && isEntry(i)) out.add(i)
        }
        return Result.Tick(out)
    }
}
