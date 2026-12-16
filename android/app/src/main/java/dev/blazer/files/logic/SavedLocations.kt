package dev.blazer.files.logic

import java.util.Base64

/**
 * A folder a pane can navigate back to: the backend it is read with, the
 * network place it belongs to and its raw path bytes.  Favourites and the
 * recent-locations list both store these.
 *
 * The stored text is stable across releases: `kind:placeId:base64url(path)`,
 * one entry per line.  The path travels as bytes (a non-UTF-8 folder name
 * survives), the place by its store id (a removed place is detectable).
 */
class SavedLocation(val kind: Int, val placeId: Int, val path: PathBytes) {

    val isNet: Boolean get() = kind == KIND_NET

    fun encode(): String =
        "$kind:$placeId:" + Base64.getUrlEncoder().withoutPadding().encodeToString(path.bytes)

    /** The folder's own name ("/" for a file system root). */
    val label: String get() = if (path.isRoot || path.nameBytes.isEmpty()) "/" else path.name

    override fun equals(other: Any?): Boolean =
        other is SavedLocation && kind == other.kind && placeId == other.placeId && path == other.path

    override fun hashCode(): Int = (31 * kind + placeId) * 31 + path.hashCode()

    override fun toString(): String = encode()

    companion object {
        const val KIND_LOCAL = 0
        const val KIND_ROOT = 2
        const val KIND_NET = 3
        const val NO_PLACE = -1

        /** The kinds a pane can navigate back to by themselves (no archive, no SAF tree). */
        val SAVABLE_KINDS = setOf(KIND_LOCAL, KIND_ROOT, KIND_NET)

        fun of(kind: Int, placeId: Int?, path: PathBytes): SavedLocation =
            SavedLocation(kind, if (kind == KIND_NET) placeId ?: NO_PLACE else NO_PLACE, path)

        /** Null for anything that is not a well-formed, absolute, savable entry. */
        fun decode(text: String): SavedLocation? {
            val parts = text.trim().split(':')
            if (parts.size != 3) return null
            val kind = parts[0].toIntOrNull() ?: return null
            val place = parts[1].toIntOrNull() ?: return null
            if (kind !in SAVABLE_KINDS) return null
            if (kind == KIND_NET && place < 0) return null
            if (kind != KIND_NET && place != NO_PLACE) return null
            val bytes = runCatching { Base64.getUrlDecoder().decode(parts[2]) }.getOrNull() ?: return null
            if (bytes.isEmpty() || bytes[0] != '/'.code.toByte() || bytes.contains(0)) return null
            return SavedLocation(kind, place, PathBytes.of(bytes))
        }
    }
}

/** Pure list rules for favourites and recent locations (stored in the app prefs). */
object SavedLocations {

    const val MAX_FAVOURITES = 100
    const val MAX_RECENT = 15

    /**
     * How long a folder must stay the current one before it counts as
     * visited (a folder only passed through on the way down does not).
     */
    const val RECENT_DWELL_MS = 1500L

    /**
     * True for a browser pane: only it records recent locations or edits
     * favourites.  [pickerArgument] is fixed when the pane is created (its
     * fragment argument, set before the commit); [pickHandlerSet] is the
     * picker's handler, which is attached only after the pane exists — so it
     * alone can never be the gate, either one marks a picker.
     */
    fun browserPane(pickerArgument: Boolean, pickHandlerSet: Boolean): Boolean =
        !pickerArgument && !pickHandlerSet

    /**
     * True when a folder can be saved: a folder the pane reads by itself
     * (phone storage, the root daemon, a network place) — not inside an
     * archive, not a SAF host tree, not a search hit, and a network folder
     * only with its place.
     */
    fun canSave(kind: Int, placeId: Int?, isSearchRow: Boolean, inHostTree: Boolean): Boolean {
        if (isSearchRow || inHostTree) return false
        if (kind !in SavedLocation.SAVABLE_KINDS) return false
        if (kind == SavedLocation.KIND_NET && (placeId == null || placeId < 0)) return false
        return true
    }

    /** One entry per line; broken lines are skipped and duplicates keep the first. */
    fun decodeList(text: String?): List<SavedLocation> {
        if (text.isNullOrEmpty()) return emptyList()
        val out = ArrayList<SavedLocation>()
        for (line in text.split('\n')) {
            val loc = SavedLocation.decode(line) ?: continue
            if (loc !in out) out.add(loc)
        }
        return out
    }

    fun encodeList(list: List<SavedLocation>): String = list.joinToString("\n") { it.encode() }

    /** Appends [loc] at the end (the order is the owner's); no-op when present or full. */
    fun addFavourite(list: List<SavedLocation>, loc: SavedLocation): List<SavedLocation> {
        if (loc in list || list.size >= MAX_FAVOURITES) return list
        return list + loc
    }

