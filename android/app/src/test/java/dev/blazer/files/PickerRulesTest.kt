package dev.blazer.files

import dev.blazer.files.logic.PathRules
import dev.blazer.files.logic.Place
import dev.blazer.files.logic.NetPlaces
import dev.blazer.files.logic.NetworkGate
import dev.blazer.files.logic.Proto
import dev.blazer.files.logic.ProviderTrust
import dev.blazer.files.provider.DocIds
import dev.blazer.files.provider.DocUri
import dev.blazer.files.provider.DocumentOps
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Review S2/S3/W6: the pure picker rules.
 *
 * `EXTRA_INITIAL_URI` is untrusted.  The old code took `Music/..` from the
 * provider verbatim, stored it as the current folder, and the block check only
 * looked at the first segment, so "Use this folder" granted the volume root.
 */
class PickerRulesTest {

    @Test
    fun canonicalizeRejectsDotSegments() {
        assertEquals("/storage/emulated/0/Music", PathRules.canonicalize("/storage/emulated/0/Music/"))
        assertEquals("/", PathRules.canonicalize("/"))
        assertNull(".. must be rejected", PathRules.canonicalize("/storage/emulated/0/Music/.."))
        assertEquals("a dot segment is collapsed", "/storage/emulated/0/Music", PathRules.canonicalize("/storage/emulated/0/./Music"))
        assertNull("relative paths are rejected", PathRules.canonicalize("storage/emulated/0"))
        assertNull(PathRules.canonicalize("/storage/emulated/0/a\u0000b"))
    }

    @Test
    fun canonicalizeBytesRejectsDotSegments() {
        assertEquals("/a/b", String(PathRules.canonicalizeBytes("/a/b/".toByteArray())!!))
        assertNull(PathRules.canonicalizeBytes("/a/../b".toByteArray()))
        assertEquals("/a/b", String(PathRules.canonicalizeBytes("/a/./b".toByteArray())!!))
        assertNull(PathRules.canonicalizeBytes("a/b".toByteArray()))
        // A name that is not valid UTF-8 survives unchanged.
        val raw = byteArrayOf('/'.code.toByte(), 'a'.code.toByte(), 0xFF.toByte())
        assertTrue(PathRules.canonicalizeBytes(raw)!!.contentEquals(raw))
    }

    @Test
    fun blockedTreesMatchStock() {
        // Blocked: the volume root, Download itself, Android itself, and the
        // Android data/obb/sandbox trees.
        assertTrue(PathRules.blockedTreeRelative(""))
        assertTrue(PathRules.blockedTreeRelative("Download"))
        assertTrue(PathRules.blockedTreeRelative("download"))
        assertTrue(PathRules.blockedTreeRelative("Android"))
        assertTrue(PathRules.blockedTreeRelative("Android/data"))
        assertTrue(PathRules.blockedTreeRelative("Android/obb/com.x"))
        assertTrue(PathRules.blockedTreeRelative("Android/sandbox"))
        // Allowed: ordinary sub-folders, including under Download (W6).
        assertFalse(PathRules.blockedTreeRelative("Download/Telegram"))
        assertFalse(PathRules.blockedTreeRelative("DCIM"))
        assertFalse(PathRules.blockedTreeRelative("Android/media"))
        assertFalse(PathRules.blockedTreeRelative("Documents/Android"))
    }

    @Test
    fun restrictedInitialPathsCoverTheScopedStorageTrees() {
        assertTrue(PathRules.restrictedInitialRelative("Android/data/com.x/files"))
        assertTrue(PathRules.restrictedInitialRelative("Android/obb"))
        assertTrue(PathRules.restrictedInitialRelative("android/sandbox"))
        assertFalse(PathRules.restrictedInitialRelative("Android/media"))
        assertFalse(PathRules.restrictedInitialRelative("Download/Android/data"))
    }

