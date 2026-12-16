package dev.blazer.files

import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.SavedLocation
import dev.blazer.files.logic.SavedLocations
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Favourites + recent locations: the stored text and the list rules (round 3). */
class SavedLocationsTest {

    private fun local(p: String) = SavedLocation.of(0, null, PathBytes.of(p))
    private fun root(p: String) = SavedLocation.of(2, null, PathBytes.of(p))
    private fun net(id: Int, p: String) = SavedLocation.of(3, id, PathBytes.of(p))

    @Test fun encoding_round_trips_kind_place_and_raw_bytes() {
        val raw = PathBytes.of(byteArrayOf('/'.code.toByte(), 'd'.code.toByte(), 0xff.toByte(), ':'.code.toByte()))
        for (loc in listOf(local("/storage/emulated/0/DCIM"), root("/data/adb"), net(101, "/Albums/x"), SavedLocation.of(0, null, raw))) {
            val back = SavedLocation.decode(loc.encode())
            assertEquals(loc, back)
            assertTrue(back!!.path.bytes.contentEquals(loc.path.bytes))
        }
        // The encoding is stable text: kind, place, base64url without padding.
        assertEquals("3:101:L2E", net(101, "/a").encode())
        assertEquals("0:-1:L2E", local("/a").encode())
    }

    @Test fun a_place_id_only_belongs_to_a_network_location() {
        assertEquals(SavedLocation.NO_PLACE, SavedLocation.of(0, 7, PathBytes.of("/x")).placeId)
        assertNull(SavedLocation.decode("0:7:L2E"))
        assertNull(SavedLocation.decode("3:-1:L2E"))
    }

    @Test fun decode_refuses_broken_relative_archive_and_nul_entries() {
        assertNull(SavedLocation.decode(""))
        assertNull(SavedLocation.decode("0:-1"))
        assertNull(SavedLocation.decode("x:-1:L2E"))
        assertNull(SavedLocation.decode("4:-1:L2E")) // archive
        assertNull(SavedLocation.decode("1:-1:L2E")) // SAF host
        assertNull(SavedLocation.decode("0:-1:YQ")) // "a": not absolute
        assertNull(SavedLocation.decode("0:-1:L2EAYg")) // "/a\0b"
        assertNull(SavedLocation.decode("0:-1:***"))
    }

    @Test fun list_decoding_skips_bad_lines_and_duplicates() {
        val a = local("/a")
        val b = net(5, "/b")
        val text = listOf(a.encode(), "junk", b.encode(), a.encode()).joinToString("\n")
        assertEquals(listOf(a, b), SavedLocations.decodeList(text))
        assertEquals(emptyList<SavedLocation>(), SavedLocations.decodeList(null))
        assertEquals(listOf(a, b), SavedLocations.decodeList(SavedLocations.encodeList(listOf(a, b))))
    }

    @Test fun same_path_other_kind_or_place_is_another_location() {
        assertFalse(local("/") == root("/"))
        assertFalse(net(1, "/") == net(2, "/"))
        assertEquals(3, setOf(local("/"), root("/"), net(1, "/")).size)
    }

    @Test fun favourites_add_at_the_end_once_and_reorder() {
        val a = local("/a"); val b = local("/b"); val c = root("/c")
        var list = SavedLocations.addFavourite(emptyList(), a)
        list = SavedLocations.addFavourite(list, b)
        list = SavedLocations.addFavourite(list, c)
        assertEquals(listOf(a, b, c), SavedLocations.addFavourite(list, b))
        assertEquals(listOf(b, a, c), SavedLocations.moveUp(list, b))
        assertEquals(list, SavedLocations.moveUp(list, a))
        assertEquals(listOf(a, c, b), SavedLocations.moveDown(list, b))
        assertEquals(list, SavedLocations.moveDown(list, c))
        assertEquals(listOf(a, c), SavedLocations.remove(list, b))
        assertEquals(list, SavedLocations.moveUp(list, local("/nope")))
    }

    @Test fun favourites_stop_at_the_cap() {
        val full = (0 until SavedLocations.MAX_FAVOURITES).map { local("/f$it") }
        assertEquals(full, SavedLocations.addFavourite(full, local("/one-more")))
    }

