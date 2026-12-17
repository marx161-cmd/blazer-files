package dev.blazer.files

import dev.blazer.files.logic.FolderSorts
import dev.blazer.files.logic.NetPlaces
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.RowOrder
import dev.blazer.files.logic.SavedLocation
import dev.blazer.files.logic.SettingsRules
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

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
}
