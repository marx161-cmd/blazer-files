package dev.blazer.files

import dev.blazer.files.logic.DisplayFormats
import dev.blazer.files.logic.DisplayFormats.DateStyle
import dev.blazer.files.logic.FolderSorts
import dev.blazer.files.logic.NetPlaces
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.RowOrder
import dev.blazer.files.logic.SavedLocation
import dev.blazer.files.logic.SettingsRules
import dev.blazer.files.logic.StripPlan
import dev.blazer.files.ui.PrefRead
import dev.blazer.files.ui.RootItem
import dev.blazer.files.ui.RootRowSettings
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.TimeZone

/** Review of the Settings page (round 5): the fixes, pinned. */
class SettingsReviewFixTest {

    // ------------------------------------------------------------------
    // 1. a removed place hands nothing to the next one

    private fun place(id: Int) = NetPlaces.COMRADE.copy(id = id, label = "p$id")

    @Test fun place_id_is_never_reused_after_removing_the_highest() {
        // Places 100 and 101; 101 is removed.  The store's counter moved past 101.
        val counter = NetPlaces.counterAfter(0, listOf(1, 100, 101))
        assertEquals(102, counter)
        val left = listOf(NetPlaces.COMRADE, place(100))
        // Without the counter the old rule would hand out 101 again.
        assertEquals(101, NetPlaces.nextId(left))
        assertEquals(102, NetPlaces.nextId(left, counter))
    }

    @Test fun counter_initialises_from_the_highest_existing_id_and_never_falls() {
        // A build from before the counter: nothing stored (0).
        assertEquals(106, NetPlaces.counterAfter(0, listOf(1, 100, 105)))
        assertEquals(100, NetPlaces.counterAfter(0, emptyList()))
        // Never lower than stored, even when every place is gone.
        assertEquals(140, NetPlaces.counterAfter(140, listOf(1, 100)))
        assertEquals(140, NetPlaces.nextId(listOf(NetPlaces.COMRADE), 140))
        // A stale counter below an existing id never collides.
        assertEquals(106, NetPlaces.nextId(listOf(place(100), place(105)), 101))
    }

    @Test fun new_id_never_meets_a_fallback_probe_slot() {
        // comrade (1) probes its fallback at 1001, place 100 at 1100, place 101 at 1101.
        assertEquals(1002, NetPlaces.nextId(listOf(NetPlaces.COMRADE), 1001))
        assertEquals(1101, NetPlaces.nextId(listOf(NetPlaces.COMRADE, place(100)), 1100))
        assertEquals(1102, NetPlaces.nextId(listOf(NetPlaces.COMRADE, place(100), place(101)), 1100))
    }

    @Test fun removed_place_line_leaves_the_root_row_order() {
        val stored = "+fav\n-net:101\n+0:/\n+net:100"
        val after = SettingsRules.forgetPlace(stored, 101)
        assertEquals(listOf("fav", "0:/", "net:100"), RowOrder.decode(after).map { it.key })
        // A new place (102) starts shown, at the end, with nothing inherited.
        val present = listOf("fav", "0:/", "net:100", "net:102")
        assertEquals(present, RowOrder.visible(RowOrder.decode(after), present))
        // Text without the line is returned as it was.
        assertEquals(stored, SettingsRules.forgetPlace(stored, 7))
        assertEquals("", SettingsRules.forgetPlace("", 101))
        assertEquals("net:101", SettingsRules.placeKey(101))
    }

    @Test fun removed_place_folder_sorts_are_dropped() {
        fun net(id: Int, p: String) = SavedLocation.of(3, id, PathBytes.of(p))
        val local = SavedLocation.of(0, null, PathBytes.of("/storage/emulated/0/DCIM"))
        var list = FolderSorts.set(emptyList(), net(101, "/data"), FolderSorts.Order(2, true))
        list = FolderSorts.set(list, net(100, "/data"), FolderSorts.Order(1, false))
        list = FolderSorts.set(list, local, FolderSorts.Order(3, false))
        val kept = FolderSorts.dropPlace(list, 101)
        assertEquals(2, kept.size)
        assertFalse(kept.any { it.folder == net(101, "/data") })
        assertTrue(kept.any { it.folder == net(100, "/data") })
        assertTrue(kept.any { it.folder == local })
        // A local folder never matches a place id.
        assertEquals(list.size, FolderSorts.dropPlace(list, SavedLocation.NO_PLACE).size)
    }