    @Test
    fun emptySegmentsAreCollapsedLikeTheCore() {
        // Review F11 / proof P12: "//" must not smuggle a blocked folder past
        // the rules.
        assertEquals("/storage/emulated/0/Download", PathRules.canonicalize("/storage/emulated/0//Download"))
        assertEquals("/storage/emulated/0/Android/data", PathRules.canonicalize("/storage/emulated/0/Android//data"))
        assertEquals("/storage/emulated/0", PathRules.canonicalize("/storage/emulated/0//"))
        for (path in arrayOf(
            "/storage/emulated/0//Download",
            "/storage/emulated/0/Android//data",
            "/storage/emulated/0//Android/data/com.x",
        )) {
            val rel = PathRules.primaryRelative(path)
            assertTrue("$path must be blocked", rel == null || PathRules.blockedTreeRelative(rel))
        }
        assertEquals(
            "Android/data/com.x",
            PathRules.primaryRelative("/storage/emulated/0/Android//data/com.x"),
        )
        assertTrue(PathRules.restrictedInitialRelative(PathRules.primaryRelative("/storage/emulated/0/Android//data")!!))
        // Bytes: "/a//b/" collapses too, and a non-UTF-8 name survives.
        assertEquals("/a/b", String(PathRules.canonicalizeBytes("/a//b/".toByteArray())!!))
    }

    @Test
    fun documentIdRelativeRejectsDotSegments() {
        assertTrue(PathRules.docIdRelativeOk(""))
        assertTrue(PathRules.docIdRelativeOk("Music/Album"))
        assertFalse("Music/..", PathRules.docIdRelativeOk("Music/.."))
        assertFalse("Music/../Download", PathRules.docIdRelativeOk("Music/../Download"))
        assertFalse("./Music", PathRules.docIdRelativeOk("./Music"))
        assertFalse(PathRules.docIdRelativeOk("a\u0000b"))
    }

    @Test
    fun primaryRelativeOnlyInsideTheSharedVolume() {
        assertEquals("", PathRules.primaryRelative("/storage/emulated/0"))
        assertEquals("DCIM/Camera", PathRules.primaryRelative("/storage/emulated/0/DCIM/Camera"))
        assertNull(PathRules.primaryRelative("/"))
        assertNull(PathRules.primaryRelative("/data/data/com.termux/files/home"))
        assertNull(PathRules.primaryRelative("/storage/emulated/0/../0/DCIM"))
    }

    @Test
    fun theAppDataDirIsNeverASource() {
        val data = "/data/user/0/com.android.documentsui"
        assertTrue(PathRules.isPrivateAppPath("/data/user/0/com.android.documentsui/x", data))
        assertTrue(PathRules.isPrivateAppPath("/data/user/0/com.android.documentsui", data))
        assertFalse(PathRules.isPrivateAppPath("/data/user/0/com.android.documentsui2/x", data))
        assertFalse(PathRules.isPrivateAppPath("/storage/emulated/0/DCIM", data))
    }

    /**
     * Review F1: `ApplicationInfo.dataDir` is `/data/user/0/<pkg>`, but the
     * pane's Apps row browses `/data/data/<pkg>` and the device-encrypted twin
     * is `/data/user_de/0/<pkg>`.  A guard that matched one spelling let the
     * picker hand out its own prefs (and the extracted root daemon) through
     * another — proven by the reviewer running the compiled classes:
     * `isPrivateAppPath("/data/data/com.android.documentsui/shared_prefs/x.xml",
     * "/data/user/0/com.android.documentsui")` was false, and `DocUri` then
     * mapped the path to a `root:` id.
     */
    @Test
    fun everySpellingOfTheAppDataDirIsRefused() {
        val data = "/data/user/0/com.android.documentsui"
        for (spelling in listOf(
            "/data/data/com.android.documentsui",
            "/data/user/0/com.android.documentsui",
            "/data/user_de/0/com.android.documentsui",
        )) {
            assertTrue(spelling, PathRules.isPrivateAppPath(spelling, data))
            assertTrue(
                "$spelling/shared_prefs/x.xml",
                PathRules.isPrivateAppPath("$spelling/shared_prefs/x.xml", data),
            )
        }
        // A different package is not ours, under any spelling.
        assertFalse(PathRules.isPrivateAppPath("/data/data/com.android.documentsui2/x", data))
        assertFalse(PathRules.isPrivateAppPath("/data/data/dev.blazer.files/x", data))
        assertFalse(PathRules.isPrivateAppPath("/data/user/0/dev.blazer.files/x", data))
        assertFalse(PathRules.isPrivateAppPath("/data/data/com.termux/files/home/x", data))
        assertFalse(PathRules.isPrivateAppPath("/data/local/tmp/x", data))
        // The dev flavor's own dir is guarded the same way.
        val dev = "/data/user/0/dev.blazer.files"
        assertTrue(PathRules.isPrivateAppPath("/data/data/dev.blazer.files/x", dev))
        assertTrue(PathRules.isPrivateAppPath("/data/user_de/0/dev.blazer.files/x", dev))
        assertFalse(PathRules.isPrivateAppPath("/data/data/dev.blazer.files2/x", dev))
        assertFalse(PathRules.isPrivateAppPath("/data/data/com.android.documentsui/x", dev))
    }

