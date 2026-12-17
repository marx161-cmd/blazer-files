package dev.blazer.files.logic

/**
 * Sort per folder (MISSING §1): a folder can keep its own order; every other
 * folder uses the pane default (the Sort dialog's key + reverse).
 *
 * Keyed by the folder's [SavedLocation] (kind + place id + raw path, the
 * favourites' stable text), so the same path on Device root and Root (uid 0),
 * or on two places, are two folders.  Stored one entry per line,
 * `kind:place:base64path|key|reverse`, newest first, at most [MAX] entries
 * (the oldest drops).  Every line is validated on read: a broken line is
 * skipped, never a crash.
 */
object FolderSorts {

    const val MAX = 200

    /** 0 name, 1 size, 2 date, 3 type (Prefs.sortKey). */
    const val KEYS = 4

    class Order(val key: Int, val reverse: Boolean) {
        override fun equals(other: Any?): Boolean = other is Order && key == other.key && reverse == other.reverse
        override fun hashCode(): Int = key * 2 + if (reverse) 1 else 0
        override fun toString(): String = "$key|${if (reverse) 1 else 0}"
    }

    class Entry(val folder: SavedLocation, val order: Order)

    fun decode(text: String?): List<Entry> {
        if (text.isNullOrEmpty()) return emptyList()
        val out = ArrayList<Entry>()
        val seen = HashSet<SavedLocation>()
        for (line in text.split('\n')) {
            val parts = line.trim().split('|')
            if (parts.size != 3) continue
            val loc = SavedLocation.decode(parts[0]) ?: continue
            val key = parts[1].toIntOrNull()?.takeIf { it in 0 until KEYS } ?: continue
            val reverse = when (parts[2]) {
                "0" -> false
                "1" -> true
                else -> continue
            }
            if (!seen.add(loc)) continue
            out.add(Entry(loc, Order(key, reverse)))
            if (out.size >= MAX) break
        }
        return out
    }

    fun encode(list: List<Entry>): String = list.joinToString("\n") { "${it.folder.encode()}|${it.order}" }

    fun find(list: List<Entry>, folder: SavedLocation): Order? = list.firstOrNull { it.folder == folder }?.order

    /** [folder] keeps [order]: it becomes the newest entry, the oldest beyond [max] drops. */
    fun set(list: List<Entry>, folder: SavedLocation, order: Order, max: Int = MAX): List<Entry> {
        val out = ArrayList<Entry>(minOf(list.size + 1, max))
        out.add(Entry(folder, order))
        for (e in list) {
            if (out.size >= max) break
            if (e.folder != folder) out.add(e)
        }
        return out
    }

    fun clear(list: List<Entry>, folder: SavedLocation): List<Entry> = list.filter { it.folder != folder }

    /** Every folder of network place [placeId] forgotten (the place was removed). */
    fun dropPlace(list: List<Entry>, placeId: Int): List<Entry> =
        list.filter { !(it.folder.isNet && it.folder.placeId == placeId) }

    /** The order a folder is listed in: its own, else the pane default. */
    fun effective(list: List<Entry>, folder: SavedLocation?, default: Order): Order =
        folder?.let { find(list, it) } ?: default
}