    // ------------------------------------------------------------------
    // 2. exact dates where exact times matter

    private val utc = TimeZone.getTimeZone("UTC")
    private val t = 1_765_900_812_000L // 2025-12-16 16:00:12 UTC
    private val sys: (Long, Boolean) -> String = { ms, s -> "SYS($ms,$s)" }

    @Test fun exact_date_never_relative() {
        // The owner chose RELATIVE: rows say "3 h ago", Properties never does.
        assertEquals("3 h ago", DisplayFormats.date(t - 3 * DisplayFormats.HOUR_MS, DateStyle.RELATIVE, t, { "x" }, utc))
        assertEquals("SYS(${t - 3 * DisplayFormats.HOUR_MS},true)",
            DisplayFormats.exact(t - 3 * DisplayFormats.HOUR_MS, DateStyle.RELATIVE, true, sys, utc))
        assertEquals(DateStyle.SYSTEM, DisplayFormats.exactStyle(DateStyle.RELATIVE))
        assertEquals(DateStyle.ISO, DisplayFormats.exactStyle(DateStyle.ISO))
    }

    @Test fun properties_dates_carry_seconds_in_the_chosen_style() {
        assertEquals("2025-12-16 16:00:12", DisplayFormats.exact(t, DateStyle.ISO, true, sys, utc))
        assertEquals("16/12/2025 16:00:12", DisplayFormats.exact(t, DateStyle.DMY, true, sys, utc))
        assertEquals("2025-12-16 16:00", DisplayFormats.exact(t, DateStyle.ISO, false, sys, utc))
        assertEquals("SYS($t,true)", DisplayFormats.exact(t, DateStyle.SYSTEM, true, sys, utc))
    }

    @Test fun conflict_question_tells_two_close_times_apart() {
        val older = t - 2 * DisplayFormats.HOUR_MS - 30_000
        val newer = t - 2 * DisplayFormats.HOUR_MS - 10_000
        assertEquals("2 h ago", DisplayFormats.relative(older, t))
        // Relative would print "2 h ago" for both; the question never does.
        assertEquals(DisplayFormats.relative(older, t), DisplayFormats.relative(newer, t))
        for (style in DateStyle.entries) {
            val text = DisplayFormats.conflictSides(10, older, 20, newer, { "${it}B" }, {
                DisplayFormats.exact(it, style, true, { ms, _ -> java.time.Instant.ofEpochMilli(ms).toString() }, utc)
            })
            val lines = text.split('\n')
            assertEquals(2, lines.size)
            assertTrue(lines[0], lines[0].startsWith("existing: 10B, "))
            assertTrue(lines[1], lines[1].startsWith("new: 20B, "))
            assertFalse(text, text.contains("ago"))
            assertTrue(style.name, lines[0].substringAfter(", ") != lines[1].substringAfter(", "))
        }
        // A side without a time prints its size only.
        assertEquals("existing: 1B\nnew: 2B", DisplayFormats.conflictSides(1, null, 2, null, { "${it}B" }, { "d" }))
    }

    @Test fun format_date_exact_ignores_relative() {
        val before = Format.dateStyle
        try {
            Format.dateStyle = DateStyle.RELATIVE
            val ns = (System.currentTimeMillis() - 60_000) * 1_000_000
            assertTrue(Format.date(ns).contains("ago"))
            assertFalse(Format.dateExact(ns, seconds = true).contains("ago"))
            Format.dateStyle = DateStyle.ISO
            assertEquals(19, Format.dateExact(ns, seconds = true).length)
            assertEquals("", Format.dateExact(null))
        } finally {
            Format.dateStyle = before
        }
    }

    // ------------------------------------------------------------------
    // 3. one size formatter

    @Test fun delete_confirm_sizes_follow_the_decimal_setting() {
        assertEquals("1.5 MB", dev.blazer.files.logic.DeleteConfirm.humanBytes(1536L * 1024, decimal = false))
        assertEquals("1.6 MB", dev.blazer.files.logic.DeleteConfirm.humanBytes(1536L * 1024, decimal = true))
        assertEquals("1.0 kB", dev.blazer.files.logic.DeleteConfirm.humanBytes(1000, decimal = true))
        val before = Format.decimalSizes
        try {
            Format.decimalSizes = true
            assertEquals(Format.size(2_500_000), dev.blazer.files.logic.DeleteConfirm.humanBytes(2_500_000))
            assertEquals("2.5 MB", dev.blazer.files.logic.DeleteConfirm.humanBytes(2_500_000))
            Format.decimalSizes = false
            assertEquals(Format.size(2_500_000), dev.blazer.files.logic.DeleteConfirm.humanBytes(2_500_000))
        } finally {
            Format.decimalSizes = before
        }
    }

