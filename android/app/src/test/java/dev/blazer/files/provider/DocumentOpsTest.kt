package dev.blazer.files.provider

import android.provider.DocumentsContract.Document
import android.provider.DocumentsContract.Root
import dev.blazer.files.logic.NetPlaces
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.Place
import dev.blazer.files.logic.Proto
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The rules of the provider's create / delete / rename / move operations (task
 * 3c), as plain Kotlin.
 *
 * The Rust half of the contract is pinned by
 * `android/rust-jni/tests/fs_op.rs` (it calls the exported C ABI directly); this
 * class pins the *provider-side* rules — the bridge numbers, the name rules, the
 * path arithmetic a rename/move preserves, and the capability flags, so no flag
 * promises an operation the provider would refuse.
 */
class DocumentOpsTest {

    // ------------------------------------------------------------------ names

    @Test
    fun aNameIsOnePathSegmentOrNothing() {
        for (bad in listOf("", ".", "..", "a/b", "/a", "a/", "a\u0000b", "\u0000")) {
            assertNotNull("'$bad' must be refused", DocumentOps.nameProblem(bad))
        }
        for (good in listOf(
            "a",
            "report.pdf",
            "..hidden",
            "a..b",
            ".hidden",
            "a b",
            "a\\b",
            "..a",
            "a.",
            "ünïcode.txt",
            "0123456789",
        )) {
            assertNull("'$good' is a legal name: ${DocumentOps.nameProblem(good)}", DocumentOps.nameProblem(good))
        }
    }

    // ---------------------------------------------------------------- rel paths

    @Test
    fun theParentOfARelativePathIsItsFolderNotItsBytes() {
        assertNull("the root has no parent", DocumentOps.parentRelOf(ByteArray(0)))
        assertArrayEquals(ByteArray(0), DocumentOps.parentRelOf(bytes("a.txt")))
        assertArrayEquals(bytes("dir"), DocumentOps.parentRelOf(bytes("dir/a.txt")))
        assertArrayEquals(bytes("a/b"), DocumentOps.parentRelOf(bytes("a/b/c.txt")))
        // A name that merely *contains* a dot is not a segment boundary.
        assertArrayEquals(bytes("a.b"), DocumentOps.parentRelOf(bytes("a.b/c")))
    }

    @Test
    fun theLastSegmentIsTheNameAndNeverTheFolder() {
        assertArrayEquals(ByteArray(0), DocumentOps.lastSegmentOf(ByteArray(0)))
        assertArrayEquals(bytes("c.txt"), DocumentOps.lastSegmentOf(bytes("a/b/c.txt")))
        assertArrayEquals(bytes("c.txt"), DocumentOps.lastSegmentOf(bytes("c.txt")))
        assertArrayEquals(bytes("b"), DocumentOps.lastSegmentOf(bytes("a/b")))
    }

    @Test
    fun aChildRelIsTheFolderAndOneName() {
        assertArrayEquals(bytes("x"), DocumentOps.childRelOf(ByteArray(0), bytes("x")))
        assertArrayEquals(bytes("a/b"), DocumentOps.childRelOf(bytes("a"), bytes("b")))
        assertArrayEquals(bytes("a/b/c"), DocumentOps.childRelOf(bytes("a/b"), bytes("c")))
    }

    // ----------------------------------------------------------------- rename

    @Test
    fun aRenameKeepsTheFolderAndOnlyChangesTheName() {
        val source = doc("termux:ZGlyL29sZC50eHQ") // dir/old.txt
        val renamed = DocumentOps.withName(source, "new name.txt")
        assertNotNull(renamed)
        assertEquals("termux", renamed!!.rootId)
        assertArrayEquals(bytes("dir/new name.txt"), renamed.rel)
        assertNull("no package on a path root", renamed.pkg)
        // The id it returns is one the provider would hand out: the codec
        // accepts it and re-encodes to the same string.
        assertEquals("termux:ZGlyL25ldyBuYW1lLnR4dA", DocIds.encode(renamed))
    }

