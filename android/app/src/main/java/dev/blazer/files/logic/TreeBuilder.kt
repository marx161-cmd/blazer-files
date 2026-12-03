package dev.blazer.files.logic

import dev.blazer.files.ui.Row
import dev.blazer.files.wire.ListingModel

/**
 * Flattens one expanded directory tree into rows.
 *
 * Pure on purpose: the review's C1 (the builder recursing into the same node
 * because every row carried its parent's path) is covered by a unit test that
 * feeds this function a nested fixture through the real listing decoder.
 *
 * Every row's path is parent + name by construction (`Row.pathBytes`), so a
 * directory row can never be equal to the directory it was listed from.
 */
object TreeBuilder {

    const val MAX_ROWS = 50_000
    const val MAX_DEPTH = 32

    class Result(val rows: List<Row>, val truncated: Boolean)

    /**
     * @param root        the directory whose children become the first rows
     * @param expanded    directories whose children are inlined
     * @param modelOf     the current listing of a directory, or null
     * @param filter      when set, a file row is kept only if this returns true
     *                    (directories are always kept so they stay navigable;
     *                    the picker uses it to hide non-matching types, N5)
     * @param containers  when set, a FILE row whose path it accepts is walked
     *                    into like a directory (an archive opened as a folder)
     */
    @JvmOverloads
    fun build(
        root: PathBytes,
        expanded: Set<PathBytes>,
        maxRows: Int = MAX_ROWS,
        modelOf: (PathBytes) -> ListingModel?,
        filter: ((Row) -> Boolean)? = null,
        containers: ((PathBytes) -> Boolean)? = null,
    ): Result {
        val out = ArrayList<Row>()
        val truncated = append(root, 1, expanded, modelOf, filter, containers, out, maxRows)
        return Result(out, truncated)
    }

    /**
     * The directories a pane must have listed for [to] to appear as a row of
     * [from], in order and inclusive of both ends; empty when [to] is not
     * [from] or below it.
     *
     * [build] walks only into directories whose listing is loaded, and it stops
     * at the first one that is not.  Navigating straight to a deep path (a
     * picker's `EXTRA_INITIAL_URI`, a saved folder) therefore used to list only
     * the target — and expand only the root rows above it — and show those root
     * rows with nothing inside them: the directories between the two ends were
     * never listed.
     */
    fun chain(from: PathBytes, to: PathBytes): List<PathBytes> {
        if (!to.startsWith(from)) return emptyList()
        val up = ArrayList<PathBytes>(8)
        var p: PathBytes? = to
        while (p != null) {
            up.add(p)
            if (p == from) {
                up.reverse()
                return up
            }
            // A path deeper than the row cap cannot be shown in a tree anyway.
            if (up.size > MAX_DEPTH * 2) return emptyList()
            p = p.parent
        }
        // Walked past the filesystem root without meeting `from`.
        return emptyList()
    }

    /** @return true when the row cap stopped the walk */
    private fun append(
        dir: PathBytes,
        depth: Int,
        expanded: Set<PathBytes>,
        modelOf: (PathBytes) -> ListingModel?,
        filter: ((Row) -> Boolean)?,
        containers: ((PathBytes) -> Boolean)?,
        out: MutableList<Row>,
        maxRows: Int,
    ): Boolean {
        if (depth > MAX_DEPTH) return false
        val model = modelOf(dir) ?: return false
        for (pos in 0 until model.positions) {
            val entry = model.entryIndexAt(pos)
            val row = Row.ofEntry(depth, dir, model, entry)
            if (!row.isDir() && filter != null && !filter(row)) continue
            out.add(row)
            if (out.size >= maxRows) return true
            // A file row is only asked about when containers exist, so a plain
            // listing never builds its paths (review P1).
            val walk = if (row.isDir()) {
                expanded.contains(row.pathBytes)
            } else {
                containers != null && containers(row.pathBytes) && expanded.contains(row.pathBytes)
            }
            if (walk) {
                // A directory row's path is parent + name, and `expanded` holds
                // exactly such paths, so this can only descend into a child.
                if (append(row.pathBytes, depth + 1, expanded, modelOf, filter, containers, out, maxRows)) return true
            }
        }
        return false
    }
}