    fun remove(list: List<SavedLocation>, loc: SavedLocation): List<SavedLocation> = list.filter { it != loc }

    fun moveUp(list: List<SavedLocation>, loc: SavedLocation): List<SavedLocation> {
        val i = list.indexOf(loc)
        if (i <= 0) return list
        val out = list.toMutableList()
        out[i] = out[i - 1]
        out[i - 1] = loc
        return out
    }

    fun moveDown(list: List<SavedLocation>, loc: SavedLocation): List<SavedLocation> {
        val i = list.indexOf(loc)
        if (i < 0 || i >= list.size - 1) return list
        val out = list.toMutableList()
        out[i] = out[i + 1]
        out[i + 1] = loc
        return out
    }

    /** [loc] becomes the newest entry; an older copy of it goes, the list stays at [max]. */
    fun pushRecent(list: List<SavedLocation>, loc: SavedLocation, max: Int = MAX_RECENT): List<SavedLocation> {
        val out = ArrayList<SavedLocation>(max)
        out.add(loc)
        for (e in list) {
            if (out.size >= max) break
            if (e != loc) out.add(e)
        }
        return out
    }

    /** True when [loc]'s place still exists (always true off a network place). */
    fun placeExists(loc: SavedLocation, livePlaceIds: Set<Int>): Boolean =
        !loc.isNet || loc.placeId in livePlaceIds

    /** Recent entries whose place was removed are dropped (favourites stay, greyed). */
    fun dropRemovedPlaces(list: List<SavedLocation>, livePlaceIds: Set<Int>): List<SavedLocation> =
        list.filter { placeExists(it, livePlaceIds) }

    /**
     * The root row that shows [path] read with [kind] (and, for a network
     * location, the place [placeId]): the place's own row, else the root row
     * of the same kind with the longest path containing [path] — the path
     * itself included, so `/` resolves to "Device root" (kind 0) or "Root
     * (uid 0)" (kind 2), never to nothing.  SAF host rows never match (a saved
     * location is never inside one).  Null when the pane has no such row.
     */
    fun <R : RootRow> rootFor(roots: List<R>, kind: Int, placeId: Int?, path: PathBytes): R? {
        if (kind == SavedLocation.KIND_NET) {
            val id = placeId ?: return null
            return roots.firstOrNull { it.kind == SavedLocation.KIND_NET && it.placeId == id && it.hostTree < 0 }
        }
        var best: R? = null
        for (root in roots) {
            if (root.hostTree >= 0 || root.isFavourites || root.kind != kind) continue
            if (!path.startsWith(root.pathBytes)) continue
            if (best == null || root.pathBytes.bytes.size > best.pathBytes.bytes.size) best = root
        }
        return best
    }

    fun <R : RootRow> rootFor(roots: List<R>, loc: SavedLocation): R? =
        rootFor(roots, loc.kind, if (loc.isNet) loc.placeId else null, loc.path)

    /**
     * First line of a saved folder: a folder that IS a root row's own folder
     * is called like that row ("Internal storage", "Device root", "Root (uid
     * 0)", "Termux home", the place's name); below that its own name.
     */
    fun title(loc: SavedLocation, root: RootRow?): String =
        if (root != null && root.pathBytes == loc.path) root.label else loc.label

    /**
     * Second line: where it is.  A plain phone folder shows its path
     * ([displayPath]: `/sdcard/...`); every other kind shows its root row's
     * label and the path, so two `/` (Device root, Root (uid 0), an Immich
     * place) never look alike.  [placeLabel] = the place's name for a network
     * location (null = the place was removed, [removed] says so).
     */
    fun where(
        loc: SavedLocation,
        root: RootRow?,
        placeLabel: String?,
        displayPath: (String) -> String,
        removed: (String) -> String,
    ): String {
        val path = loc.path.display
        return when (loc.kind) {
            SavedLocation.KIND_NET ->
                if (placeLabel == null) removed(path) else "$placeLabel · $path"
            SavedLocation.KIND_ROOT -> "${root?.label ?: "root"} · $path"
            else -> displayPath(path)
        }
    }
}

/**
 * What the saved-location rules need to know of a root row of the tree (the
 * UI's `ui.RootItem` implements it): the logic layer never depends on ui.
 */
interface RootRow {
    val label: String
    val pathBytes: PathBytes
    /** 0 = local, 2 = the root daemon (uid 0), 3 = a network place. */
    val kind: Int
    /** Only for kind 3: which place this row opens. */
    val placeId: Int?
    /** A SAF host tree's id, -1 for every other row. */
    val hostTree: Int
    /** The "Favourites" header row or one favourite under it. */
    val isFavourites: Boolean
}