    @Test
    fun providerTrustGateRequiresManageDocumentsOnReadAndWrite() {
        val md = ProviderTrust.MANAGE_DOCUMENTS
        assertTrue(ProviderTrust.trusted(true, true, md, md))
        assertFalse("exported", ProviderTrust.trusted(false, true, md, md))
        assertFalse("grantUriPermissions", ProviderTrust.trusted(true, false, md, md))
        assertFalse("null read permission", ProviderTrust.trusted(true, true, null, null))
        assertFalse("a custom permission", ProviderTrust.trusted(true, true, "com.x.PERM", "com.x.PERM"))
        assertFalse("read only", ProviderTrust.trusted(true, true, md, null))
        assertFalse("write only", ProviderTrust.trusted(true, true, null, md))
    }

    // ------------------------------------------------------------------
    // network places in the picker (plan 2026-11-30-network-places, task 4)

    private fun bytes(s: String): ByteArray = s.toByteArray(Charsets.UTF_8)

    /** An SMB place: its provider root is `/<share>`, never the server root. */
    private fun smb(share: String, id: Int = 100): Place = Place(
        id = id,
        label = "nas",
        proto = Proto.SMB,
        user = "u",
        hosts = listOf("nas.lan"),
        port = 445,
        domain = null,
        relativePath = share,
        subtitle = "SMB",
    )

    /**
     * Publish the raw root rows of [places] — the id arithmetic these rules are
     * about — deliberately bypassing `NetworkGate.publishes`: the picker's
     * create/publication rules ask the gate themselves (they have their own
     * tests in `NetworkGateTest`), and a test of those rules must not depend on
     * which transports happen to be verified today.
     */
    private fun publish(vararg places: Place) {
        DocIds.setNetworkRoots(
            places.mapNotNull { place ->
                DocUri.netRootPathOf(place) ?: return@mapNotNull null
                DocIds.Root(
                    id = DocIds.netRootId(place.id),
                    title = place.label,
                    kind = DocIds.Kind.NETWORK,
                    path = place.providerRootPath(),
                )
            }
        )
    }

    @After
    fun clearNetworkRoots() {
        DocIds.resetNetworkRoots()
    }

    /**
     * A network location inside a place is a `net<id>:` document id, relative to
     * the place's *provider* root (`/` for SFTP), never to its start folder.
     */
    @Test
    fun aNetworkLocationInsideAPlaceMapsToItsPlaceId() {
        val place = NetPlaces.COMRADE
        publish(place)
        assertEquals(
            DocIds.encodeNet(place.id, bytes("home/comrade/notes/diary.txt")),
            DocUri.netDocumentIdAt(place, bytes("/home/comrade/notes/diary.txt")),
        )
        // The place root itself is the empty relative path.
        assertEquals("net1:", DocUri.netDocumentIdAt(place, bytes("/")))
        // Empty segments and a trailing slash are collapsed, like the codec.
        assertEquals(
            DocUri.netDocumentIdAt(place, bytes("/home/comrade/x")),
            DocUri.netDocumentIdAt(place, bytes("//home//comrade/x/")),
        )
        // Raw bytes survive: no String round-trip on the way in.
        val raw = byteArrayOf('/'.code.toByte(), 'a'.code.toByte(), 0xFF.toByte())
        val id = DocUri.netDocumentIdAt(place, raw) ?: throw AssertionError("no id for a raw path")
        assertTrue(DocIds.decode(id).getOrThrow().rel.contentEquals(byteArrayOf('a'.code.toByte(), 0xFF.toByte())))
    }

