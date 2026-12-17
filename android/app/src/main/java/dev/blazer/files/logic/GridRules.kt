package dev.blazer.files.logic

/**
 * The pure half of the pane's grid view (round 5, unit-tested): how many
 * columns fit, the thumbnail bucket a tile asks for, the tile label's middle
 * ellipsis, the per-pane mode key and the stable tile ids.
 *
 * Owner decisions (STATE.md, "Owner decisions for round 5"): the mode is ONE
 * global switch per pane, never remembered per folder; three tile sizes, one
 * global setting.
 */
object GridRules {

    /** Tile sizes (⋮ -> Display): 0 small, 1 medium (default), 2 large. */
    const val SIZE_SMALL = 0
    const val SIZE_MEDIUM = 1
    const val SIZE_LARGE = 2

    /** The narrowest a tile may get per size, in dp; columns = width / this. */
    private val MIN_TILE_DP = intArrayOf(76, 104, 148)

    const val MIN_SPAN = 2
    const val MAX_SPAN = 12

    /** Columns for a pane [widthPx] wide at [density] with tile size [size]. */
    fun spanCount(widthPx: Int, density: Float, size: Int): Int {
        if (widthPx <= 0 || density <= 0f) return 3
        val dp = widthPx / density
        val span = (dp / MIN_TILE_DP[size.coerceIn(SIZE_SMALL, SIZE_LARGE)]).toInt()
        return span.coerceIn(MIN_SPAN, MAX_SPAN)
    }

    /** The edge of one tile in pixels (the column width). */
    fun tilePx(widthPx: Int, span: Int): Int = if (span <= 0) 0 else widthPx / span

    /**
     * The edge a tile asks the thumbnail cache for.  Small tiles use the
     * cache's small bucket (a quarter of the memory of the large one); a tile
     * more than half again as large as that bucket would look soft, so it asks
     * for its own size (the large bucket).
     */
    fun thumbPx(tilePx: Int): Int =
        if (tilePx <= ThumbRules.SMALL * 3 / 2) ThumbRules.SMALL else tilePx

    /** The prefs key of one pane's mode; a picker's panes have their own. */
    fun modeKey(picker: Boolean, paneIndex: Int): String =
        if (picker) "grid_mode_pick_$paneIndex" else "grid_mode_$paneIndex"

    /**
     * Switching to grid starts at the root tiles when no root row is open
     * (the list shows only the roots then); else it shows the current folder.
     */
    fun startsAtTop(openRootRows: Int): Boolean = openRootRows == 0

    /**
     * Back on the grid's root tiles leaves (nothing is above them) unless a
     * search or ticks are still there to close first.
     */
    fun backLeavesAtTop(atTop: Boolean, searchOpen: Boolean, hasSelection: Boolean): Boolean =
        atTop && !searchOpen && !hasSelection

    /**
     * A 64-bit id for a tile (FNV-1a over the parent path, a separator and the
     * name), stable across re-listings and re-sorts so RecyclerView keeps the
     * views (and their thumbnails) of tiles that stay.
     */
    fun stableId(parent: ByteArray, name: ByteArray): Long {
        var h = FNV_OFFSET
        for (b in parent) h = (h xor (b.toLong() and 0xff)) * FNV_PRIME
        h = (h xor 0x2fL) * FNV_PRIME
        h = (h xor 0x00L) * FNV_PRIME
        for (b in name) h = (h xor (b.toLong() and 0xff)) * FNV_PRIME
        return h
    }

    /** A root tile's id: its own identity string ([dev.blazer.files.ui.RootItem.id]). */
    fun stableId(rootId: String): Long = stableId(ByteArray(0), ("root|$rootId").toByteArray(Charsets.UTF_8))

    /**
     * The id [dev.blazer.files.ui.GridAdapter.getItemId] gives a root tile:
     * the root's id, the favourite it opens (favourite tiles share the
     * Favourites root's id) and its label.
     */
    fun rootTileId(rootId: String, favourite: String?, label: String): Long =
        stableId(rootId + "|" + (favourite ?: "") + "|" + label)