    @Test
    fun aRenameOfTheRootOrToABadNameIsRefused() {
        val root = doc("termux:")
        assertNull("a root has no parent to keep", DocumentOps.withName(root, "x"))
        val file = doc("termux:eA") // x
        assertNull(DocumentOps.withName(file, "a/b"))
        assertNull(DocumentOps.withName(file, ".."))
        assertNull(DocumentOps.withName(file, ""))
    }

    @Test
    fun aRenameInsideAPackageKeepsThePackage() {
        val source = doc("apps:Y29tLnRlcm11eA:ZGlyL29sZA") // apps:com.termux, dir/old
        val renamed = DocumentOps.withName(source, "new")
        assertNotNull(renamed)
        assertEquals("apps", renamed!!.rootId)
        assertEquals("com.termux", renamed.pkg)
        assertArrayEquals(bytes("dir/new"), renamed.rel)
        assertEquals("apps:Y29tLnRlcm11eA:ZGlyL25ldw", DocIds.encode(renamed))
    }

    // -------------------------------------------------------------- op mapping

    @Test
    fun theBridgeNumbersAreTheContract() {
        // `blazer_fs_core::abi::FS_OP_*` / `fsop.rs`, pinned by fs_op.rs on the
        // other side of the bridge.  Renumbering either side alone would make a
        // "new folder" delete something, so both ends state the numbers.
        assertEquals(1, DocumentOps.FS_OP_MKDIR)
        assertEquals(2, DocumentOps.FS_OP_CREATE_FILE)
        assertEquals(3, DocumentOps.FS_OP_REMOVE)
        assertEquals(4, DocumentOps.FS_OP_RENAME)
        // FsErrorKind codes the provider branches on (see fs-types/src/error.rs).
        assertEquals(2, DocumentOps.CORE_EXISTS)
        assertEquals(5, DocumentOps.CORE_NOT_EMPTY)
        assertEquals(8, DocumentOps.CORE_CROSS_DEVICE)
        // NotSupported: what the core answers for every create/delete/rename on
        // a network place before it resolves a backend (fsop.rs check_backend).
        assertEquals(12, DocumentOps.CORE_NOT_SUPPORTED)
    }

    @Test
    fun aDirectoryMimeTypeCreatesAFolderAndAnythingElseAFile() {
        assertEquals(DocumentOps.FS_OP_MKDIR, DocumentOps.createOp(directory = true))
        assertEquals(DocumentOps.FS_OP_CREATE_FILE, DocumentOps.createOp(directory = false))
    }

    // ------------------------------------------------------------------ flags

