package dev.blazer.files

import dev.blazer.files.logic.NetPlaces
import dev.blazer.files.logic.Place
import dev.blazer.files.logic.Proto
import dev.blazer.files.provider.DocIds
import dev.blazer.files.provider.DocUri
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The picker's own-provider mapping (plan 2026-11-29-documents-provider, phase
 * 2b).
 *
 * `PickActivity` may hand out documents and trees outside the shared volume;
 * those become our `content://<appId>.doc/...` URIs, whose document ids are the
 * provider's own `DocIds` codec.  This is the pure half — no Android types, so
 * the host JVM runs it — and the only place the two sides are tied together.
 *
 * The failure this guards against is silent: a path that maps to `null` makes
 * the picker drop the document, and the caller receives either a cancel or a
 * result without the file the user tapped.
 */
class DocUriTest {

    private fun bytes(s: String): ByteArray = s.toByteArray(Charsets.UTF_8)

    private fun id(kind: Int, path: String): String? = DocUri.documentIdFor(kind, bytes(path))

    private fun idLocal(path: String): String? = id(Core.KIND_LOCAL, path)

    private fun asPath(pair: Pair<Int, ByteArray>?): String? =
        pair?.let { String(it.second, Charsets.UTF_8) }

    private fun fail(message: String): Nothing = throw AssertionError(message)

    /** A published place's root, as the provider registers it. */
    private fun publish(vararg places: Place) {
        DocIds.setNetworkRoots(
            places.map {
                DocIds.Root(
                    id = DocIds.netRootId(it.id),
                    title = it.label,
                    kind = DocIds.Kind.NETWORK,
                    path = it.providerRootPath(),
                )
            }
        )
    }

    @After
    fun clearNetworkRoots() {
        DocIds.resetNetworkRoots()
    }

    // ------------------------------------------------------------ kinds/authority

    /**
     * The mapping takes Core's location kinds, but this file must stay free of
     * Android imports, so it carries its own copies of the two numbers.  They
     * are `const`, so this comparison is compile-time and never initialises
     * Core (which owns a Looper) on the host.
     */
    @Test
    fun theKindNumbersAreCoresLocationKinds() {
        assertEquals(Core.KIND_LOCAL, DocUri.KIND_LOCAL)
        assertEquals(Core.KIND_ROOT, DocUri.KIND_ROOT)
    }

    @Test
    fun theAuthorityIsTheApplicationIdPlusDotDoc() {
        assertEquals("dev.blazer.files.doc", DocUri.authority("dev.blazer.files"))
        assertEquals("com.android.documentsui.doc", DocUri.authority("com.android.documentsui"))
    }

    // ------------------------------------------------------------ document ids

    @Test
    fun aPrimaryPathMapsToTheSdRoot() {
        assertEquals(
            DocIds.encodePath("sd", bytes("Music/x.mp3")),
            idLocal("/storage/emulated/0/Music/x.mp3"),
        )
        assertEquals(
            "the volume itself is the root document",
            DocIds.encodePath("sd", ByteArray(0)),
            idLocal("/storage/emulated/0"),
        )
    }

    @Test
    fun aPathUnderDownloadMapsToTheDownloadRoot() {
        // `dl` is a published root on its own; the longest root wins.
        assertEquals(
            DocIds.encodePath("dl", bytes("report.pdf")),
            idLocal("/storage/emulated/0/Download/report.pdf"),
        )
    }

    @Test
    fun aTermuxHomePathMapsToTheTermuxRoot() {
        assertEquals(
            DocIds.encodePath("termux", bytes(".bashrc")),
            idLocal("/data/data/com.termux/files/home/.bashrc"),
        )
    }

    @Test
    fun aTmpPathMapsToTmpAndTheDeviceRootMapsToRoot() {
        assertEquals(DocIds.encodePath("tmp", bytes("x")), idLocal("/data/local/tmp/x"))
        assertEquals(DocIds.encodePath("root", bytes("system/build.prop")), idLocal("/system/build.prop"))
        assertEquals("the device root itself", DocIds.encodePath("root", ByteArray(0)), idLocal("/"))
    }

