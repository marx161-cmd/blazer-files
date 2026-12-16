package dev.blazer.files.ui

import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.RootRow
import dev.blazer.files.logic.RowSelection
import dev.blazer.files.wire.EntryView
import dev.blazer.files.wire.ListingModel

/** One browsable source shown at the top of the tree. */
class RootItem(
    override val label: String,
    path: String,
    override val hostTree: Int = -1,
    val subtitle: String? = null,
    /** 0 = local, 2 = the root daemon (uid 0), 3 = a network place. */
    override val kind: Int = 0,
    /** Only for kind 3: which place this row opens. */
    override val placeId: Int? = null,
    /**
     * A favourite under the "Favourites" row ([KIND_FAVOURITES]); null on the
     * header row itself and on every other root row.
     */
    val favourite: dev.blazer.files.logic.SavedLocation? = null,
    /** Drawn dimmed: a favourite whose network place was removed. */
    val dimmed: Boolean = false,
    /**
     * Another app's provider root: its stable identity (`root:<authority>:<root
     * id>` or `tree:<uri>`, HostRegistry), unlike [hostTree] which is a number
     * of this process.  Keys the Settings root-row order (round 5).
     */
    val hostKey: String? = null,
) : RootRow {
    override val pathBytes: PathBytes = PathBytes.of(path)
    val path: String get() = pathBytes.display

    val key: String get() = when {
        hostTree >= 0 -> "host:$hostTree:$path"
        kind == 3 -> "net:$placeId:$path"
        else -> "file:$path"
    }

    /**
     * This row's own identity for the open/closed bookkeeping: kind, place,
     * host tree and path together.  "Device root", "Root (uid 0)" and an Immich
     * place all sit at `/`, so the path alone opened (and closed) them together
     * (MISSING §4).
     */
    val id: String get() = "$kind|${placeId ?: -1}|$hostTree|$path"

    /** The "Favourites" header row or one favourite under it. */
    override val isFavourites: Boolean get() = kind == KIND_FAVOURITES

    companion object {
        /** Not a backend: the "Favourites" row and its entries. */
        const val KIND_FAVOURITES = -2
    }
}

/**
 * One streamed search hit.  The bridge sends the hit's name **relative to the
 * search root** ("sub/report.txt"); the split into (parent, last segment)
 * happens here, once, and both the row and its selection use it (review F7).
 */
class SearchHitRow(
    relativeNameBytes: ByteArray,
    val rootPath: PathBytes,
    val isDir: Boolean,
    val size: Long,
    val mtimeNs: Long?,
    val entryView: EntryView?,
) {
    /** The last path segment: the file's own name. */
    val nameBytes: ByteArray
    /** Everything before the last segment: the file's folder. */
    val parentPath: PathBytes
    val pathBytes: PathBytes

    init {
        val parts = ArrayList<ByteArray>(4)
        var start = 0
        val bytes = relativeNameBytes
        for (i in 0..bytes.size) {
            if (i == bytes.size || bytes[i] == '/'.code.toByte()) {
                if (i > start) parts.add(bytes.copyOfRange(start, i))
                start = i + 1
            }
        }
        val last = if (parts.isEmpty()) bytes.copyOf() else parts.removeAt(parts.size - 1)
        nameBytes = if (last.isEmpty()) "unnamed".toByteArray() else last
        var parent = rootPath
        for (part in parts) parent = parent.child(part)
        parentPath = parent
        pathBytes = parent.child(nameBytes)
    }

    val name: String get() = pathBytes.display
    val displayPath: String get() = pathBytes.display
}

/**
 * One visible tree row.  File rows keep their listing and entry index, so the
 * adapter binds name/size/kind straight from the wire buffer, and the row's
 * path is always **parent + name** — never the parent alone (review D1).
 */