    // ------------------------------------------------------------------
    // 4b / 4c. strip: dividers at group boundaries, Paste, never empty

    private val strip: List<String?> = listOf(
        "strip_up", "strip_sort", "strip_refresh", "strip_new", null,
        "strip_copy", "strip_move", "strip_paste", "strip_rename", "strip_delete", null,
        "strip_properties", "strip_share", "strip_search", "strip_hidden", "strip_select_all", "strip_switch",
    )
    private val noClip: (String) -> Boolean = { it != StripPlan.PASTE }

    private fun shown(stored: String, available: (String) -> Boolean = noClip) =
        StripPlan.plan(strip, stored, available).shown()

    private fun assertDividersSane(list: List<String>) {
        assertTrue(list.toString(), list.isEmpty() || (list.first() != "|" && list.last() != "|"))
        for (i in 1 until list.size) assertFalse(list.toString(), list[i] == "|" && list[i - 1] == "|")
    }

    @Test fun strip_default_has_both_dividers_and_paste_follows_the_clipboard() {
        val plain = shown("")
        assertEquals(
            listOf("strip_up", "strip_sort", "strip_refresh", "strip_new", "|",
                "strip_copy", "strip_move", "strip_rename", "strip_delete", "|",
                "strip_properties", "strip_share", "strip_search", "strip_hidden", "strip_select_all", "strip_switch"),
            plain,
        )
        assertTrue("strip_paste" in shown("", { true }))
        // Hidden by the owner: no clipboard brings it back.
        assertFalse("strip_paste" in shown("-strip_paste", { true }))
        assertTrue("strip_paste" in StripPlan.plan(strip, "-strip_paste", { true }).userHidden)
    }

    @Test fun hiding_a_whole_group_leaves_one_divider_and_none_at_an_end() {
        val midGone = shown("-strip_copy\n-strip_move\n-strip_rename\n-strip_delete")
        assertEquals(1, midGone.count { it == "|" })
        assertEquals("|", midGone[4])
        val topGone = shown("-strip_up\n-strip_sort\n-strip_refresh\n-strip_new")
        assertEquals("strip_copy", topGone.first())
        assertEquals(1, topGone.count { it == "|" })
        // Hiding the last item of a group keeps the divider between the groups.
        val newGone = shown("-strip_new")
        assertEquals(listOf("strip_refresh", "|", "strip_copy"), newGone.subList(2, 5))
        assertDividersSane(midGone)
        assertDividersSane(topGone)
    }

    @Test fun a_reordered_item_drops_the_dividers_it_crosses_instead_of_carrying_one() {
        // Delete moved to the top: no divider follows it, the group-0|1 cut is
        // gone (Delete sits above both), the 1|2 cut stays.
        val stored = "+strip_delete\n+strip_up\n+strip_sort\n+strip_refresh\n+strip_new\n" +
            "+strip_copy\n+strip_move\n+strip_paste\n+strip_rename"
        val list = shown(stored)
        assertEquals("strip_delete", list[0])
        assertEquals("strip_up", list[1])
        assertEquals(1, list.count { it == "|" })
        assertEquals("strip_properties", list[list.indexOf("|") + 1])
        assertDividersSane(list)
    }

    @Test fun dividers_stay_sane_for_any_order_and_hidden_set() {
        val keys = strip.filterNotNull()
        val rnd = java.util.Random(5)
        repeat(400) {
            val order = keys.shuffled(rnd)
            val stored = order.joinToString("\n") { (if (rnd.nextInt(3) == 0) "-" else "+") + it }
            val list = shown(stored, { k -> k != StripPlan.PASTE || rnd.nextBoolean() })
            assertDividersSane(list)
            assertTrue(list.any { it != "|" })
            assertTrue(list.count { it == "|" } <= 2)
        }
    }