    @Test
    fun theLongestPublishedRootWins() {
        // `/` covers everything, so `/data/local/tmp` must beat it.
        assertEquals(DocIds.encodePath("tmp", bytes("x")), idLocal("/data/local/tmp/x"))
        assertEquals(
            "tmp is not a parent of tmpfoo",
            DocIds.encodePath("root", bytes("data/local/tmpfoo/x")),
            idLocal("/data/local/tmpfoo/x"),
        )
        assertEquals(DocIds.encodePath("root", bytes("data/local")), idLocal("/data/local"))
    }

    @Test
    fun bothLocalAndRootKindsMap() {
        // The picker browses as the app itself (kind 0); a root listing runs
        // through uid 0 (kind 2).  The document id is a path either way.
        assertEquals(idLocal("/system/build.prop"), id(Core.KIND_ROOT, "/system/build.prop"))
    }

    @Test
    fun aTrailingSlashAndEmptySegmentsAreCollapsed() {
        assertEquals(idLocal("/data/local/tmp/x"), idLocal("/data/local/tmp//x/"))
    }

    @Test
    fun anythingThatIsNotOursIsNull() {
        val tmp = bytes("/data/local/tmp/x")
        assertNull("a SAF host tree is not a path", DocUri.documentIdFor(Core.KIND_HOST, tmp))
        assertNull("a network place is not a path", DocUri.documentIdFor(Core.KIND_NET, tmp))
        assertNull("the host pseudo-tree", idLocal("/__host/tree/123/name"))
        assertNull("empty", idLocal(""))
        assertNull("relative", idLocal("storage/emulated/0/x"))
        assertNull("a dot-dot escape", idLocal("/data/local/tmp/../secret"))
        assertNull(
            "a NUL byte",
            DocUri.documentIdFor(Core.KIND_LOCAL, bytes("/data/local/tmp/a\u0000b")),
        )
    }

    // ------------------------------------------------------------ path back

    @Test
    fun theRoundTripSurvivesSpacesAndNonAscii() {
        val paths = listOf(
            "/data/data/com.termux/files/home/notes/diary 2026-11.txt" to Core.KIND_ROOT,
            "/data/data/com.termux/files/home/日本語/メモ.txt" to Core.KIND_ROOT,
            "/storage/emulated/0/Music/Björk – Jóga.mp3" to Core.KIND_LOCAL,
            "/system/build.prop" to Core.KIND_ROOT,
        )
        for ((path, kind) in paths) {
            val docId = idLocal(path) ?: fail("no document id for $path")
            val back = DocUri.pathOf(docId)
            assertEquals("kind of $path", kind, back?.first)
            assertArrayEquals("path of $path", bytes(path), back?.second)
        }
    }

    @Test
    fun theRoundTripIsByteExactForANameThatIsNotUtf8() {
        val raw = bytes("/data/data/com.termux/files/home/a").plus(0xFF.toByte()).plus('A'.code.toByte())
        val docId = DocUri.documentIdFor(Core.KIND_LOCAL, raw) ?: fail("no document id for the raw path")
        assertTrue("the raw path is under the termux root", docId.startsWith("termux:"))
        assertArrayEquals(raw, DocUri.pathOf(docId)?.second)
    }

    @Test
    fun pathOfReturnsTheCoreKindOfTheRoot() {
        assertEquals(Core.KIND_LOCAL, DocUri.pathOf(DocIds.encodePath("sd", bytes("Music/x.mp3")))?.first)
        assertEquals(Core.KIND_ROOT, DocUri.pathOf(DocIds.encodePath("termux", bytes(".bashrc")))?.first)
        assertEquals(Core.KIND_ROOT, DocUri.pathOf(DocIds.encodePath("root", ByteArray(0)))?.first)
        assertEquals("/", asPath(DocUri.pathOf(DocIds.encodePath("root", ByteArray(0)))))
        assertEquals(
            "/data/data/com.termux/files/home/a b",
            asPath(DocUri.pathOf(DocIds.encodePath("termux", bytes("a b")))),
        )
    }

    @Test
    fun pathOfRejectsWhatWeDoNotPublish() {
        assertNull("no place is published without the store", DocUri.pathOf("comrade:"))
        assertNull("the apps root has no path", DocUri.pathOf("apps:"))
        assertNull("a package below apps", DocUri.pathOf(DocIds.encodeApps("com.termux", null)))
        assertNull("an unknown root", DocUri.pathOf("nope:"))
        assertNull("malformed base64", DocUri.pathOf("sd:!!!!"))
        assertNull("non-canonical base64", DocUri.pathOf("sd:aa"))
        assertNull("one field", DocUri.pathOf("sd"))
        assertNull("empty", DocUri.pathOf(""))
        assertNull("a dot-dot relative path", DocUri.pathOf("sd:Li4"))
    }