    @Test
    fun everyCapabilityBitIsThePlatformsBit() {
        // Anchored on `DocumentsContract.Document.FLAG_*` / `Root.FLAG_*`, not on
        // restated numbers: a `static final int` is inlined at compile time, so
        // the host test reads the SDK's own value, and a shift in our literals
        // fails here on the next build.  This is the check that was missing when
        // write/rename/move were 0x200/0x2/0x40 (VIRTUAL_DOCUMENT/WRITE/RENAME):
        // our rows claimed to be virtual documents and never offered rename.
        assertEquals(Document.FLAG_SUPPORTS_WRITE, DocumentOps.FLAG_SUPPORTS_WRITE)
        assertEquals(Document.FLAG_SUPPORTS_DELETE, DocumentOps.FLAG_SUPPORTS_DELETE)
        assertEquals(Document.FLAG_SUPPORTS_RENAME, DocumentOps.FLAG_SUPPORTS_RENAME)
        assertEquals(Document.FLAG_DIR_SUPPORTS_CREATE, DocumentOps.FLAG_DIR_SUPPORTS_CREATE)
        assertEquals(Document.FLAG_SUPPORTS_MOVE, DocumentOps.FLAG_SUPPORTS_MOVE_NOT_ADVERTISED)
        assertEquals(Document.FLAG_VIRTUAL_DOCUMENT, DocumentOps.FLAG_VIRTUAL_DOCUMENT_NEVER_SET)
        assertEquals(Root.FLAG_SUPPORTS_CREATE, DocumentOps.ROOT_FLAG_SUPPORTS_CREATE)
        assertEquals(Root.FLAG_LOCAL_ONLY, DocumentOps.ROOT_FLAG_LOCAL_ONLY)
        // And the platform's numbers as the phone has them (compileSdk 36), so a
        // build whose framework jar disagrees with the device is visible too.
        assertEquals(2, Document.FLAG_SUPPORTS_WRITE)
        assertEquals(4, Document.FLAG_SUPPORTS_DELETE)
        assertEquals(64, Document.FLAG_SUPPORTS_RENAME)
        assertEquals(8, Document.FLAG_DIR_SUPPORTS_CREATE)
        assertEquals(256, Document.FLAG_SUPPORTS_MOVE)
        assertEquals(512, Document.FLAG_VIRTUAL_DOCUMENT)
        assertEquals(1, Root.FLAG_SUPPORTS_CREATE)
        assertEquals(2, Root.FLAG_LOCAL_ONLY)
    }

    @Test
    fun aFileAdvertisesEveryOperationTheProviderImplements() {
        val file = DocumentOps.documentFlags(
            kind = DocIds.Kind.LOCAL,
            isDirectory = false,
            isRoot = false,
            canCreate = true,
        )
        assertEquals(
            Document.FLAG_SUPPORTS_WRITE or Document.FLAG_SUPPORTS_DELETE or
                Document.FLAG_SUPPORTS_RENAME,
            file,
        )
        // A file is not a create target, whatever canCreate says, and it is not
        // a virtual document (a typed open on one throws).
        assertTrue(
            "a file never gets the directory flag",
            file and Document.FLAG_DIR_SUPPORTS_CREATE == 0,
        )
        assertTrue(
            "a real file is not a virtual document",
            file and Document.FLAG_VIRTUAL_DOCUMENT == 0,
        )
    }

    @Test
    fun aDirectoryAdvertisesCreateOnlyWhereCreateIsImplemented() {
        val withCreate = DocumentOps.documentFlags(
            kind = DocIds.Kind.SYSTEM_ROOT,
            isDirectory = true,
            isRoot = false,
            canCreate = true,
        )
        assertEquals(
            Document.FLAG_DIR_SUPPORTS_CREATE or Document.FLAG_SUPPORTS_DELETE or
                Document.FLAG_SUPPORTS_RENAME,
            withCreate,
        )
        val withoutCreate = DocumentOps.documentFlags(
            kind = DocIds.Kind.SYNTHETIC,
            isDirectory = true,
            isRoot = false,
            canCreate = false,
        )
        assertEquals(
            "a folder that cannot take children promises no create",
            Document.FLAG_SUPPORTS_DELETE or Document.FLAG_SUPPORTS_RENAME,
            withoutCreate,
        )
        assertTrue(withoutCreate and Document.FLAG_DIR_SUPPORTS_CREATE == 0)
        assertTrue(
            "a directory is not a writable file",
            withCreate and Document.FLAG_SUPPORTS_WRITE == 0,
        )
    }

