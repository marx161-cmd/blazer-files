package dev.blazer.files.ui

import dev.blazer.files.logic.RowOrder
import dev.blazer.files.logic.SettingsRules

/**
 * The browser's root-row order and visibility (Settings, round 5).  The
 * PICKER never calls this: it keeps its own row rules ("Root rows stay in the
 * picker; network rows do not"), so a row hidden in the browser is never lost
 * there.
 */
object RootRowSettings {

    /** One root row as the Settings list shows it. */
    class Item(val key: String, val label: String, val subtitle: String?)

    /**
     * The root rows a browser pane offered last, in default order (the
     * Favourites header first), published by the pane on every rebuild so
     * the Settings page lists exactly what the browser has.  Main thread.
     */
    @Volatile
    var catalog: List<Item> = emptyList()
        private set

    fun keyOf(root: RootItem): String? = SettingsRules.rootKey(
        root.isFavourites && root.favourite == null,
        root.kind,
        root.placeId,
        root.hostKey,
        root.hostTree,
        root.path,
    )

    /**
     * [roots] (Favourites header first, then the pane's sources) in the owner's
     * order, hidden rows left out — except a row in [open] (a hidden row that
     * is open in the pane stays until it is closed) and a row without a stable
     * key (always shown, at its default place relative to the end).  Also
     * publishes [catalog].
     */
    fun arrange(stored: String, roots: List<RootItem>, open: (RootItem) -> Boolean): List<RootItem> {
        val keyed = ArrayList<Pair<String, RootItem>>(roots.size)
        val unkeyed = ArrayList<RootItem>()
        for (r in roots) {
            val k = keyOf(r)
            if (k == null || keyed.any { it.first == k }) unkeyed.add(r) else keyed.add(k to r)
        }
        catalog = keyed.map { (k, r) -> Item(k, r.label, r.subtitle) }
        val byKey = keyed.toMap()
        val present = keyed.map { it.first }
        val keep = keyed.filter { open(it.second) }.mapTo(HashSet()) { it.first }
        val order = RowOrder.visible(decoded(stored), present, keep)
        return order.mapNotNull { byKey[it] } + unkeyed
    }

    /**
     * The rows a pane lists: the browser's in the owner's order ([arrange]);
     * the PICKER's every row in the default order (its own rules, a row hidden
     * in the browser is never lost there).
     */
    fun shownRoots(browser: Boolean, stored: String, roots: List<RootItem>, open: (RootItem) -> Boolean): List<RootItem> =
        if (browser) arrange(stored, roots, open) else roots

    // The stored text, split and decoded once per change, not on every rebuild.
    private var decodedText: String? = null
    private var decodedEntries: List<RowOrder.Entry> = emptyList()

    /** [RowOrder.decode] of [stored], cached by the raw text. */
    fun decoded(stored: String): List<RowOrder.Entry> {
        if (stored != decodedText) {
            decodedEntries = RowOrder.decode(stored)
            decodedText = stored
        }
        return decodedEntries
    }
}