    @Test
    fun aPlaceDocumentHasNoLocalPath() {
        publish(NetPlaces.COMRADE)
        val id = DocIds.encodeNet(NetPlaces.PLACE_COMRADE, bytes("notes/x"))
        // A place root's path is a *remote* one: handing it out as a local
        // path would make the caller read the phone's `/notes/x`.
        assertNull(DocUri.pathOf(id))
        assertNull(DocUri.pathOf(DocIds.encodeNet(NetPlaces.PLACE_COMRADE, ByteArray(0))))
    }

    // ------------------------------------------------------------ network place

    @Test
    fun aPlaceRelativePathMapsToItsProviderRoot() {
        val place = NetPlaces.COMRADE
        publish(place)

        val id = DocUri.netDocumentIdFor(place, bytes("notes/diary 2026.txt"))
            ?: fail("no document id for a place document")
        assertTrue("the id names the place: $id", id.startsWith("net${place.id}:"))
        // Round-trip: the id decodes to the same place and the same relative path.
        val doc = DocIds.decode(id).getOrElse { throw AssertionError("decode('$id') failed: $it", it) }
        assertEquals(DocIds.netRootId(place.id), doc.rootId)
        assertEquals("notes/diary 2026.txt", String(doc.rel, Charsets.UTF_8))
        assertNull("a place document has no local path through this mapping", DocUri.pathOf(id))

        // The place root itself is the empty relative path.
        assertEquals("net${place.id}:", DocUri.netDocumentIdFor(place, ByteArray(0)))

        // Raw bytes survive: the mapping does not go through a String.
        val raw = byteArrayOf('a'.code.toByte(), 0xFF.toByte())
        val rawId = DocUri.netDocumentIdFor(place, raw) ?: fail("no id for a raw name")
        assertTrue(DocIds.decode(rawId).getOrThrow().rel.contentEquals(raw))
    }

    @Test
    fun aPlaceDocumentCannotLeaveItsPlace() {
        val place = NetPlaces.COMRADE
        publish(place)
        for (rel in listOf("../x", "a/../../etc/passwd", "/abs", "a\u0000b", ".", "..")) {
            assertNull("'$rel' must not map", DocUri.netDocumentIdFor(place, bytes(rel)))
        }
    }

    @Test
    fun aPlaceThatWasNotPublishedGetsNoId() {
        val place = NetPlaces.COMRADE
        // Nothing has been read from the store, so `net1` names no root: an id
        // we do not publish must not be handed out.
        assertNull(DocUri.netDocumentIdFor(place, ByteArray(0)))
        assertNull(DocUri.netDocumentIdFor(place.copy(id = 100), bytes("x")))
    }

