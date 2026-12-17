package dev.blazer.files.ui

import android.view.View
import android.view.ViewGroup
import android.widget.TextView
import dev.blazer.files.logic.RowOrder
import dev.blazer.files.logic.StripPlan

/**
 * The action strip's items, read from the inflated strip itself
 * (`res/layout/action_strip.xml`, container `strip_grid`): every child with an
 * id is an item, keyed by its id name (`strip_up`, `strip_paste`, …); a child
 * without an id is a divider, which marks a group boundary of the default
 * layout ([StripPlan]).  A button added to the layout later appears in
 * Settings and in the strip without any list here (Settings, round 5).
 */
object StripItems {

    /** One item as the Settings page lists it. */
    class Item(val key: String, val label: String)

    /** The grid's children in their current order (read once, before any reordering, for the default layout). */
    fun children(grid: ViewGroup): List<View> = (0 until grid.childCount).map { grid.getChildAt(it) }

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

    fun items(grid: ViewGroup): List<Item> {
        val seen = HashSet<String>()
        return children(grid).mapNotNull { v ->
            if (v.id == View.NO_ID) return@mapNotNull null
            val key = keyOf(v)?.takeIf { seen.add(it) } ?: return@mapNotNull null
            Item(key, labelOf(v, key))
        }
    }

    /**
     * Puts [layout] (the grid's children in the layout's DEFAULT order) into
     * [grid] as [StripPlan] places them and sets every item's and divider's
     * visibility; [available] is an item's own condition (Paste).  An item
     * without a key keeps its own visibility, after the rest.  The children
     * are only re-added when the order changes.
     */
    fun apply(grid: ViewGroup, layout: List<View>, stored: String, available: (String) -> Boolean): StripPlan.Plan {
        val tokens = ArrayList<String?>(layout.size)
        val byKey = HashMap<String, View>()
        val dividers = ArrayList<View>()
        val loose = ArrayList<View>()
        for (v in layout) {
            if (v.id == View.NO_ID) {
                tokens.add(null)
                dividers.add(v)
                continue
            }
            val key = keyOf(v)
            if (key == null || byKey.containsKey(key)) {
                loose.add(v)
                continue
            }
            byKey[key] = v
            tokens.add(key)
        }
        val plan = StripPlan.plan(tokens, stored, available)
        val order = ArrayList<View>(layout.size)
        for (slot in plan.slots) {
            val view = when (slot) {
                is StripPlan.Slot.Item -> byKey[slot.key]?.also {
                    it.visibility = if (slot.visible) View.VISIBLE else View.GONE
                }
                is StripPlan.Slot.Divider -> dividers.getOrNull(slot.index)?.also {
                    it.visibility = if (slot.visible) View.VISIBLE else View.GONE
                }
            } ?: continue
            order.add(view)
        }
        order.addAll(loose)
        if (order != children(grid)) {
            grid.removeAllViews()
            for (v in order) grid.addView(v)
        }
        return plan
    }
}