    @Test fun recent_is_newest_first_deduplicated_and_capped() {
        var list = emptyList<SavedLocation>()
        for (i in 0 until 20) list = SavedLocations.pushRecent(list, local("/r$i"))
        assertEquals(SavedLocations.MAX_RECENT, list.size)
        assertEquals(local("/r19"), list.first())
        list = SavedLocations.pushRecent(list, local("/r10"))
        assertEquals(local("/r10"), list.first())
        assertEquals(1, list.count { it == local("/r10") })
        assertEquals(SavedLocations.MAX_RECENT, list.size)
    }

    @Test fun removed_places_drop_from_recent_and_are_detected_for_favourites() {
        val list = listOf(local("/a"), net(101, "/x"), net(102, "/y"), root("/z"))
        assertEquals(listOf(local("/a"), net(101, "/x"), root("/z")), SavedLocations.dropRemovedPlaces(list, setOf(101)))
        assertFalse(SavedLocations.placeExists(net(102, "/y"), setOf(101)))
        assertTrue(SavedLocations.placeExists(local("/a"), emptySet()))
    }

    @Test fun only_folders_the_pane_reads_itself_can_be_saved() {
        assertTrue(SavedLocations.canSave(0, null, isSearchRow = false, inHostTree = false))
        assertTrue(SavedLocations.canSave(2, null, isSearchRow = false, inHostTree = false))
        assertTrue(SavedLocations.canSave(3, 101, isSearchRow = false, inHostTree = false))
        assertFalse(SavedLocations.canSave(3, null, isSearchRow = false, inHostTree = false))
        assertFalse(SavedLocations.canSave(4, null, isSearchRow = false, inHostTree = false)) // archive
        assertFalse(SavedLocations.canSave(1, null, isSearchRow = false, inHostTree = false)) // SAF
        assertFalse(SavedLocations.canSave(0, null, isSearchRow = true, inHostTree = false))
        assertFalse(SavedLocations.canSave(0, null, isSearchRow = false, inHostTree = true))
    }

    @Test fun label_is_the_folder_name() {
        assertEquals("DCIM", local("/storage/emulated/0/DCIM").label)
        assertEquals("/", root("/").label)
    }

    @Test fun only_a_browser_pane_records_recents_or_edits_favourites() {
        assertTrue(SavedLocations.browserPane(pickerArgument = false, pickHandlerSet = false))
        // The picker's panes are created (and navigate) before the handler is
        // attached: the creation argument alone already says "picker".
        assertFalse(SavedLocations.browserPane(pickerArgument = true, pickHandlerSet = false))
        assertFalse(SavedLocations.browserPane(pickerArgument = true, pickHandlerSet = true))
        assertFalse(SavedLocations.browserPane(pickerArgument = false, pickHandlerSet = true))
    }

    @Test fun path_lookups_skip_favourite_rows() {
        val fav = SavedLocation.of(SavedLocation.KIND_LOCAL, null, PathBytes.of("/storage/emulated/0/DCIM"))
        val header = dev.blazer.files.ui.RootItem("Favourites", "//favourites", -1, null, dev.blazer.files.ui.RootItem.KIND_FAVOURITES)
        val favRow = dev.blazer.files.ui.RootItem("DCIM", "/storage/emulated/0/DCIM", -1, null, dev.blazer.files.ui.RootItem.KIND_FAVOURITES, null, fav)
        val real = dev.blazer.files.ui.RootItem("DCIM", "/storage/emulated/0/DCIM")
        val rows = listOf(
            dev.blazer.files.ui.Row.ofRoot(header),
            dev.blazer.files.ui.Row.ofRoot(favRow, 1),
            dev.blazer.files.ui.Row.ofRoot(real),
        )
        assertTrue(rows[1].isFavouriteRow)
        assertFalse(rows[2].isFavouriteRow)
        val dcim = PathBytes.of("/storage/emulated/0/DCIM")
        assertEquals(2, dev.blazer.files.ui.Row.indexOfPath(rows, dcim, dirOnly = true))
        assertEquals(2, dev.blazer.files.ui.Row.indexOfPath(rows, dcim, dirOnly = false))
        assertEquals(-1, dev.blazer.files.ui.Row.indexOfPath(rows.take(2), dcim, dirOnly = true))
        assertEquals(-1, dev.blazer.files.ui.Row.indexOfPath(rows, PathBytes.of("//favourites"), dirOnly = false))
    }

    // ---- round 4: which root row a saved folder belongs to, and its labels