    @Test
    fun twoPlacesOnOneServerAreToldApartByTheirStartFolder() {
        // Every SFTP place is provider-rooted at `/`, so the root alone cannot
        // say which place owns a folder.  The place whose start folder is a
        // prefix of the path wins; on an exact tie the store order does, so
        // adding a place never takes a folder another one already owned.
        val comrade = NetPlaces.COMRADE
        val srv = comrade.copy(id = 100, label = "media", relativePath = "/srv/media")
        val places = listOf(comrade, srv)
        assertEquals(
            NetPlaces.PLACE_COMRADE,
            DocUri.netPlaceContaining(places, bytes("/home/comrade/notes/x.txt"))!!.id,
        )
        assertEquals(100, DocUri.netPlaceContaining(places, bytes("/srv/media"))!!.id)
        assertEquals(100, DocUri.netPlaceContaining(places, bytes("/srv/media/film.mkv"))!!.id)
        // A name that merely starts with the same letters is not the folder.
        assertEquals(
            NetPlaces.PLACE_COMRADE,
            DocUri.netPlaceContaining(places, bytes("/srv/media-old/x"))!!.id,
        )
        // Neither start folder is a prefix: the first place in store order wins,
        // and the answer is stable whichever place was looked at first.
        assertEquals(
            NetPlaces.PLACE_COMRADE,
            DocUri.netPlaceContaining(places, bytes("/etc/passwd"))!!.id,
        )
        assertEquals(
            100,
            DocUri.netPlaceContaining(listOf(srv, comrade), bytes("/etc/passwd"))!!.id,
        )

        // A longer provider root still beats a start folder: an SMB share is a
        // root of its own, so its folder is not comrade's.
        val nas = Place(
            id = 101,
            label = "nas",
            proto = Proto.SMB,
            user = "alice",
            hosts = listOf("nas.lan"),
            port = 445,
            domain = null,
            relativePath = "DDRXT4",
            subtitle = "SMB",
        )
        assertEquals(101, DocUri.netPlaceContaining(listOf(comrade, nas), bytes("/DDRXT4/x"))!!.id)
        assertEquals(
            NetPlaces.PLACE_COMRADE,
            DocUri.netPlaceContaining(listOf(comrade, nas), bytes("/home/comrade"))!!.id,
        )
        // Nothing contains it: no place, never a guess at "some place".
        assertNull(DocUri.netPlaceContaining(listOf(nas), bytes("/")))
        assertNull(DocUri.netPlaceContaining(emptyList(), bytes("/home/comrade")))
        assertNull("a relative path is not a place path", DocUri.netPlaceContaining(listOf(srv), bytes("srv/media")))
    }

    // ------------------------------------------------------------ primary volume

    @Test
    fun thePrimaryVolumeIsRecognisedSegmentWise() {
        assertTrue(DocUri.isPrimary(bytes("/storage/emulated/0")))
        assertTrue(DocUri.isPrimary(bytes("/storage/emulated/0/x")))
        assertTrue(DocUri.isPrimary(bytes("/storage/emulated/0/Music/x.mp3")))
        assertFalse("a sibling name, not a child", DocUri.isPrimary(bytes("/storage/emulated/0x")))
        assertFalse("another volume", DocUri.isPrimary(bytes("/storage/emulated/1/x")))
        assertFalse(DocUri.isPrimary(bytes("/storage/emulated")))
        assertFalse(DocUri.isPrimary(bytes("/")))
        assertFalse(DocUri.isPrimary(bytes("/data/data/com.termux/files/home")))
        assertFalse("relative", DocUri.isPrimary(bytes("storage/emulated/0/x")))
    }

    // --------------------------------------------------------------- create

    @Test
    fun aCreateOnTheSharedVolumeKeepsTheStockProvider() {
        val place = DocUri.createPlace(Core.KIND_LOCAL, bytes("/storage/emulated/0/Download"))
        assertTrue(place!!.primaryVolume)
        // The document id is still ours, for the query the picker does after a
        // create; the URI itself is the stock one (see PickActivity).
        assertEquals(idLocal("/storage/emulated/0/Download"), place.documentId)
    }

    @Test
    fun aCreateOutsideItGoesThroughOurOwnProvider() {
        for (path in listOf(
            "/data/data/com.termux/files/home",
            "/data/data/com.termux/files/home/notes",
            "/data/local/tmp",
            "/",
            "/system",
        )) {
            val place = DocUri.createPlace(Core.KIND_ROOT, bytes(path))
            assertFalse("$path must not use the stock provider", place!!.primaryVolume)
            assertEquals(
                "our own document id for $path",
                DocUri.documentIdFor(Core.KIND_ROOT, bytes(path)),
                place.documentId,
            )
        }
    }

    @Test
    fun aCreateWhereWeHaveNoProviderIsRefused() {
        // A network place: its path is a remote string, which may look exactly
        // like a local one — the pane's kind is what must decide.
        assertNull(DocUri.createPlace(Core.KIND_NET, bytes("/data/local/tmp/x")))
        assertNull(DocUri.createPlace(Core.KIND_NET, bytes("/storage/emulated/0/x")))
        // A SAF host tree, a relative path and the pseudo-tree are not ours.
        assertNull(DocUri.createPlace(Core.KIND_HOST, bytes("/data/local/tmp/x")))
        assertNull(DocUri.createPlace(Core.KIND_LOCAL, bytes("relative/x")))
        assertNull(DocUri.createPlace(Core.KIND_LOCAL, bytes("/__host/7/x")))
    }
}
