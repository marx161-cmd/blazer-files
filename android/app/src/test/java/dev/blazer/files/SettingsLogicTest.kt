package dev.blazer.files

import dev.blazer.files.logic.DisplayFormats
import dev.blazer.files.logic.DisplayFormats.DateStyle
import dev.blazer.files.logic.OpenRules
import dev.blazer.files.logic.RowOrder
import dev.blazer.files.logic.RowOrder.Entry
import dev.blazer.files.logic.SettingsRules
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.TimeZone

/** Settings page (round 5): order store, date/size options, small rules. */
class SettingsLogicTest {

    // ------------------------------------------------------------------
    // RowOrder

    private val present = listOf("fav", "0:/storage/emulated/0", "2:/data/data/com.termux/files/home", "0:/", "net:1")

    @Test fun empty_store_shows_everything_in_default_order() {
        assertEquals(present, RowOrder.visible(emptyList(), present))
        assertEquals(present, RowOrder.visible(RowOrder.decode(""), present))
        assertEquals(present, RowOrder.visible(RowOrder.decode(null), present))
    }

    @Test fun round_trip_keeps_order_and_visibility() {
        val list = listOf(Entry("net:1", true), Entry("fav", false), Entry("0:/", true))
        assertEquals(list, RowOrder.decode(RowOrder.encode(list)))
    }

    @Test fun stored_order_first_then_new_keys_shown_at_the_end() {
        val stored = RowOrder.decode("+net:1\n-fav\n+0:/")
        assertEquals(
            listOf("net:1", "0:/", "0:/storage/emulated/0", "2:/data/data/com.termux/files/home"),
            RowOrder.visible(stored, present),
        )
        // A brand-new provider row appears, shown, at the end.
        val more = present + "host:root:com.example:primary"
        assertEquals("host:root:com.example:primary", RowOrder.visible(stored, more).last())
    }

    @Test fun absent_keys_keep_their_slot() {
        val stored = RowOrder.decode("+net:7\n+0:/\n+fav")
        // net:7 is down right now: not shown, but stays stored in front.
        assertEquals(listOf("0:/", "fav", "0:/storage/emulated/0", "2:/data/data/com.termux/files/home", "net:1"),
            RowOrder.visible(stored, present))
        val moved = RowOrder.move(stored, present, "fav", up = true)
        assertEquals("net:7", moved[0].key)
        assertEquals(listOf("net:7", "fav", "0:/"), moved.take(3).map { it.key })
    }

    @Test fun all_hidden_shows_all() {
        val stored = present.map { Entry(it, false) }
        assertTrue(RowOrder.allHidden(stored, present))
        assertEquals(present, RowOrder.visible(stored, present))
    }

    @Test fun open_rows_stay_shown_while_hidden() {
        val stored = RowOrder.decode("-net:1")
        assertFalse("net:1" in RowOrder.visible(stored, present))
        assertTrue("net:1" in RowOrder.visible(stored, present, alwaysShow = setOf("net:1")))
    }

    @Test fun move_at_the_edges_is_a_no_op_and_unknown_keys_are_ignored() {
        val first = RowOrder.move(emptyList(), present, "fav", up = true)
        assertEquals(present, first.map { it.key })
        val last = RowOrder.move(emptyList(), present, "net:1", up = false)
        assertEquals(present, last.map { it.key })
        assertEquals(present, RowOrder.move(emptyList(), present, "nope", up = true).map { it.key })
        val down = RowOrder.move(emptyList(), present, "fav", up = false)
        assertEquals(listOf("0:/storage/emulated/0", "fav"), down.take(2).map { it.key })
    }

    @Test fun set_shown_hides_one_row() {
        val list = RowOrder.setShown(emptyList(), present, "0:/", false)
        assertEquals(present - "0:/", RowOrder.visible(list, present))
        assertEquals(present.size, RowOrder.arranged(list, present).size)
    }

    @Test fun corrupt_text_is_skipped_never_thrown() {
        val text = "garbage\n+\n*x\n+ok\n+ok\n-also\n+bad\u0001key\n" + "+" + "k".repeat(RowOrder.MAX_KEY + 1)
        assertEquals(listOf(Entry("ok", true), Entry("also", false)), RowOrder.decode(text))
        val huge = (0 until 1000).joinToString("\n") { "+k$it" }
        assertEquals(RowOrder.MAX_ENTRIES, RowOrder.decode(huge).size)
    }

    @Test fun merge_is_bounded_and_keeps_present_rows() {
        val stored = (0 until RowOrder.MAX_ENTRIES).map { Entry("old$it", true) }
        val merged = RowOrder.merge(stored, present)
        assertEquals(RowOrder.MAX_ENTRIES, merged.size)
        assertTrue(merged.map { it.key }.containsAll(present))
    }

    // ------------------------------------------------------------------
    // dates and sizes

    private val utc = TimeZone.getTimeZone("UTC")
    private val t = 1_765_900_800_000L // 2025-12-16 16:00:00 UTC