    @Test fun strip_never_looks_empty() {
        // Everything hidden but Paste, and nothing to paste: Up stays.
        val allButPaste = strip.filterNotNull().filter { it != "strip_paste" }.joinToString("\n") { "-$it" }
        assertEquals(listOf("strip_up"), shown(allButPaste))
        // With something to paste, Paste alone is enough.
        assertEquals(listOf("strip_paste"), shown(allButPaste, { true }))
        // Every item hidden: RowOrder shows them all.
        val all = strip.filterNotNull().joinToString("\n") { "-$it" }
        assertEquals(14, shown(all).count { it != "|" }) // 15 items, Paste has nothing to paste
        // A layout without Up falls back to its first item.
        assertEquals(listOf("b"), StripPlan.plan(listOf("b", null, "a"), "-a", { false }).shown())
    }

    // ------------------------------------------------------------------
    // 4a. path bar at the bottom: browser only

    @Test fun path_bar_bottom_never_in_the_picker() {
        assertTrue(SettingsRules.pathBarAtBottom(true, browserPane = true))
        assertFalse(SettingsRules.pathBarAtBottom(true, browserPane = false))
        assertFalse(SettingsRules.pathBarAtBottom(false, browserPane = true))
    }

    // ------------------------------------------------------------------
    // 4d / 6. root rows: arrange, the picker's path, the decode cache

    private val fav = RootItem("Favourites", "//favourites", -1, null, RootItem.KIND_FAVOURITES)
    private val internal = RootItem("Internal storage", "/storage/emulated/0")
    private val device = RootItem("Device root", "/")
    private val deviceAgain = RootItem("Device root (2)", "/")
    private val provider = RootItem("Provider", "/x", hostTree = 3) // no hostKey: no stable key
    private val nas = RootItem("nas", "/", kind = 3, placeId = 100)
    private val roots = listOf(fav, internal, device, deviceAgain, provider, nas)

    @Test fun arrange_orders_hides_and_keeps_rows_without_a_key() {
        val stored = "+net:100\n-0:/storage/emulated/0"
        val out = RootRowSettings.arrange(stored, roots) { false }
        // Stored first, then the other keyed rows, then a duplicate key and a
        // row without a key, always shown, at the end.
        assertEquals(listOf(nas, fav, device, deviceAgain, provider), out)
        assertEquals(listOf("fav", "0:/storage/emulated/0", "0:/", "net:100"), RootRowSettings.catalog.map { it.key })
        // A hidden row that is open in the pane stays, at its own slot.
        val open = RootRowSettings.arrange(stored, roots) { it === internal }
        assertEquals(listOf(nas, internal, fav, device, deviceAgain, provider), open)
        // Every keyed row hidden: they all show.
        val allHidden = "-fav\n-0:/storage/emulated/0\n-0:/\n-net:100"
        assertEquals(6, RootRowSettings.arrange(allHidden, roots) { false }.size)
    }

    @Test fun the_picker_keeps_every_row_in_default_order() {
        val stored = "+net:100\n-0:/storage/emulated/0\n-fav"
        assertEquals(roots, RootRowSettings.shownRoots(false, stored, roots) { false })
        assertFalse(internal in RootRowSettings.shownRoots(true, stored, roots) { false })
    }

    @Test fun root_order_is_decoded_once_per_text() {
        val text = "+fav\n-0:/"
        val a = RootRowSettings.decoded(text)
        assertSame(a, RootRowSettings.decoded(text))
        assertSame(a, RootRowSettings.decoded(String(text.toCharArray())))
        val b = RootRowSettings.decoded("+0:/")
        assertNotSame(a, b)
        assertEquals(listOf("0:/"), b.map { it.key })
    }

    // ------------------------------------------------------------------
    // 6. RowOrder.move over entries not present right now

    @Test fun move_skips_absent_entries_and_keeps_their_slots() {
        val stored = RowOrder.decode("+a\n+gone1\n+gone2\n+b\n-c")
        val present = listOf("a", "b", "c")
        assertEquals(listOf("b", "gone1", "gone2", "a", "c"), RowOrder.move(stored, present, "b", up = true).map { it.key })
        assertEquals(listOf("b", "gone1", "gone2", "a", "c"), RowOrder.move(stored, present, "a", up = false).map { it.key })
        // First / last / absent: unchanged.
        val keys = stored.map { it.key }
        assertEquals(keys, RowOrder.move(stored, present, "a", up = true).map { it.key })
        assertEquals(keys, RowOrder.move(stored, present, "c", up = false).map { it.key })
        assertEquals(keys, RowOrder.move(stored, present, "gone1", up = true).map { it.key })
        // A hidden entry keeps its state when moved.
        val moved = RowOrder.move(stored, present, "c", up = true)
        assertEquals(RowOrder.Entry("c", false), moved[3])
        // A present key not stored yet moves from its appended slot.
        assertEquals(listOf("a", "gone1", "gone2", "d", "b", "c"),
            RowOrder.move(stored, present + "d", "d", up = true).let { RowOrder.move(it, present + "d", "d", up = true) }.map { it.key })
    }