    @Test
    fun noRowAdvertisesMoveOrClaimsToBeVirtual() {
        // Fix round 1 of 3c: `moveDocument` works only *inside* one root, and a
        // cross-root move is a copy plus a delete that does not exist yet.  A
        // flag cannot express "same root only", so the bit is never set for any
        // row — DocumentsUI must not offer a "Move to" that fails on use.
        //
        // Fix round 1 of task 6 adds the second promise a row must never make:
        // `FLAG_VIRTUAL_DOCUMENT`.  Every row here names a real file or folder.
        for (kind in DocIds.Kind.values()) {
            for (isDirectory in listOf(false, true)) {
                for (isRoot in listOf(false, true)) {
                    for (canCreate in listOf(false, true)) {
                        for (netWrites in listOf(false, true)) {
                            val flags = DocumentOps.documentFlags(
                                kind,
                                isDirectory,
                                isRoot,
                                canCreate,
                                netWrites = netWrites,
                            )
                            val where = "$kind dir=$isDirectory root=$isRoot " +
                                "create=$canCreate net=$netWrites"
                            assertEquals(
                                "$where: no MOVE",
                                0,
                                flags and Document.FLAG_SUPPORTS_MOVE,
                            )
                            assertEquals(
                                "$where: not virtual",
                                0,
                                flags and Document.FLAG_VIRTUAL_DOCUMENT,
                            )
                        }
                    }
                }
            }
        }
    }

    @Test
    fun aRootDocumentIsNeverDeletedRenamedOrMoved() {
        // Every published root: the row is a folder you can create in, and
        // nothing else.  Deleting `termux:` would delete Termux home, and
        // deleting `net1:` would ask the server to remove its own root.
        for (kind in DocIds.Kind.values()) {
            if (kind == DocIds.Kind.SYNTHETIC) continue // `apps:` cannot create
            val flags = DocumentOps.documentFlags(
                kind = kind,
                isDirectory = true,
                isRoot = true,
                canCreate = true,
                netWrites = kind == DocIds.Kind.NETWORK,
            )
            assertEquals("$kind root", DocumentOps.FLAG_DIR_SUPPORTS_CREATE, flags)
        }
    }

    @Test
    fun aNetworkDocumentAdvertisesNothingUntilItsTransportWasVerified() {
        // An unverified transport writes nowhere: the flag would be a promise
        // broken on use.  The default is the closed answer, whatever the
        // allowlists contain.
        for (isDir in listOf(false, true)) {
            for (isRoot in listOf(false, true)) {
                assertEquals(
                    "dir=$isDir root=$isRoot",
                    0,
                    DocumentOps.documentFlags(DocIds.Kind.NETWORK, isDir, isRoot, canCreate = true),
                )
            }
        }
    }

    @Test
    fun aVerifiedPlaceAdvertisesExactlyWhatTheProviderImplements() {
        // Task 6: an SFTP place that passed its round-trip serves write, create,
        // delete and rename, so its rows say so — the same words as a path root.
        val file = DocumentOps.documentFlags(
            kind = DocIds.Kind.NETWORK,
            isDirectory = false,
            isRoot = false,
            canCreate = false,
            netWrites = true,
        )
        assertEquals(
            DocumentOps.FLAG_SUPPORTS_WRITE or DocumentOps.FLAG_SUPPORTS_DELETE or
                DocumentOps.FLAG_SUPPORTS_RENAME,
            file,
        )
        val dir = DocumentOps.documentFlags(
            kind = DocIds.Kind.NETWORK,
            isDirectory = true,
            isRoot = false,
            canCreate = true,
            netWrites = true,
        )
        assertEquals(
            DocumentOps.FLAG_DIR_SUPPORTS_CREATE or DocumentOps.FLAG_SUPPORTS_DELETE or
                DocumentOps.FLAG_SUPPORTS_RENAME,
            dir,
        )
        // The place's own root document is never deleted or renamed (that would
        // ask the server to remove the folder the root stands for), exactly as
        // for a path root.
        assertEquals(
            DocumentOps.FLAG_DIR_SUPPORTS_CREATE,
            DocumentOps.documentFlags(
                kind = DocIds.Kind.NETWORK,
                isDirectory = true,
                isRoot = true,
                canCreate = true,
                netWrites = true,
            ),
        )
        // Never `FLAG_SUPPORTS_MOVE`: a cross-root move is still refused.
        assertEquals(0, file and DocumentOps.FLAG_SUPPORTS_MOVE_NOT_ADVERTISED)
    }

