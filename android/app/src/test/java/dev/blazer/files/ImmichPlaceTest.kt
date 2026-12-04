package dev.blazer.files

import android.provider.DocumentsContract
import dev.blazer.files.logic.ImmichRules
import dev.blazer.files.logic.NetPlaces
import dev.blazer.files.logic.PaneLocation
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.PlaceError
import dev.blazer.files.logic.PlaceField
import dev.blazer.files.logic.Proto
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Immich places (step 6): the dialog's address, the store line, the spec the
 * core receives, and the rules the pane and the provider apply on top of the
 * virtual tree (`fs_net::immich`).
 */
class ImmichPlaceTest {

    @Test
    fun an_address_becomes_a_plain_http_place_with_no_user_and_no_folder() {
        for (typed in listOf("http://100.109.55.11:2283", "100.109.55.11:2283", "http://100.109.55.11:2283/api/", "100.109.55.11")) {
            val place = NetPlaces.parseNewPlace("", typed, "ignored", 105, Proto.IMMICH).getOrThrow()
            assertEquals(typed, "immich://api@100.109.55.11:2283", place.spec())
            assertEquals("Immich", place.label)
            assertEquals("/", place.panePath())
            assertEquals("/", place.providerRootPath())
            assertTrue(place.isImmich)
        }
    }

    @Test
    fun https_and_garbage_are_refused_on_the_address_field() {
        val https = NetPlaces.parseNewPlace("", "https://photos.example", "", 105, Proto.IMMICH).exceptionOrNull()
        assertEquals(PlaceField.ADDRESS, (https as PlaceError).field)
        assertTrue(NetPlaces.parseNewPlace("", "", "", 105, Proto.IMMICH).isFailure)
        assertTrue(NetPlaces.parseNewPlace("", "h:notaport", "", 105, Proto.IMMICH).isFailure)
        assertTrue(NetPlaces.parseNewPlace("a|b", "h", "", 105, Proto.IMMICH).isFailure)
    }

    @Test
    fun the_store_line_round_trips() {
        val place = NetPlaces.parseNewPlace("Photos", "http://comintern:2283", "", 107, Proto.IMMICH).getOrThrow()
        val line = NetPlaces.encode(place)
        assertEquals("immich|Photos|api@comintern:2283|/|107", line)
        assertEquals(place, NetPlaces.decode(line))
        // A stored Immich line with a folder is not ours: dropped, not guessed.
        assertNull(NetPlaces.decode("immich|Photos|api@comintern:2283|/x|107"))
    }

    @Test
    fun switching_to_or_from_immich_clears_the_address() {
        assertEquals("", NetPlaces.addressForSwitch("u@h:22", Proto.SFTP, Proto.IMMICH))
        assertEquals("", NetPlaces.addressForSwitch("http://h:2283", Proto.IMMICH, Proto.SMB))
        assertEquals("u@h:445", NetPlaces.addressForSwitch("u@h:22", Proto.SFTP, Proto.SMB))
    }

    @Test
    fun uploads_go_into_timeline_and_albums_only() {
        assertTrue(ImmichRules.acceptsUploads("/Timeline"))
        assertTrue(ImmichRules.acceptsUploads("/Timeline/2026/04"))
        assertTrue(ImmichRules.acceptsUploads("/Albums/Trip"))
        assertFalse(ImmichRules.acceptsUploads("/Albums"))
        assertFalse(ImmichRules.acceptsUploads("/Albums/Trip/x"))
        assertFalse(ImmichRules.acceptsUploads("/People/Ann"))
        assertFalse(ImmichRules.acceptsUploads("/Search/cats"))
        assertFalse(ImmichRules.acceptsUploads("/"))
        assertTrue(ImmichRules.acceptsFolders("/Albums"))
        assertFalse(ImmichRules.acceptsFolders("/Timeline"))
    }

    @Test
    fun a_pane_location_on_immich_is_read_only_where_nothing_can_land() {
        fun at(path: String) = PaneLocation(Core.KIND_NET, PathBytes.of(path), "immich://api@h:2283")
        assertTrue(at("/People/Ann").isImmich)
        assertTrue(at("/People/Ann").isReadOnly)
        assertTrue(at("/").isReadOnly)
        assertFalse(at("/Albums/Trip").isReadOnly)
        assertFalse(at("/Albums").isReadOnly)
        // SFTP places are unchanged.
        val sftp = PaneLocation(Core.KIND_NET, PathBytes.of("/People/Ann"), "sftp://u@h:22")
        assertFalse(sftp.isImmich)
        assertFalse(sftp.isReadOnly)
        assertEquals("h:2283/Albums", at("/Albums").label())
    }

    @Test
    fun search_folders() {
        assertEquals("/Search/cat on a sofa", ImmichRules.searchPath("  cat on a sofa "))
        assertEquals("/Search/a b", ImmichRules.searchPath("a/b"))
        assertNull(ImmichRules.searchPath("  "))
        assertNull(ImmichRules.searchPath(".."))
        assertEquals(8 + 120, ImmichRules.searchPath("x".repeat(500))!!.length)
    }

    @Test
    fun provider_flags_are_the_framework_constants_and_never_offer_a_change() {
        assertEquals(DocumentsContract.Document.FLAG_SUPPORTS_THUMBNAIL, ImmichRules.FLAG_SUPPORTS_THUMBNAIL)
        assertEquals(DocumentsContract.Document.FLAG_DIR_SUPPORTS_CREATE, ImmichRules.FLAG_DIR_SUPPORTS_CREATE)
        assertEquals(DocumentsContract.Root.FLAG_SUPPORTS_CREATE, ImmichRules.ROOT_FLAG_SUPPORTS_CREATE)
        assertEquals(DocumentsContract.Root.FLAG_SUPPORTS_SEARCH, ImmichRules.ROOT_FLAG_SUPPORTS_SEARCH)

        val file = ImmichRules.documentFlags(isDirectory = false, path = "/Albums/A/x.jpg", netWrites = true)
        assertEquals(DocumentsContract.Document.FLAG_SUPPORTS_THUMBNAIL, file)
        val never = DocumentsContract.Document.FLAG_SUPPORTS_DELETE or
            DocumentsContract.Document.FLAG_SUPPORTS_RENAME or
            DocumentsContract.Document.FLAG_SUPPORTS_WRITE or
            DocumentsContract.Document.FLAG_SUPPORTS_MOVE
        for (path in listOf("/", "/Albums", "/Albums/A", "/Timeline/2026/04", "/People/Ann", "/Search/q")) {
            val flags = ImmichRules.documentFlags(isDirectory = true, path = path, netWrites = true)
            assertEquals(path, 0, flags and never)
        }
        assertEquals(
            DocumentsContract.Document.FLAG_DIR_SUPPORTS_CREATE,
            ImmichRules.documentFlags(isDirectory = true, path = "/Albums/A", netWrites = true),
        )
        assertEquals(0, ImmichRules.documentFlags(isDirectory = true, path = "/People/Ann", netWrites = true))
        assertEquals(0, ImmichRules.documentFlags(isDirectory = true, path = "/Albums/A", netWrites = false))
        assertEquals(
            DocumentsContract.Root.FLAG_SUPPORTS_SEARCH,
            ImmichRules.rootFlags(netWrites = false),
        )
        assertEquals(
            DocumentsContract.Root.FLAG_SUPPORTS_SEARCH or DocumentsContract.Root.FLAG_SUPPORTS_CREATE,
            ImmichRules.rootFlags(netWrites = true),
        )
    }
}
