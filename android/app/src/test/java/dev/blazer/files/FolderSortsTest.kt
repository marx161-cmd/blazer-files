package dev.blazer.files

import dev.blazer.files.logic.FolderSorts
import dev.blazer.files.logic.FolderSorts.Order
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.SavedLocation
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Sort per folder (round 4): the stored list and its rules. */
class FolderSortsTest {

    private fun local(p: String) = SavedLocation.of(0, null, PathBytes.of(p))
    private fun root(p: String) = SavedLocation.of(2, null, PathBytes.of(p))
    private fun net(id: Int, p: String) = SavedLocation.of(3, id, PathBytes.of(p))

    @Test fun round_trips_and_keys_by_kind_place_and_path() {
        var list = emptyList<FolderSorts.Entry>()
        list = FolderSorts.set(list, local("/"), Order(1, true))
        list = FolderSorts.set(list, root("/"), Order(2, false))
        list = FolderSorts.set(list, net(101, "/"), Order(3, true))
        val back = FolderSorts.decode(FolderSorts.encode(list))
        assertEquals(3, back.size)
        // Device root, Root (uid 0) and a place's `/` are three folders.
        assertEquals(Order(1, true), FolderSorts.find(back, local("/")))
        assertEquals(Order(2, false), FolderSorts.find(back, root("/")))
        assertEquals(Order(3, true), FolderSorts.find(back, net(101, "/")))
        assertNull(FolderSorts.find(back, net(102, "/")))
    }

    @Test fun effective_order_is_the_folders_own_else_the_default() {
        val list = FolderSorts.set(emptyList(), local("/sd/DCIM"), Order(2, true))
        val def = Order(0, false)
        assertEquals(Order(2, true), FolderSorts.effective(list, local("/sd/DCIM"), def))
        assertEquals(def, FolderSorts.effective(list, local("/sd"), def))
        assertEquals(def, FolderSorts.effective(list, null, def))
        assertEquals(def, FolderSorts.effective(FolderSorts.clear(list, local("/sd/DCIM")), local("/sd/DCIM"), def))
    }

    @Test fun newest_first_bounded_and_replacing() {
        var list = emptyList<FolderSorts.Entry>()
        for (i in 0 until FolderSorts.MAX + 5) list = FolderSorts.set(list, local("/f$i"), Order(i % 4, false))
        assertEquals(FolderSorts.MAX, list.size)
        assertEquals(local("/f${FolderSorts.MAX + 4}"), list.first().folder)
        // The oldest five dropped.
        assertNull(FolderSorts.find(list, local("/f4")))
        assertEquals(Order(1, false), FolderSorts.find(list, local("/f5")))
        // Setting again moves it to the top, no duplicate.
        list = FolderSorts.set(list, local("/f5"), Order(3, true))
        assertEquals(FolderSorts.MAX, list.size)
        assertEquals(local("/f5"), list.first().folder)
        assertEquals(Order(3, true), FolderSorts.find(list, local("/f5")))
    }

    @Test fun broken_lines_are_skipped_never_thrown() {
        val good = FolderSorts.encode(FolderSorts.set(emptyList(), local("/a"), Order(1, false)))
        val text = listOf(
            "", "garbage", "0:-1:L2E|9|0", "0:-1:L2E|1|2", "0:-1:L2E|x|0", "0:7:L2E|1|0",
            "0:-1:YQ|1|0", "0:-1:!!|1|0", "|||", good, good.replace("|1|0", "|2|1"),
        ).joinToString("\n")
        val list = FolderSorts.decode(text)
        assertEquals(1, list.size)
        // The first valid line of a folder wins.
        assertEquals(Order(1, false), FolderSorts.find(list, local("/a")))
        assertTrue(FolderSorts.decode(null).isEmpty())
        // More than MAX lines on read: bounded too.
        val many = (0 until 300).joinToString("\n") { "${local("/x$it").encode()}|0|0" }
        assertEquals(FolderSorts.MAX, FolderSorts.decode(many).size)
    }
}