    /**
     * Above a place's provider root there is no document: an SMB place is rooted
     * at its share, so `/` and a sibling share are refused (spec: "picks above a
     * place's root are refused").
     */
    @Test
    fun aNetworkLocationAboveThePlaceRootIsRefused() {
        val place = smb("ddrxt4/media")
        publish(place)
        assertEquals("net100:", DocUri.netDocumentIdAt(place, bytes("/ddrxt4")))
        assertEquals(
            DocIds.encodeNet(place.id, bytes("media/x")),
            DocUri.netDocumentIdAt(place, bytes("/ddrxt4/media/x")),
        )
        // Above the share: the server root, a sibling share, a dot-dot escape.
        assertNull(DocUri.netDocumentIdAt(place, bytes("/")))
        assertNull("a sibling share is not below it", DocUri.netDocumentIdAt(place, bytes("/ddrxt42/x")))
        assertNull(DocUri.netDocumentIdAt(place, bytes("/ddrxt4/../etc/passwd")))
        assertNull(DocUri.netDocumentIdAt(place, bytes("/ddrxt4//..")))
        // A relative path and a NUL are not locations.
        assertNull(DocUri.netDocumentIdAt(place, bytes("ddrxt4/x")))
        assertNull(DocUri.netDocumentIdAt(place, bytes("/ddrxt4/a\u0000b")))
    }

    @Test
    fun aPlaceTreeIdIsTheSameIdAndIsRefusedAboveTheRoot() {
        // `treeBlockedFor` in PickActivity is null only when this answers:
        // the tree half is the document half, so one rule covers both results.
        val place = smb("ddrxt4")
        publish(place)
        assertEquals(
            DocUri.netDocumentIdAt(place, bytes("/ddrxt4/media")),
            DocUri.netTreeDocumentIdAt(place, bytes("/ddrxt4/media")),
        )
        assertNull(DocUri.netTreeDocumentIdAt(place, bytes("/")))
    }

    /** The phase-2b F2 bug in network form: a remote path must never be local. */
    @Test
    fun aNetworkLocationNeverBecomesALocalUri() {
        val place = NetPlaces.COMRADE
        publish(place)
        val path = bytes("/home/comrade/x")
        val id = DocUri.netDocumentIdAt(place, path) ?: throw AssertionError("no id for a place document")
        assertTrue("the id names the place: $id", id.startsWith("net${place.id}:"))
        assertNull("a place document has no local path", DocUri.pathOf(id))
        // The same text as a *local* path is a different root: `root:` covers
        // `/`, and handing that out would read the phone's `/home/comrade/x`.
        assertEquals("root:", DocUri.documentIdFor(Core.KIND_LOCAL, bytes("/"))!!)
        assertTrue(
            "the local mapping of the same text is a root: id",
            DocUri.documentIdFor(Core.KIND_LOCAL, path)!!.startsWith("root:"),
        )
        // Create, likewise, has no local provider for a place.
        assertNull(DocUri.createPlace(Core.KIND_NET, path))
        // And a place the provider does not publish has no id at all.
        DocIds.resetNetworkRoots()
        assertNull(DocUri.netDocumentIdAt(place, path))
    }