    /**
     * The pane's current folder: none while the grid shows the root tiles.
     * The folder shown last is hidden then, so nothing may act on it (Paste,
     * New, the bulk ticks, Find, a folder's own sort, "Use this folder").
     */
    fun <T : Any> currentFolder(gridMode: Boolean, gridTop: Boolean, dir: T): T? =
        if (gridMode && gridTop) null else dir

    /**
     * The folders that stay open (listed, watched) in grid mode: the shown
     * folder and its ancestors; none on the root tiles ([shown] null).  Every
     * folder entered and left again is closed, as Back's
     * [BackRules.expandedAfterUp] closes it in the list.
     */
    fun expandedInGrid(expanded: Set<PathBytes>, shown: PathBytes?): Set<PathBytes> {
        if (shown == null) return LinkedHashSet()
        return expanded.filterTo(LinkedHashSet()) { it == shown || shown.startsWith(it) }
    }

    /**
     * True when the ticks in [folder] are on screen and therefore kept: the
     * grid ([grid], no search open) shows only [current] (null = the root
     * tiles: no ticks at all), the list every open folder and the current
     * one.  So List -> Grid drops the ticks of other folders.
     */
    fun ticksShownIn(folder: PathBytes, grid: Boolean, current: PathBytes?, expanded: Set<PathBytes>): Boolean =
        if (grid) current != null && folder == current
        else folder == current || folder in expanded

    /**
     * A pane restored on the root tiles stays there when a start folder is
     * asked for before its view exists (the picker asks again on every
     * create); a fresh pane starts in the folder.
     */
    fun topAfterEarlyStart(restored: Boolean, restoredTop: Boolean): Boolean = restored && restoredTop

    /**
     * The folders a Refresh (or a place coming back) lists again: the grid
     * shows one folder, so only that one (none on the root tiles); the list
     * also every open folder.
     */
    fun relistTargets(grid: Boolean, current: PathBytes?, expanded: Collection<PathBytes>): List<PathBytes> {
        if (grid) return listOfNotNull(current)
        val out = LinkedHashSet<PathBytes>()
        current?.let { out.add(it) }
        out.addAll(expanded)
        return out.toList()
    }

    private const val FNV_OFFSET = -0x340d631b7bdddcdbL // 0xcbf29ce484222325
    private const val FNV_PRIME = 0x100000001b3L

    const val ELLIPSIS = "…"

    /** The longest extension kept whole at the end of a shortened name. */
    private const val MAX_EXT = 8

    /**
     * [name] shortened in the middle until [fits] accepts it, so the start and
     * the extension stay visible ("IMG_2026…0042.jpg").  Unchanged when it
     * already fits.  [fits] is the caller's measure (two lines of the tile).
     */
    fun middleEllipsis(name: String, fits: (String) -> Boolean): String {
        if (name.isEmpty() || fits(name)) return name
        val cps = name.codePoints().toArray()
        val n = cps.size
        val dot = name.lastIndexOf('.')
        val extCps = if (dot > 0 && name.length - dot <= MAX_EXT) name.codePointCount(dot, name.length) else 0
        fun build(keep: Int): String {
            // The tail holds the extension plus a little of the name before it.
            val tail = minOf(keep, maxOf(extCps + 2, keep * 2 / 5))
            val head = keep - tail
            val sb = StringBuilder()
            for (i in 0 until head) sb.appendCodePoint(cps[i])
            sb.append(ELLIPSIS)
            for (i in n - tail until n) sb.appendCodePoint(cps[i])
            return sb.toString()
        }
        var lo = 1
        var hi = n - 1
        var best = build(1)
        while (lo <= hi) {
            val mid = (lo + hi) ushr 1
            val s = build(mid)
            if (fits(s)) {
                best = s
                lo = mid + 1
            } else {
                hi = mid - 1
            }
        }
        return best
    }
}
