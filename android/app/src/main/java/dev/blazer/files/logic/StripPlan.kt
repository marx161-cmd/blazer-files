package dev.blazer.files.logic

/**
 * Where the action strip's items and dividers go (Settings, round 5),
 * Android free so the host tests pin it; `ui/StripItems` applies it.
 *
 * The strip layout's dividers mark fixed GROUP boundaries of the default
 * layout (navigate | edit | view).  They never travel with an item:
 * - between two neighbouring VISIBLE items a divider is drawn only where
 *   every visible item before it belongs to an earlier group than every
 *   visible item after it — a reordered item that crosses a boundary simply
 *   removes the divider there instead of dragging one along;
 * - so hiding an item never hides a divider that still separates two visible
 *   groups, two dividers are never adjacent and none sits at an end.
 *
 * Visibility: an item shows when the owner did not hide it ([RowOrder]) and
 * its own condition holds ([available]: Paste needs a non-empty clipboard).
 * If that leaves nothing, [UP] shows (else the first item the owner did not
 * hide): the strip never looks empty.
 */
object StripPlan {

    const val UP = "strip_up"
    const val PASTE = "strip_paste"

    sealed class Slot {
        data class Item(val key: String, val visible: Boolean) : Slot()

        /** [index]: the divider's position among the layout's dividers. */
        data class Divider(val index: Int, val visible: Boolean) : Slot()
    }

    /** [slots]: every item and divider in strip order; [userHidden]: the items the owner hid. */
    class Plan(val slots: List<Slot>, val userHidden: Set<String>) {
        val visibleKeys: List<String>
            get() = slots.mapNotNull { (it as? Slot.Item)?.takeIf { s -> s.visible }?.key }

        /** What the strip shows, top to bottom: keys, and "|" for a divider. */
        fun shown(): List<String> = slots.mapNotNull {
            when (it) {
                is Slot.Item -> it.key.takeIf { _ -> it.visible }
                is Slot.Divider -> "|".takeIf { _ -> it.visible }
            }
        }
    }

    /**
     * [layout]: the strip's children in the layout's default order, an item
     * key or null for a divider (a repeated key counts once).  [stored]: the
     * [RowOrder] text of the Settings page.
     */
    fun plan(layout: List<String?>, stored: String, available: (String) -> Boolean = { true }): Plan {
        // Groups of the default layout and the divider after each group.
        val groupOf = LinkedHashMap<String, Int>()
        val boundary = HashMap<Int, Int>() // group g -> divider index between g and g + 1
        var group = 0
        var groupHasItem = false
        var dividers = 0
        for (token in layout) {
            if (token == null) {
                if (groupHasItem) {
                    boundary[group] = dividers
                    group++
                    groupHasItem = false
                }
                dividers++
                continue
            }
            if (token in groupOf) continue
            groupOf[token] = group
            groupHasItem = true
        }
        val keys = groupOf.keys.toList()
        val entries = RowOrder.decode(stored)
        val arranged = RowOrder.arranged(entries, keys).map { it.key }
        val userShown = RowOrder.visible(entries, keys).toHashSet()
        val userHidden = keys.filterTo(LinkedHashSet()) { it !in userShown }

        var visible = arranged.filter { it in userShown && available(it) }
        if (visible.isEmpty() && arranged.isNotEmpty()) {
            visible = listOf(if (UP in groupOf) UP else arranged.firstOrNull { it in userShown } ?: arranged.first())
        }
        val visibleSet = visible.toHashSet()

        // A divider before visible item p when max(group before) < min(group from p on).
        val suffixMin = IntArray(visible.size + 1) { Int.MAX_VALUE }
        for (p in visible.indices.reversed()) suffixMin[p] = minOf(suffixMin[p + 1], groupOf.getValue(visible[p]))
        val dividerBefore = HashMap<String, Int>()
        var prefixMax = Int.MIN_VALUE
        for ((p, key) in visible.withIndex()) {
            if (p > 0 && prefixMax < suffixMin[p]) {
                boundary[suffixMin[p] - 1]?.let { dividerBefore[key] = it }
            }
            prefixMax = maxOf(prefixMax, groupOf.getValue(key))
        }

        val slots = ArrayList<Slot>(keys.size + dividers)
        val used = HashSet<Int>()
        for (key in arranged) {
            dividerBefore[key]?.let { d ->
                if (used.add(d)) slots.add(Slot.Divider(d, true))
            }
            slots.add(Slot.Item(key, key in visibleSet))
        }
        for (d in 0 until dividers) if (d !in used) slots.add(Slot.Divider(d, false))
        return Plan(slots, userHidden)
    }
}
