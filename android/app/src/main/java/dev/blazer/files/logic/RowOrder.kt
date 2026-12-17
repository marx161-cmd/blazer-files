package dev.blazer.files.logic

/**
 * The owner's order and visibility of a list of rows identified by stable
 * keys: the browser's root rows (Favourites, Internal storage, places,
 * other apps' providers…) and the action strip's items (Settings, round 5).
 *
 * Stored text: one entry per line, `+key` (shown) or `-key` (hidden), in the
 * owner's order.  Rules:
 * - a key that is not in the stored text (a new place, a newly installed
 *   provider, a new strip button) is shown, after every stored one;
 * - a stored key that is not present right now (a place that is down, an
 *   uninstalled provider) keeps its slot, so it comes back where it was;
 * - read back bounded and validated: at most [MAX_ENTRIES] lines, keys of at
 *   most [MAX_KEY] chars without control characters, duplicates dropped —
 *   anything else is skipped, never an error;
 * - if every present key is hidden, every present key is shown (a corrupt or
 *   careless setting can never leave an empty list).
 */
object RowOrder {

    const val MAX_ENTRIES = 300
    const val MAX_KEY = 512

    data class Entry(val key: String, val shown: Boolean)

    fun validKey(key: String): Boolean =
        key.isNotEmpty() && key.length <= MAX_KEY && key.none { it.code < 0x20 || it.code == 0x7f }

    fun decode(text: String?): List<Entry> {
        if (text.isNullOrEmpty()) return emptyList()
        val out = ArrayList<Entry>()
        val seen = HashSet<String>()
        for (raw in text.split('\n')) {
            if (out.size >= MAX_ENTRIES) break
            val line = raw.trimEnd('\r')
            if (line.length < 2) continue
            val shown = when (line[0]) {
                '+' -> true
                '-' -> false
                else -> continue
            }
            val key = line.substring(1)
            if (!validKey(key) || !seen.add(key)) continue
            out.add(Entry(key, shown))
        }
        return out
    }

    fun encode(list: List<Entry>): String =
        list.asSequence()
            .filter { validKey(it.key) }
            .distinctBy { it.key }
            .take(MAX_ENTRIES)
            .joinToString("\n") { (if (it.shown) "+" else "-") + it.key }

    /**
     * The full order: the stored entries in their order (absent ones kept),
     * then every present key that was not stored, shown.  Past [MAX_ENTRIES]
     * the absent entries are dropped first (newest present rows always fit).
     */
    fun merge(stored: List<Entry>, present: List<String>): List<Entry> {
        val presentSet = LinkedHashSet(present.filter { validKey(it) })
        val storedKeys = stored.mapTo(HashSet()) { it.key }
        val out = ArrayList<Entry>(stored.size + presentSet.size)
        out.addAll(stored)
        for (key in presentSet) if (key !in storedKeys) out.add(Entry(key, true))
        if (out.size <= MAX_ENTRIES) return out
        var excess = out.size - MAX_ENTRIES
        val trimmed = ArrayList<Entry>(MAX_ENTRIES)
        for (e in out.asReversed()) {
            if (excess > 0 && e.key !in presentSet) {
                excess--
                continue
            }
            trimmed.add(e)
        }
        trimmed.reverse()
        return if (trimmed.size <= MAX_ENTRIES) trimmed else trimmed.take(MAX_ENTRIES)
    }

    /** The present keys in the owner's order, hidden ones included (for the Settings list). */
    fun arranged(stored: List<Entry>, present: List<String>): List<Entry> {
        val presentSet = present.toHashSet()
        return merge(stored, present).filter { it.key in presentSet }
    }

    /**
     * The present keys to show, in order.  [alwaysShow] keys stay even when
     * hidden (a root row that is open in the pane).  When nothing present
     * would be shown, every present key is shown.
     */
    fun visible(stored: List<Entry>, present: List<String>, alwaysShow: Set<String> = emptySet()): List<String> {
        val all = arranged(stored, present)
        val shown = all.filter { it.shown || it.key in alwaysShow }.map { it.key }
        if (shown.isEmpty() || all.none { it.shown }) return all.map { it.key }
        return shown
    }

    /** True when every present key is hidden (the list then shows them all). */
    fun allHidden(stored: List<Entry>, present: List<String>): Boolean {
        val all = arranged(stored, present)
        return all.isNotEmpty() && all.none { it.shown }
    }

    fun setShown(stored: List<Entry>, present: List<String>, key: String, shown: Boolean): List<Entry> =
        merge(stored, present).map { if (it.key == key) Entry(it.key, shown) else it }

    /**
     * Moves [key] one place up (or down) among the PRESENT keys; absent
     * entries keep their slots.  Unchanged when [key] is not present or is
     * already first (last).
     */
    fun move(stored: List<Entry>, present: List<String>, key: String, up: Boolean): List<Entry> {
        val full = merge(stored, present).toMutableList()
        val presentSet = present.toHashSet()
        val from = full.indexOfFirst { it.key == key }
        if (from < 0 || key !in presentSet) return full
        var to = from
        do {
            to += if (up) -1 else 1
        } while (to in full.indices && full[to].key !in presentSet)
        if (to !in full.indices) return full
        val tmp = full[from]
        full[from] = full[to]
        full[to] = tmp
        return full
    }
}