    /**
     * The picker now shows places: the rows it publishes are the provider's own
     * (`net<id>`, label, remote root), and only a place whose transport passed a
     * **read** round-trip is offered at all (final review, Important 2).
     *
     * Stated as the rule — published *iff* the transport's read answer **and** a
     * provider root exists — so it holds whichever transports are verified.  The
     * both-ways half asks the gate's seam with an explicit answer instead of
     * hardcoding a transport as unread.
     */
    @Test
    fun onlyAReadVerifiedPlaceWithAProviderRootIsPublishedAndSupported() {
        val sfp = NetPlaces.COMRADE
        val nas = smb("ddrxt4/media")
        // An SMB place with no share has no provider root: the server root
        // cannot be listed, so it must not be offered (and no id is built).
        val broken = smb("", id = 101)
        val places = listOf(sfp, nas, broken)

        val published = places.filter { DocUri.netRootRow(it) != null }
        for (place in places) {
            assertEquals(
                "${place.label}: a row iff read-verified and rooted",
                NetworkGate.readVerified(place.proto) && DocUri.netRootPathOf(place) != null,
                DocUri.netRootRow(place) != null,
            )
        }
        assertEquals(published.map { DocIds.netRootId(it.id) }, DocUri.netRootRows(places).map { it.id })
        assertEquals(published.map { it.id }.toSet(), DocUri.supportedPlaceIds(places))

        // The row of a published place names the provider root.
        val row = DocUri.netRootRow(sfp) ?: throw AssertionError("comrade is published")
        assertEquals("comrade", row.title)
        assertEquals(DocIds.Kind.NETWORK, row.kind)
        assertEquals("/", row.path)

        // Both directions for one place, through the gate's seam: unread is
        // unpublished even when writable, read is published even when not
        // writable, and a rootless place is never published.
        val unread = NetworkGate.answersFor(Proto.SMB, readVerified = false, writeVerified = true)
        assertNull("write alone publishes nothing", DocUri.netRootRow(nas, unread))
        val read = NetworkGate.answersFor(Proto.SMB, readVerified = true, writeVerified = false)
        assertNotNull("a read-verified place is published", DocUri.netRootRow(nas, read))
        assertNull("no row for a place without a provider root", DocUri.netRootRow(broken, read))

        // A duplicate id must not become two rows for one place.
        assertEquals(1, DocUri.netRootRows(listOf(sfp, sfp.copy(label = "again"))).size)
    }

    /**
     * A create is offered only where the transport passed its provider **write**
     * round-trip *and* the place is published (task 6): the picker must refuse a
     * create that would fail on save, and it must do so per place, not per kind.
     */
    @Test
    fun createInAPlaceIsOfferedOnlyWhenItsTransportPassed() {
        val sftp = NetPlaces.COMRADE
        val nas = smb("ddrxt4")
        publish(sftp, nas)
        for (place in listOf(sftp, nas)) {
            assertEquals("${place.label}: create iff writable", NetworkGate.allows(place), DocUri.netCreateAllowed(place))
        }

        // Both answers, through the seam, and publication checked first.
        assertTrue(DocUri.netCreateAllowed(nas, NetworkGate.answersFor(Proto.SMB, true, true)))
        assertFalse("published but read-only", DocUri.netCreateAllowed(nas, NetworkGate.answersFor(Proto.SMB, true, false)))
        assertFalse("writable but unpublished", DocUri.netCreateAllowed(nas, NetworkGate.answersFor(Proto.SMB, false, true)))

        // A place the provider does not publish never offers create.
        assertFalse("a place without a root row", DocUri.netCreateAllowed(smb("", id = 201)))
        assertFalse("a place whose root the provider did not register", DocUri.netCreateAllowed(smb("ddrxt4", id = 200)))
    }

