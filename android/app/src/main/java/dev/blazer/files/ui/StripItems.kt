package dev.blazer.files.ui

import android.view.View
import android.view.ViewGroup
import android.widget.TextView
import dev.blazer.files.logic.RowOrder

/**
 * The action strip's items, read from the inflated strip itself
 * (`res/layout/action_strip.xml`, container `strip_grid`): every child with an
 * id is an item, keyed by its id name (`strip_up`, `strip_paste`, …); a child
 * without an id (a divider) belongs to the item before it.  A button added to
 * the layout later appears in Settings and in the strip without any list
 * here (Settings, round 5).
 */
object StripItems {

    class Group(val item: View, val dividers: List<View>)

    /** One item as the Settings page lists it. */
    class Item(val key: String, val label: String)

    fun groups(grid: ViewGroup): List<Group> {
        val out = ArrayList<Group>()
        var item: View? = null
        var dividers = ArrayList<View>()
        val leading = ArrayList<View>()
        for (i in 0 until grid.childCount) {
            val child = grid.getChildAt(i)
            if (child.id == View.NO_ID) {
                if (item == null) leading.add(child) else dividers.add(child)
                continue
            }
            item?.let { out.add(Group(it, dividers)) }
            item = child
            dividers = ArrayList()
        }
        item?.let { out.add(Group(it, dividers)) }
        if (leading.isNotEmpty() && out.isNotEmpty()) {
            // A divider before the first item stays first: give it to that item.
            out[0] = Group(out[0].item, leading + out[0].dividers)
        }
        return out
    }

    fun keyOf(view: View): String? =
        runCatching { view.resources.getResourceEntryName(view.id) }.getOrNull()?.takeIf { RowOrder.validKey(it) }

    /** The item's own label (its first TextView), else its key. */
    fun labelOf(view: View, key: String): String {
        if (view is TextView) return view.text.toString()
        if (view is ViewGroup) {
            for (i in 0 until view.childCount) {
                val c = view.getChildAt(i)
                if (c is TextView && c.text.isNotEmpty()) return c.text.toString()
            }
        }
        return key
    }

    fun items(grid: ViewGroup): List<Item> = groups(grid).mapNotNull { g ->
        val key = keyOf(g.item) ?: return@mapNotNull null
        Item(key, labelOf(g.item, key))
    }

    /**
     * Puts [groups] into [grid] in the stored order and returns the ids of
     * the items the owner hid (never all of them: [RowOrder.visible]).  The
     * caller sets the visibility; items without a key keep their place at
     * the end.
     */
    fun apply(grid: ViewGroup, groups: List<Group>, stored: String): Set<Int> {
        val keyed = LinkedHashMap<String, Group>()
        val unkeyed = ArrayList<Group>()
        for (g in groups) {
            val k = keyOf(g.item)
            if (k == null || keyed.containsKey(k)) unkeyed.add(g) else keyed[k] = g
        }
        val entries = RowOrder.decode(stored)
        val present = keyed.keys.toList()
        val ordered = RowOrder.arranged(entries, present)
        val visible = RowOrder.visible(entries, present).toHashSet()
        grid.removeAllViews()
        val hidden = HashSet<Int>()
        for (e in ordered) {
            val g = keyed[e.key] ?: continue
            grid.addView(g.item)
            for (d in g.dividers) grid.addView(d)
            if (e.key !in visible) hidden.add(g.item.id)
        }
        for (g in unkeyed) {
            grid.addView(g.item)
            for (d in g.dividers) grid.addView(d)
        }
        return hidden
    }
}
