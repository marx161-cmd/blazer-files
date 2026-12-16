package dev.blazer.files

import dev.blazer.files.logic.PaneLocation
import dev.blazer.files.logic.PathBytes
import org.junit.Assert.assertEquals
import org.junit.Test

/** Which backend serves a pane path (PaneFragment.kindOf -> PaneLocation.kindAt). */
class PaneKindTest {

    private fun p(s: String) = PathBytes.of(s)

    @Test fun slash_resolves_to_the_kind_of_the_opened_root_row() {
        // "Root (uid 0)" opened at `/`: `/` and everything below is the daemon's.
        val root = mapOf(p("/") to PaneLocation.KIND_ROOT)
        assertEquals(PaneLocation.KIND_ROOT, PaneLocation.kindAt(p("/"), false, false, root))
        assertEquals(PaneLocation.KIND_ROOT, PaneLocation.kindAt(p("/data/local/tmp"), false, false, root))
        // "Device root" opened at `/`: the same paths are local.
        val device = mapOf(p("/") to PaneLocation.KIND_LOCAL)
        assertEquals(PaneLocation.KIND_LOCAL, PaneLocation.kindAt(p("/"), false, false, device))
        assertEquals(PaneLocation.KIND_LOCAL, PaneLocation.kindAt(p("/data/local/tmp"), false, false, device))
        // Nothing opened: local.
        assertEquals(PaneLocation.KIND_LOCAL, PaneLocation.kindAt(p("/"), false, false, emptyMap()))
    }

    @Test fun longest_opened_root_wins_and_archive_or_place_override() {
        val both = mapOf(p("/") to PaneLocation.KIND_ROOT, p("/storage/emulated/0") to PaneLocation.KIND_LOCAL)
        assertEquals(PaneLocation.KIND_LOCAL, PaneLocation.kindAt(p("/storage/emulated/0/DCIM"), false, false, both))
        assertEquals(PaneLocation.KIND_ROOT, PaneLocation.kindAt(p("/storage/emulated"), false, false, both))
        // `/storage/emulated/0x` is not under `/storage/emulated/0`.
        assertEquals(PaneLocation.KIND_ROOT, PaneLocation.kindAt(p("/storage/emulated/0x"), false, false, both))
        val root = mapOf(p("/") to PaneLocation.KIND_ROOT)
        assertEquals(PaneLocation.KIND_ARCHIVE, PaneLocation.kindAt(p("/a.zip/x"), true, false, root))
        assertEquals(PaneLocation.KIND_NET, PaneLocation.kindAt(p("/"), false, true, root))
    }
}