    /**
     * `EXTRA_INITIAL_URI` with a `net<id>:` docId: the picker needs the folder
     * as a remote path inside the place, and the place itself.
     */
    @Test
    fun aPlaceDocumentIdOpensAtItsRemoteFolder() {
        val place = NetPlaces.COMRADE
        publish(place)
        val doc = DocIds.decode(DocIds.encodeNet(place.id, bytes("home/comrade"))).getOrThrow()
        assertEquals(
            "/home/comrade",
            String(DocUri.netPathOf(place, doc.rel) ?: throw AssertionError("no path"), Charsets.UTF_8),
        )
        assertEquals("/", String(DocUri.netPathOf(place, ByteArray(0))!!, Charsets.UTF_8))
        // A relative part that would step out of the place is refused, so an
        // initial URI can never navigate above the root.
        assertNull(DocUri.netPathOf(place, bytes("/abs")))
        assertNull("a place without a provider root has no path", DocUri.netPathOf(smb(""), ByteArray(0)))
    }

    /**
     * The pane names a place for a path only while that path is inside the
     * place's **provider root** — the rule the question "is this folder in
     * comrade?" must use.  A place's start folder is not a prefix (SMB's is
     * share-relative), and guessing a place hands out a valid id for the wrong
     * server's file.
     */
    @Test
    fun aPathAboveTheProviderRootIsNotInThePlace() {
        val sfp = NetPlaces.COMRADE
        // SFTP is rooted at `/`: every absolute path is inside it.
        assertTrue(DocUri.netContains(sfp, bytes("/")))
        assertTrue(DocUri.netContains(sfp, bytes("/home")))
        assertTrue(DocUri.netContains(sfp, bytes("/home/comrade/x")))
        // ... but only absolute, canonical paths.
        assertFalse(DocUri.netContains(sfp, bytes("home/comrade")))
        assertFalse(DocUri.netContains(sfp, bytes("/home/../etc")))

        val nas = smb("ddrxt4")
        assertTrue(DocUri.netContains(nas, bytes("/ddrxt4")))
        assertTrue(DocUri.netContains(nas, bytes("/ddrxt4/media/x")))
        assertFalse("the server root is not the share", DocUri.netContains(nas, bytes("/")))
        assertFalse("a sibling share", DocUri.netContains(nas, bytes("/ddrxt42")))
        assertFalse(DocUri.netContains(nas, bytes("/ddrxt42/x")))
        // A place with no provider root contains nothing.
        assertFalse(DocUri.netContains(smb(""), bytes("/")))
    }

    /**
     * The picker's New button (§fix round 1): a folder and a file are one rule,
     * and it is the transport gate's root flag — the folder dialog used to
     * bypass the create gate and `mkdir` on the server.
     *
     * Scope: the **picker** asks this.  The browser's New folder submits its own
     * job and may write to a place, exactly as before this branch.
     */
    @Test
    fun aNewEntryIsOfferedOnlyWhereTheRootAdvertisesCreate() {
        val sftp = NetPlaces.COMRADE
        val nas = smb("ddrxt4")
        publish(sftp, nas)
        // A folder and a file are one rule: the root flag's arithmetic for that
        // place, from the gate's answer — never a picker-local choice, and the
        // same answer the provider's `queryRoots` publishes.
        for (place in listOf(sftp, nas)) {
            assertEquals(
                "${place.label}: the New button follows the root flag",
                DocumentOps.rootSupportsCreate(
                    DocumentOps.rootFlags(DocIds.Kind.NETWORK, netWrites = NetworkGate.allows(place))
                ),
                DocUri.netCreateAllowed(place),
            )
        }
        // The arithmetic itself, both ways.
        assertFalse(DocumentOps.rootSupportsCreate(0))
        assertFalse(DocumentOps.rootSupportsCreate(DocumentOps.ROOT_FLAG_LOCAL_ONLY))
        assertTrue(DocumentOps.rootSupportsCreate(DocumentOps.ROOT_FLAG_SUPPORTS_CREATE))
        assertTrue(
            DocumentOps.rootSupportsCreate(
                DocumentOps.ROOT_FLAG_LOCAL_ONLY or DocumentOps.ROOT_FLAG_SUPPORTS_CREATE
            )
        )
        // A local root still advertises create: the guard is a place rule only.
        assertTrue(DocumentOps.rootSupportsCreate(DocumentOps.rootFlags(DocIds.Kind.LOCAL)))
    }
}