    @Test
    fun onlyAPathBackedDirectoryTakesChildren() {
        assertTrue(DocumentOps.canCreateIn(DocIds.Kind.LOCAL, hasPath = true))
        assertTrue(DocumentOps.canCreateIn(DocIds.Kind.SYSTEM_ROOT, hasPath = true))
        assertTrue("a package folder is a real directory", DocumentOps.canCreateIn(DocIds.Kind.SYNTHETIC, hasPath = true))
        // `apps:` itself lists packages; it is not a folder to create in.
        assertFalse(DocumentOps.canCreateIn(DocIds.Kind.SYNTHETIC, hasPath = false))
        // A place takes children only when its transport passed its round-trip.
        assertFalse(DocumentOps.canCreateIn(DocIds.Kind.NETWORK, hasPath = true))
        assertTrue(DocumentOps.canCreateIn(DocIds.Kind.NETWORK, hasPath = true, netWrites = true))
    }

    @Test
    fun aRootRowKeepsLocalOnlyAndAdvertisesCreate() {
        // Anchored on the framework constants (see everyCapabilityBitIsThePlatformsBit
        // for the numeric cross-check): `DocumentsContract.Root` numbers its
        // flags from 1<<0, unlike `Document`'s 1<<1 up.  The previous pair here
        // (4, 8) are Root.FLAG_SUPPORTS_RECENTS and Root.FLAG_SUPPORTS_SEARCH,
        // operations this provider does not implement, so every root advertised
        // two things it cannot serve and no create at all.
        assertEquals(Root.FLAG_SUPPORTS_CREATE, DocumentOps.ROOT_FLAG_SUPPORTS_CREATE)
        assertEquals(Root.FLAG_LOCAL_ONLY, DocumentOps.ROOT_FLAG_LOCAL_ONLY)
        for (kind in listOf(DocIds.Kind.LOCAL, DocIds.Kind.SYSTEM_ROOT)) {
            assertEquals(
                "$kind root",
                DocumentOps.ROOT_FLAG_LOCAL_ONLY or DocumentOps.ROOT_FLAG_SUPPORTS_CREATE,
                DocumentOps.rootFlags(kind),
            )
        }
        // Review 3c F3: `apps:` lists packages and create there always fails
        // ("not a folder"), so it must not offer New file/New folder.  Same
        // rule as canCreateIn one row up.
        assertEquals(
            "the apps root is local-only, without create",
            DocumentOps.ROOT_FLAG_LOCAL_ONLY,
            DocumentOps.rootFlags(DocIds.Kind.SYNTHETIC),
        )
        assertTrue(
            "no create bit for apps:",
            DocumentOps.rootFlags(DocIds.Kind.SYNTHETIC) and
                DocumentOps.ROOT_FLAG_SUPPORTS_CREATE == 0,
        )
        // A place is published, and it is not local: its documents are on
        // another machine.  With no transport verified it promises no write
        // either; with one verified it advertises create inside the root.
        assertEquals(
            "an unverified network root claims nothing",
            0,
            DocumentOps.rootFlags(DocIds.Kind.NETWORK),
        )
        assertEquals(
            "a verified network root offers create (and still not LOCAL_ONLY)",
            DocumentOps.ROOT_FLAG_SUPPORTS_CREATE,
            DocumentOps.rootFlags(DocIds.Kind.NETWORK, netWrites = true),
        )
        assertTrue(
            "no LOCAL_ONLY for a place",
            DocumentOps.rootFlags(DocIds.Kind.NETWORK, netWrites = true) and
                DocumentOps.ROOT_FLAG_LOCAL_ONLY == 0,
        )
        assertTrue(
            "no create bit for an unverified place",
            DocumentOps.rootFlags(DocIds.Kind.NETWORK) and
                DocumentOps.ROOT_FLAG_SUPPORTS_CREATE == 0,
        )
    }