class Row private constructor(
    val depth: Int,
    private val parentOfEntry: PathBytes,
    val model: ListingModel?,
    override val entryIndex: Int,
    val root: RootItem?,
    val hit: SearchHitRow?,
) : RowSelection {

    /**
     * Full path bytes of this row: the only thing a job may use.
     *
     * Lazy on purpose: building 20k rows must not copy 20k names (review P1);
     * only the rows that are bound or acted on pay for it.
     */
    val pathBytes: PathBytes by lazy(LazyThreadSafetyMode.NONE) {
        when {
            root != null -> root.pathBytes
            hit != null -> hit.pathBytes
            else -> parentOfEntry.child(model!!.nameBytes(entryIndex))
        }
    }

    private var nameCache: String? = null

    val isRootRow: Boolean get() = root != null
    val isSearchRow: Boolean get() = hit != null

    /**
     * The "Favourites" header or one favourite: a shortcut, not the folder
     * itself.  Path lookups skip it ([indexOfPath]) — it sits on top and is a
     * "folder", so it would otherwise be found before the real row.
     */
    val isFavouriteRow: Boolean get() = root?.isFavourites == true

    /** Display path (lossy for non-UTF-8 names; never used for an operation). */
    val path: String get() = when {
        root != null -> root.path
        else -> pathBytes.display
    }

    fun name(): String {
        nameCache?.let { return it }
        val n = when {
            root != null -> root.label
            hit != null -> String(hit.nameBytes, Charsets.UTF_8)
            else -> model!!.name(entryIndex)
        }
        nameCache = n
        return n
    }

    override val rawName: ByteArray
        get() = when {
            root != null -> ByteArray(0)
            hit != null -> hit.nameBytes
            else -> model!!.nameBytes(entryIndex)
        }

    override val parentPath: PathBytes
        get() = when {
            root != null -> root.pathBytes.parent ?: PathBytes.ROOT
            hit != null -> hit.parentPath
            else -> parentOfEntry
        }

    override fun isDir(): Boolean = root != null || (hit?.isDir ?: model!!.isDir(entryIndex))

    override val listingModel: ListingModel?
        get() = model

    fun size(): Long = when {
        hit != null -> hit.size
        model != null && !model.isDir(entryIndex) -> model.size(entryIndex)
        else -> 0L
    }

    fun mtimeNs(): Long? = hit?.mtimeNs ?: model?.mtimeNs(entryIndex)

    fun isSymlink(): Boolean = model != null && model.isSymlink(entryIndex)

    fun linkTarget(): String? =
        if (model != null && model.isSymlink(entryIndex)) {
            model.linkTarget(entryIndex)?.let { String(it, Charsets.UTF_8) }
        } else null

    fun isError(): Boolean = model != null && model.isError(entryIndex)

    fun extension(): String = if (model != null) model.extension(entryIndex) else ""

    /** The core's MIME string for this entry (null for a row with no listing). */
    fun mimeString(): String? =
        if (model != null) dev.blazer.files.Core.mime.string(model.mimeId(entryIndex)) else null

    companion object {
        /** Compatibility overload used by the review proofs: parent given as a display string. */
        fun ofEntry(depth: Int, dirPath: String, model: ListingModel, entry: Int): Row =
            ofEntry(depth, PathBytes.of(dirPath), model, entry)

        fun ofEntry(depth: Int, parentPath: PathBytes, model: ListingModel, entry: Int): Row {
            require(entry >= 0 && entry < model.entryCount) { "entry index out of range" }
            return Row(depth, parentPath, model, entry, null, null)
        }

        fun ofRoot(root: RootItem, depth: Int = 0): Row =
            Row(depth, root.pathBytes.parent ?: PathBytes.ROOT, null, -1, root, null)

        fun ofHit(hit: SearchHitRow, depth: Int): Row =
            Row(depth, hit.parentPath, null, -1, null, hit)

        /**
         * The first row at [path] (only folders when [dirOnly]), never a
         * favourites row: scrolling to / collapsing up to a folder must land on
         * the folder's own row in the tree.  -1 when there is none.
         */
        fun indexOfPath(rows: List<Row>, path: PathBytes, dirOnly: Boolean): Int =
            rows.indexOfFirst { !it.isFavouriteRow && (!dirOnly || it.isDir()) && it.pathBytes == path }
    }
}