    // ------------------------------------------------------------------
    // 4e. relative words come from the app's strings

    @Test fun relative_dates_use_the_given_words() {
        val words = object : DisplayFormats.RelativeWords {
            override fun justNow() = "jetzt"
            override fun minutes(n: Int) = "vor $n Min."
            override fun hours(n: Int) = "vor $n Std."
            override fun days(n: Int) = "vor $n T."
        }
        assertEquals("jetzt", DisplayFormats.relative(t - 1_000, t, words))
        assertEquals("vor 5 Min.", DisplayFormats.relative(t - 5 * DisplayFormats.MINUTE_MS, t, words))
        assertEquals("vor 1 Std.", DisplayFormats.relative(t - DisplayFormats.HOUR_MS, t, words))
        assertEquals("vor 3 T.", DisplayFormats.date(t - 3 * DisplayFormats.DAY_MS, DateStyle.RELATIVE, t, { "x" }, utc, words))
        assertEquals("12 min ago", DisplayFormats.relative(t - 12 * DisplayFormats.MINUTE_MS, t))
    }

    // ------------------------------------------------------------------
    // 4g / 6. prefs: wrong type and out of range never throw

    private class FakePrefs(val map: MutableMap<String, Any?>) : android.content.SharedPreferences {
        override fun getAll(): MutableMap<String, *> = map
        override fun getString(key: String?, defValue: String?): String? = (map[key] as String?) ?: defValue
        override fun getStringSet(key: String?, defValues: MutableSet<String>?): MutableSet<String>? = defValues
        override fun getInt(key: String?, defValue: Int): Int = (map[key] as Int?) ?: defValue
        override fun getLong(key: String?, defValue: Long): Long = (map[key] as Long?) ?: defValue
        override fun getFloat(key: String?, defValue: Float): Float = (map[key] as Float?) ?: defValue
        override fun getBoolean(key: String?, defValue: Boolean): Boolean = (map[key] as Boolean?) ?: defValue
        override fun contains(key: String?): Boolean = map.containsKey(key)
        override fun edit(): android.content.SharedPreferences.Editor = throw UnsupportedOperationException()
        override fun registerOnSharedPreferenceChangeListener(l: android.content.SharedPreferences.OnSharedPreferenceChangeListener?) {}
        override fun unregisterOnSharedPreferenceChangeListener(l: android.content.SharedPreferences.OnSharedPreferenceChangeListener?) {}
    }

    @Test fun prefs_read_defensively_and_clamp() {
        val sp = FakePrefs(mutableMapOf(
            "date_style" to 9, "hidden_at_start" to -4, "text_int" to "3",
            "decimal_sizes" to 1, "recent_on" to "yes", "root_row_order" to 42,
            "strip_order" to "+strip_up", "long" to "x".repeat(20),
        ))
        assertEquals(3, PrefRead.int(sp, "date_style", 0, 0, 3))
        assertEquals(0, PrefRead.int(sp, "hidden_at_start", 0, 0, 2))
        assertEquals(1, PrefRead.int(sp, "text_int", 1, 0, 2))
        assertEquals(2, PrefRead.int(sp, "missing", 2, 0, 2))
        assertEquals(false, PrefRead.bool(sp, "decimal_sizes", false))
        assertEquals(true, PrefRead.bool(sp, "recent_on", true))
        assertEquals("", PrefRead.string(sp, "root_row_order", "", 100))
        assertEquals("+strip_up", PrefRead.string(sp, "strip_order", "", 100))
        assertEquals("", PrefRead.string(sp, "long", "", 10))
        // The real store throws on a wrong type; the fake does the same.
        assertTrue(runCatching { sp.getInt("text_int", 0) }.exceptionOrNull() is ClassCastException)
    }
}