    @Test fun date_styles() {
        val sys: (Long) -> String = { "SYS" }
        assertEquals("SYS", DisplayFormats.date(t, DateStyle.SYSTEM, t, sys, utc))
        assertEquals("16/12/2025 16:00", DisplayFormats.date(t, DateStyle.DMY, t, sys, utc))
        assertEquals("2025-12-16 16:00", DisplayFormats.date(t, DateStyle.ISO, t, sys, utc))
        assertEquals("3 h ago", DisplayFormats.date(t - 3 * DisplayFormats.HOUR_MS - 5, DateStyle.RELATIVE, t, sys, utc))
        assertEquals("SYS", DisplayFormats.date(t - 8 * DisplayFormats.DAY_MS, DateStyle.RELATIVE, t, sys, utc))
    }

    @Test fun relative_steps() {
        assertEquals("just now", DisplayFormats.relative(t - 10_000, t))
        assertEquals("just now", DisplayFormats.relative(t + 30_000, t))
        assertNull(DisplayFormats.relative(t + 5 * DisplayFormats.MINUTE_MS, t))
        assertEquals("12 min ago", DisplayFormats.relative(t - 12 * DisplayFormats.MINUTE_MS, t))
        assertEquals("2 d ago", DisplayFormats.relative(t - 2 * DisplayFormats.DAY_MS, t))
        assertEquals("6 d ago", DisplayFormats.relative(t - 7 * DisplayFormats.DAY_MS + 1, t))
        assertNull(DisplayFormats.relative(t - 7 * DisplayFormats.DAY_MS, t))
    }

    @Test fun date_style_of_bad_value_is_system() {
        assertEquals(DateStyle.SYSTEM, DateStyle.of(-1))
        assertEquals(DateStyle.SYSTEM, DateStyle.of(99))
        assertEquals(DateStyle.RELATIVE, DateStyle.of(3))
    }

    @Test fun sizes_binary_as_before_and_decimal() {
        assertEquals("1023 B", DisplayFormats.size(1023, false))
        assertEquals("1.0 KB", DisplayFormats.size(1024, false))
        assertEquals("1.5 MB", DisplayFormats.size(1024L * 1536, false))
        assertEquals("1.0 kB", DisplayFormats.size(1000, true))
        assertEquals("999 B", DisplayFormats.size(999, true))
        assertEquals("1.5 GB", DisplayFormats.size(1_500_000_000, true))
        assertEquals("?", DisplayFormats.size(-1, true))
        // Format.size defaults to binary (unchanged look).
        assertEquals("1.0 KB", Format.size(1024))
    }

    // ------------------------------------------------------------------
    // small rules

    @Test fun hidden_at_start() {
        assertTrue(SettingsRules.hiddenAtStart(SettingsRules.HIDDEN_AS_LEFT, true))
        assertFalse(SettingsRules.hiddenAtStart(SettingsRules.HIDDEN_AS_LEFT, false))
        assertFalse(SettingsRules.hiddenAtStart(SettingsRules.HIDDEN_OFF, true))
        assertTrue(SettingsRules.hiddenAtStart(SettingsRules.HIDDEN_ON, false))
    }

    @Test fun root_keys_are_stable_and_distinct() {
        assertEquals("fav", SettingsRules.rootKey(true, -2, null, null, -1, "/"))
        assertEquals("0:/", SettingsRules.rootKey(false, 0, null, null, -1, "/"))
        assertEquals("2:/", SettingsRules.rootKey(false, 2, null, null, -1, "/"))
        assertEquals("net:101", SettingsRules.rootKey(false, 3, 101, null, -1, "/"))
        assertEquals("host:root:a.b:primary", SettingsRules.rootKey(false, 0, null, "root:a.b:primary", 4, "/__host/4"))
        assertNull(SettingsRules.rootKey(false, 0, null, null, 4, "/__host/4"))
        assertNull(SettingsRules.rootKey(false, 3, null, null, -1, "/"))
    }

    @Test fun install_source_from_flags() {
        assertEquals(SettingsRules.InstallSource.ROM, SettingsRules.installSource(0x1))
        assertEquals(SettingsRules.InstallSource.ROM_UPDATED, SettingsRules.installSource(0x81))
        assertEquals(SettingsRules.InstallSource.DATA, SettingsRules.installSource(0))
    }

    @Test fun debug_info_leaves_out_paths_and_hosts() {
        val text = SettingsRules.debugInfo(
            listOf("version" to "0.2-system", "where" to "/storage/emulated/0", "host" to "user@comrade", "url" to "smb://x"),
        )
        assertEquals("version: 0.2-system\nwhere: (left out)\nhost: (left out)\nurl: (left out)", text)
    }

    @Test fun tap_ticks_swaps_row_and_icon() {
        fun tap(onIcon: Boolean, sel: Boolean, ticks: Boolean) =
            OpenRules.tap(isDir = false, isContainer = false, onIcon = onIcon, selectionActive = sel, canOpen = true, tapTicks = ticks)
        assertEquals(OpenRules.Tap.OPEN, tap(onIcon = false, sel = false, ticks = false))
        assertEquals(OpenRules.Tap.TOGGLE, tap(onIcon = true, sel = false, ticks = false))
        assertEquals(OpenRules.Tap.TOGGLE, tap(onIcon = false, sel = false, ticks = true))
        assertEquals(OpenRules.Tap.OPEN, tap(onIcon = true, sel = false, ticks = true))
        assertEquals(OpenRules.Tap.TOGGLE, tap(onIcon = true, sel = true, ticks = true))
        assertEquals(OpenRules.Tap.FOLDER, OpenRules.tap(true, false, false, false, true, true))
    }
}