    @Test
    fun aRenameToTheSameNameIsNotARename() {
        // Review 3c F4: DocumentsUI sends the unchanged name when OK is pressed
        // without editing.  The provider returns the document unchanged; this
        // rule decides it, so a host test pins it.
        val file = doc("termux:ZGlyL29sZC50eHQ") // dir/old.txt
        assertTrue(DocumentOps.isSameName(file, "old.txt"))
        // A case change is a real rename, not "the same name": whether the
        // filesystem allows it is the providers' business, not this rule's.
        assertFalse(DocumentOps.isSameName(file, "OLD.TXT"))
        assertFalse(DocumentOps.isSameName(file, "old.txt "))
        assertFalse(DocumentOps.isSameName(file, "old"))
        // The relative path as a whole is not a name.
        assertFalse(DocumentOps.isSameName(file, "dir/old.txt"))
    }

    @Test
    fun aSameNameCheckComparesBytesNotTheDisplayText() {
        // A segment whose bytes are not valid UTF-8 displays with U+FFFD, and no
        // Kotlin String encodes back to those bytes.  Because the rule compares
        // raw bytes, the lossy display text is never "the same name", so a
        // rename of such a document stays a real rename instead of a silent
        // no-op on a look-alike file.
        val raw = byteArrayOf('a'.code.toByte(), 0xFF.toByte())
        val doc = doc(DocIds.encodePath("tmp", raw))
        val lossy = String(raw, Charsets.UTF_8) // "a\uFFFD"
        assertFalse(DocumentOps.isSameName(doc, lossy))
        // Nor does the ISO-8859-1 spelling re-encode to those bytes.
        assertFalse(DocumentOps.isSameName(doc, String(raw, Charsets.ISO_8859_1)))
    }

    // ---------------------------------------------------------- network places

    /** The places as the provider registers them: one `net<id>` root each. */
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

    @Test
    fun aPlaceDocumentIsRelativeToThePlacesOwnRoot() {
        // An SFTP place reaches the whole server: its root is `/`.
        val sftp = NetPlaces.COMRADE
        publish(sftp)
        val doc = DocIds.decode(DocIds.encodeNet(sftp.id, bytes("notes/a.txt")))
            .getOrElse { throw AssertionError("bad net id", it) }
        assertArrayEquals(
            "tag 3 location: the place's spec and its root + rel",
            PathBytes.netLocationOf(sftp.spec(), PathBytes.of("/notes/a.txt")),
            DocumentOps.netLocationOf(sftp, doc.rel),
        )
        // The root document is the place root itself.
        val root = DocIds.decode(DocIds.encodeNet(sftp.id, ByteArray(0))).getOrThrow()
        assertArrayEquals(
            PathBytes.netLocationOf(sftp.spec(), PathBytes.of("/")),
            DocumentOps.netLocationOf(sftp, root.rel),
        )

        // An SMB place cannot list a server root, so its root is the share:
        // `share/notes` is the pane's start folder, `notes/a.txt` is relative
        // to `/share`.
        val smb = Place(
            id = 100,
            label = "nas",
            proto = Proto.SMB,
            user = "blazer",
            hosts = listOf("nas.local"),
            port = 445,
            domain = "WORKGROUP",
            relativePath = "share/notes",
            subtitle = "SMB",
        )
        publish(sftp, smb)
        assertArrayEquals(
            PathBytes.netLocationOf(smb.spec(), PathBytes.of("/share/notes/a.txt")),
            DocumentOps.netLocationOf(smb, bytes("notes/a.txt")),
        )
        assertArrayEquals(
            PathBytes.netLocationOf(smb.spec(), PathBytes.of("/share")),
            DocumentOps.netLocationOf(smb, ByteArray(0)),
        )
        // A raw name is never re-encoded through a String on the way.
        val raw = byteArrayOf('a'.code.toByte(), 0xFF.toByte())
        val expected = PathBytes.netLocationOf(smb.spec(), PathBytes.of("/share")) +
            '/'.code.toByte() + raw
        assertArrayEquals(expected, DocumentOps.netLocationOf(smb, raw))
    }