    private val roots = listOf(
        dev.blazer.files.ui.RootItem("Internal storage", "/storage/emulated/0"),
        dev.blazer.files.ui.RootItem("Termux home", "/data/data/com.termux/files/home", -1, null, 2),
        dev.blazer.files.ui.RootItem("Device root", "/"),
        dev.blazer.files.ui.RootItem("Root (uid 0)", "/", -1, null, 2),
        dev.blazer.files.ui.RootItem("Apps", "/data/data", -1, null, 2),
        dev.blazer.files.ui.RootItem("comrade", "/home/comrade", -1, null, 3, 1),
        dev.blazer.files.ui.RootItem("Immich", "/", -1, null, 3, 101),
        dev.blazer.files.ui.RootItem("ddrxt4", "/ddrxt4", -1, null, 3, 102),
    )

    @Test fun the_file_system_root_is_itself() {
        assertTrue(PathBytes.ROOT.startsWith(PathBytes.ROOT))
        assertTrue(PathBytes.of("/a").startsWith(PathBytes.ROOT))
        assertTrue(PathBytes.of("/a").startsWith(PathBytes.of("/a")))
        assertFalse(PathBytes.ROOT.startsWith(PathBytes.of("/a")))
        assertFalse(PathBytes.of("/ab").startsWith(PathBytes.of("/a")))
    }

    @Test fun a_saved_root_folder_resolves_to_its_own_root_row() {
        // The phone bug: Recent -> "Device root" (/) found no row and did nothing.
        assertEquals("Device root", SavedLocations.rootFor(roots, local("/"))!!.label)
        assertEquals("Root (uid 0)", SavedLocations.rootFor(roots, root("/"))!!.label)
        assertEquals("Immich", SavedLocations.rootFor(roots, net(101, "/"))!!.label)
        assertEquals("comrade", SavedLocations.rootFor(roots, net(1, "/home/comrade"))!!.label)
        assertEquals("ddrxt4", SavedLocations.rootFor(roots, net(102, "/ddrxt4"))!!.label)
        // The longest row of the same kind wins; the path itself counts.
        assertEquals("Internal storage", SavedLocations.rootFor(roots, local("/storage/emulated/0"))!!.label)
        assertEquals("Internal storage", SavedLocations.rootFor(roots, local("/storage/emulated/0/DCIM"))!!.label)
        assertEquals("Device root", SavedLocations.rootFor(roots, local("/storage"))!!.label)
        assertEquals("Termux home", SavedLocations.rootFor(roots, root("/data/data/com.termux/files/home"))!!.label)
        assertEquals("Apps", SavedLocations.rootFor(roots, root("/data/data/x"))!!.label)
        assertEquals("Root (uid 0)", SavedLocations.rootFor(roots, root("/system"))!!.label)
        // A removed place has no row.
        assertNull(SavedLocations.rootFor(roots, net(999, "/")))
    }

    @Test fun a_root_rows_own_folder_is_called_like_the_row() {
        fun t(loc: SavedLocation) = SavedLocations.title(loc, SavedLocations.rootFor(roots, loc))
        assertEquals("Internal storage", t(local("/storage/emulated/0")))
        assertEquals("Device root", t(local("/")))
        assertEquals("Root (uid 0)", t(root("/")))
        assertEquals("Termux home", t(root("/data/data/com.termux/files/home")))
        assertEquals("Immich", t(net(101, "/")))
        assertEquals("comrade", t(net(1, "/home/comrade")))
        // Below the top: the folder's own name.
        assertEquals("DCIM", t(local("/storage/emulated/0/DCIM")))
        assertEquals("Albums", t(net(101, "/Albums")))
        // No row (removed place): the name, "/" for a root.
        assertEquals("/", t(net(999, "/")))
    }

    @Test fun the_second_line_never_lets_two_roots_look_alike() {
        fun w(loc: SavedLocation, place: String?) = SavedLocations.where(
            loc, SavedLocations.rootFor(roots, loc), place,
            { if (it == "/storage/emulated/0") "/sdcard" else it }, { "removed: $it" },
        )
        assertEquals("/sdcard", w(local("/storage/emulated/0"), null))
        assertEquals("/", w(local("/"), null))
        assertEquals("Root (uid 0) · /", w(root("/"), null))
        assertEquals("Immich · /", w(net(101, "/"), "Immich"))
        assertEquals("Termux home · /data/data/com.termux/files/home/x", w(root("/data/data/com.termux/files/home/x"), null))
        assertEquals("removed: /", w(net(999, "/"), null))
        val all = listOf(w(local("/"), null), w(root("/"), null), w(net(101, "/"), "Immich"))
        assertEquals(3, all.toSet().size)
    }
}
