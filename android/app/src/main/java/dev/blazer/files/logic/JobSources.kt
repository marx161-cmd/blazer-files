package dev.blazer.files.logic

import dev.blazer.files.wire.BytesKey
import dev.blazer.files.wire.ListingModel

/**
 * Turns checked rows into job sources, with a **real** guard (review F17).
 *
 * The old check compared `pathBytes` with `parent.child(name)` — the same value
 * by construction — so it could never fail.  The check here looks the name up
 * in the listing that is current *now* and compares the kind, so a wrong parent
 * (the D1 bug class), a stale row, a renamed or deleted file, or a provider
 * path ([HOST_PREFIX]) is refused before anything is submitted.
 *
 * If anything does not match, nothing is submitted.
 */
object JobSources {

    const val HOST_PREFIX = "/__host/"

    class Rejected(val reason: String) : Exception(reason)

    /** Structural check against the listing the row was built from. */
    @JvmOverloads
    fun build(
        entries: List<SelectionEntry>,
        currentModelOf: ((PathBytes) -> ListingModel?)? = null,
        /** For kind 3: the SFTP spec of the place a path belongs to. */
        netSpecOf: ((PathBytes) -> String?)? = null,
        /** For kind 4: the bridge location of a path inside an open archive. */
        archiveLocationOf: ((PathBytes) -> ByteArray?)? = null,
    ): List<ByteArray> {
        if (entries.isEmpty()) throw Rejected("nothing selected")
        val out = ArrayList<ByteArray>(entries.size)
        for (e in entries) {
            if (e.nameBytes.isEmpty()) throw Rejected("empty name")
            if (e.nameBytes.contains('/'.code.toByte())) {
                throw Rejected("name contains a separator: ${e.displayPath}")
            }
            if (e.pathBytes.display.startsWith(HOST_PREFIX)) {
                throw Rejected("provider items cannot be used as local sources yet")
            }
            if (e.kind != 0 && e.kind != 2 && e.kind != 3 && e.kind != 4) {
                throw Rejected("unsupported location kind ${e.kind}")
            }
            // Prefer the listing that is current now; fall back to the one the
            // row came from.  A search hit has neither (its folder may not be
            // open) — its path is derived by the core, and the structural
            // checks above still apply.
            val model = currentModelOf?.invoke(e.parent) ?: e.model
            if (model != null) {
                val idx = model.findEntry(e.nameBytes)
                if (idx < 0) {
                    throw Rejected("${e.name} is not in its folder any more")
                }
                if (model.isDir(idx) != e.isDir) {
                    throw Rejected("${e.name} changed type since it was selected")
                }
                // Not merely present: shown.  A hidden or filtered-out row must
                // not be acted on (review F4).
                if (!model.visibleNameSet().contains(BytesKey(e.nameBytes))) {
                    throw Rejected("${e.name} is not shown any more")
                }
            } else if (currentModelOf != null && e.model == null && e.entry >= 0) {
                // A listed row whose folder is no longer loaded (pruned) must
                // not be used; search hits have no entry index and pass above.
                throw Rejected("the folder of ${e.name} is not listed any more")
            }
            out.add(
                when (e.kind) {
                    2 -> PathBytes.rootLocationOf(e.pathBytes)
                    3 -> {
                        val spec = netSpecOf?.invoke(e.parent)
                            ?: throw Rejected("the network place for ${e.name} is not configured")
                        PathBytes.netLocationOf(spec, e.pathBytes)
                    }
                    4 -> archiveLocationOf?.invoke(e.pathBytes)
                        ?: throw Rejected("the archive of ${e.name} is not open any more")
                    else -> PathBytes.localLocationOf(e.pathBytes)
                }
            )
        }
        return out
    }

    /** The delete/rename/move target: exactly the first selected row. */
    fun target(entries: List<SelectionEntry>): ByteArray = build(entries).first()

    /**
     * Drops entries that are not visible any more: the parent must still be
     * listed and the name must be in its current **visible** order (hidden
     * filter included), because a row that is no longer on screen must not be
     * acted on (review F4).
     *
     * The visible set is produced once per model (cached by [ListingModel]), so
     * the cost is O(selected) after the first call, not O(selected x entries)
     * (review F12).
     *
     * @return the number of entries dropped
     */
    fun revalidate(selection: Selection, modelOf: (PathBytes) -> ListingModel?): Int {
        if (selection.isEmpty) return 0
        val visible = LinkedHashMap<PathBytes, Set<BytesKey>>()
        var dropped = 0
        for (e in selection.all) {
            val set = visible.getOrPut(e.parent) {
                modelOf(e.parent)?.visibleNameSet() ?: emptySet()
            }
            if (!set.contains(BytesKey(e.nameBytes))) dropped++
        }
        if (dropped > 0) {
            val keep = selection.all.filter { e ->
                val set = visible[e.parent]
                set != null && set.contains(BytesKey(e.nameBytes))
            }
            selection.clear()
            for (k in keep) selection.add(k)
        }
        return dropped
    }
}