    @Test
    fun aNetworkRootDocumentIsNeverDeletedRenamedOrMoved() {
        publish(NetPlaces.COMRADE)
        val root = DocIds.decode(DocIds.encodeNet(NetPlaces.PLACE_COMRADE, ByteArray(0))).getOrThrow()
        // Deleting `net1:` would ask the server to remove its own root.
        assertNotNull(DocumentOps.rootProblem(root, "deleted"))
        assertTrue(DocumentOps.rootProblem(root, "renamed")!!.contains("renamed"))
        assertNotNull(DocumentOps.rootProblem(DocIds.decode("termux:").getOrThrow(), "deleted"))
        // A document inside the place is not a root.
        val child = DocIds.decode(DocIds.encodeNet(NetPlaces.PLACE_COMRADE, bytes("x"))).getOrThrow()
        assertNull(DocumentOps.rootProblem(child, "deleted"))
    }

    @Test
    fun aRenameOfAPlaceDocumentKeepsThePlace() {
        publish(NetPlaces.COMRADE)
        val source = DocIds.decode(DocIds.encodeNet(NetPlaces.PLACE_COMRADE, bytes("dir/old.txt")))
            .getOrThrow()
        val renamed = DocumentOps.withName(source, "new name.txt")
        assertNotNull(renamed)
        assertEquals(DocIds.netRootId(NetPlaces.PLACE_COMRADE), renamed!!.rootId)
        assertArrayEquals(bytes("dir/new name.txt"), renamed.rel)
        assertEquals(
            DocIds.encodeNet(NetPlaces.PLACE_COMRADE, bytes("dir/new name.txt")),
            DocIds.encode(renamed),
        )
        // A place root itself has no name to change.
        val root = DocIds.decode(DocIds.encodeNet(NetPlaces.PLACE_COMRADE, ByteArray(0))).getOrThrow()
        assertNull(DocumentOps.withName(root, "x"))
    }

    @Test
    fun onlyNetworkRootsFollowTheTransportGate() {
        publish(NetPlaces.COMRADE)
        val published = DocIds.publishedRoots()
        // The six fixed roots first, the place last (see DocIdsTest).
        assertEquals(DocIds.netRootId(NetPlaces.PLACE_COMRADE), published.last().id)
        for (root in published) {
            if (root.kind == DocIds.Kind.NETWORK) {
                // comrade is SFTP and has a verified write path, so the row
                // says "create inside me" — and still never "local".
                val flags = DocumentOps.rootFlags(root.kind, netWrites = true)
                assertEquals(
                    "a verified place offers create",
                    DocumentOps.ROOT_FLAG_SUPPORTS_CREATE,
                    flags,
                )
                assertEquals(
                    "a place is not local",
                    0,
                    flags and DocumentOps.ROOT_FLAG_LOCAL_ONLY,
                )
            } else if (root.kind != DocIds.Kind.SYNTHETIC) {
                val flags = DocumentOps.rootFlags(root.kind)
                assertTrue(
                    "${root.id} can create inside the root",
                    flags and DocumentOps.ROOT_FLAG_SUPPORTS_CREATE != 0,
                )
                assertTrue(
                    "${root.id} is local",
                    flags and DocumentOps.ROOT_FLAG_LOCAL_ONLY != 0,
                )
            }
        }
    }

    // ---------------------------------------------------------------- helpers

    private fun bytes(text: String): ByteArray = text.toByteArray(Charsets.UTF_8)

    private fun doc(id: String): DocIds.Doc =
        DocIds.decode(id).getOrElse { error("bad test id '$id': ${it.message}") }
}
