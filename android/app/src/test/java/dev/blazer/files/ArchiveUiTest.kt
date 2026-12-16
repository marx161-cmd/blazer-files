package dev.blazer.files

import dev.blazer.files.logic.ArchiveFormats
import dev.blazer.files.logic.JobSources
import dev.blazer.files.logic.PaneLocation
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.SelectionEntry
import dev.blazer.files.logic.TreeBuilder
import dev.blazer.files.wire.JobSnapshot
import dev.blazer.files.wire.ListingModel
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.File

/**
 * Step 4, archives UI: the pure rules (which names open, extract folder
 * names, pack extras, tag-4 bytes, the tree walking into an open archive, job
 * sources inside one) and the whole bridge loop through the host library —
 * pack → list as a folder → copy one entry out → extract.
 */
class ArchiveUiTest {

    // -- pure rules ---------------------------------------------------------

    @Test
    fun archiveNamesAreRecognisedByExtension() {
        for (n in listOf("a.zip", "A.ZIP", "b.tar", "c.tar.gz", "c.tgz", "d.tar.zst", "e.tar.xz", "f.7z", "g.gz", "h.xz", "i.zst")) {
            assertTrue(n, ArchiveFormats.isArchive(n))
        }
        for (n in listOf("zip", ".zip", "photo.jpg", "notes.txt", "a.zipx", "tar")) {
            assertFalse(n, ArchiveFormats.isArchive(n))
        }
    }

    @Test
    fun apkLikeFilesOpenOnlyThroughOpenAsArchive() {
        for (n in listOf("app.apk", "B.APKS", "game.xapk", "lib.jar")) {
            assertTrue(n, ArchiveFormats.opensAsZip(n))
            // A plain tap must open (install) them, not browse them.
            assertFalse(n, ArchiveFormats.isArchive(n))
        }
        for (n in listOf("apk", ".apk", "a.zip", "a.apk.txt", "jar")) {
            assertFalse(n, ArchiveFormats.opensAsZip(n))
        }
    }

    @Test
    fun extractFolderDropsTheWholeSuffix() {
        assertEquals("trip", ArchiveFormats.extractFolderName("trip.tar.gz"))
        assertEquals("Trip", ArchiveFormats.extractFolderName("Trip.ZIP"))
        assertEquals("photos 2024", ArchiveFormats.extractFolderName("photos 2024.7z"))
        assertEquals("notes.txt", ArchiveFormats.extractFolderName("notes.txt.gz"))
        assertEquals("extracted", ArchiveFormats.extractFolderName(".."))
    }

    @Test
    fun packNamesAndExtras() {
        val zip = ArchiveFormats.Pack.ZIP
        val zst = ArchiveFormats.Pack.TAR_ZST
        assertEquals("trip.zip", ArchiveFormats.proposedName("trip", zip))
        assertEquals("trip.zip", ArchiveFormats.proposedName("trip.zip", zip))
        assertEquals("trip.tar.zst", ArchiveFormats.withExtension("trip.zip", zst))
        assertEquals("trip.zip", ArchiveFormats.withExtension("trip.tar.gz", zip))
        // Bridge bytes: 1 zip, 2 tar, 3 tar.gz, 4 tar.zst (rust-jni pack_format).
        assertEquals(listOf(1, 4, 3, 2), ArchiveFormats.Pack.values().map { it.code })
        assertArrayEquals(byteArrayOf(1), ArchiveFormats.packExtra(zip, null))
        assertArrayEquals(byteArrayOf(1, 'p'.code.toByte(), 'w'.code.toByte()), ArchiveFormats.packExtra(zip, "pw"))
        assertArrayEquals(byteArrayOf(4), ArchiveFormats.packExtra(zst, ""))
        assertTrue(zip.takesPassword)
        assertFalse(zst.takesPassword)
    }

    @Test
    fun archiveLocationBytes() {
        val outer = PathBytes.localLocationOf(PathBytes.of("/sd/a.zip"))
        val bytes = PathBytes.archiveLocationOf(outer, PathBytes.of("/x/y"))
        assertEquals(4, bytes[0].toInt())
        assertEquals(outer.size, (bytes[1].toInt() and 0xFF) or ((bytes[2].toInt() and 0xFF) shl 8))
        assertArrayEquals(outer, bytes.copyOfRange(3, 3 + outer.size))
        assertEquals("/x/y", String(bytes.copyOfRange(3 + outer.size, bytes.size)))
        // nesting is refused on this side too
        try {
            PathBytes.archiveLocationOf(bytes, PathBytes.ROOT)
            fail("nested archive accepted")
        } catch (e: IllegalArgumentException) {
            // expected
        }
        val mount = PathBytes.of("/sd/a.zip")
        assertEquals(PathBytes.ROOT, PathBytes.innerPath(mount, mount))
        assertEquals(PathBytes.of("/x/y"), PathBytes.innerPath(mount, PathBytes.of("/sd/a.zip/x/y")))
        assertNull(PathBytes.innerPath(mount, PathBytes.of("/sd/a.zipper")))
        assertNull(PathBytes.innerPath(mount, PathBytes.of("/sd")))
    }

    @Test
    fun anArchiveLocationIsReadOnlyAndKnowsItsBridgeBytes() {
        val outer = PathBytes.localLocationOf(PathBytes.of("/sd/a.zip"))
        val loc = PaneLocation.archive(outer, PathBytes.of("/sd/a.zip"), PathBytes.of("/sd/a.zip/trip"))
        assertTrue(loc.isReadOnly)
        assertArrayEquals(PathBytes.archiveLocationOf(outer, PathBytes.of("/trip")), loc.toBridge())
        assertArrayEquals(
            PathBytes.archiveLocationOf(outer, PathBytes.of("/trip/a.jpg")),
            loc.child("a.jpg".toByteArray()).toBridge(),
        )
        assertFalse(PaneLocation.local(PathBytes.of("/sd")).isReadOnly)
    }

    // -- through the host library -------------------------------------------

    private fun list(ctx: Long, location: ByteArray): ListingModel {
        val id = NativeBridge.nativeList(ctx, location, 0, false, true)
        assertTrue("list: ${NativeBridge.nativeLastError()}", id > 0)
        return ListingModel(NativeBridge.nativeListBytes(ctx, id)!!)
    }

    private fun names(m: ListingModel): List<String> =
        (0 until m.positions).map { m.name(m.entryIndexAt(it)) }

    private fun submit(ctx: Long, kind: Int, target: ByteArray, sources: List<ByteArray>, extra: ByteArray?): JobSnapshot {
        val job = NativeBridge.nativeJobSubmit(ctx, kind, target, sources.toTypedArray(), extra)
        assertTrue("submit: ${NativeBridge.nativeLastError()}", job > 0)
        return HostTestSupport.waitFinished(ctx, job)
    }

    @Test
    fun packBrowseTreeCopyOutAndExtract() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("archive-ui")
        val trip = File(root, "trip").apply { mkdirs() }
        File(trip, "day1").mkdirs()
        File(trip, "notes.txt").writeText("seventeen bytes!\n")
        File(trip, "day1/a.jpg").writeBytes(ByteArray(4096) { 7 })

        // Compress (zip).
        val zipFile = File(root, "trip.zip")
        val packed = submit(
            ctx, JobSnapshot.JOB_PACK, HostTestSupport.loc(zipFile.absolutePath),
            listOf(HostTestSupport.loc(trip.absolutePath)), ArchiveFormats.packExtra(ArchiveFormats.Pack.ZIP, null),
        )
        assertEquals(JobSnapshot.STATE_DONE, packed.state)

        // Browse: the pane mounts the archive at its own path and lists through tag 4.
        val mount = PathBytes.of(zipFile.absolutePath)
        val outer = HostTestSupport.loc(zipFile.absolutePath)
        fun at(p: PathBytes) = PathBytes.archiveLocationOf(outer, PathBytes.innerPath(mount, p)!!)
        val top = list(ctx, at(mount))
        assertEquals(listOf("trip"), names(top))
        val tripPath = mount.child("trip")
        val inner = list(ctx, at(tripPath))
        assertEquals(listOf("day1", "notes.txt"), names(inner))

        // The tree walks into the archive row like a folder, and only then.
        val parent = PathBytes.of(root.absolutePath)
        val dirModel = list(ctx, HostTestSupport.loc(root.absolutePath))
        val models = mapOf(parent to dirModel, mount to top, tripPath to inner)
        val expanded = setOf(parent, mount, tripPath)
        val closed = TreeBuilder.build(parent, expanded, modelOf = { models[it] })
        assertEquals(dirModel.positions, closed.rows.size)
        val open = TreeBuilder.build(parent, expanded, modelOf = { models[it] }, containers = { it == mount })
        val paths = open.rows.map { it.pathBytes.display }
        assertTrue(paths.toString(), paths.contains(tripPath.child("notes.txt").display))
        assertTrue(paths.indexOf(mount.display) < paths.indexOf(tripPath.display))

        // Copy one entry out: job sources for kind 4 come from the archive.
        val entry = SelectionEntry(tripPath, "notes.txt".toByteArray(), false, inner, inner.findEntry("notes.txt".toByteArray()), 4)
        val sources = JobSources.build(listOf(entry), currentModelOf = { models[it] }, archiveLocationOf = { at(it) })
        assertArrayEquals(at(tripPath.child("notes.txt")), sources[0])
        val out = File(root, "out").apply { mkdirs() }
        val copied = submit(ctx, JobSnapshot.JOB_COPY, HostTestSupport.loc(out.absolutePath), sources, null)
        assertEquals(JobSnapshot.STATE_DONE, copied.state)
        assertEquals("seventeen bytes!\n", File(out, "notes.txt").readText())
        // Without an open archive the source is refused, never guessed.
        try {
            JobSources.build(listOf(entry), currentModelOf = { models[it] }, archiveLocationOf = { null })
            fail("kind 4 without its archive accepted")
        } catch (e: JobSources.Rejected) {
            // expected
        }

        // Extract here: into a new folder named after the archive.
        val target = File(root, ArchiveFormats.extractFolderName(zipFile.name))
        val extracted = submit(
            ctx, JobSnapshot.JOB_EXTRACT, HostTestSupport.loc(target.absolutePath),
            listOf(HostTestSupport.loc(zipFile.absolutePath)), null,
        )
        assertEquals(JobSnapshot.STATE_DONE, extracted.state)
        assertEquals(4096L, File(target, "trip/day1/a.jpg").length())

        // Close: forget it once.
        assertEquals(1, NativeBridge.nativeArchiveForget(ctx, at(mount)))
        assertEquals(0, NativeBridge.nativeArchiveForget(ctx, at(mount)))
    }

    @Test
    fun encryptedZipExtractFailsWithPasswordRequiredThenWorks() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("archive-ui-pw")
        val src = File(root, "secret").apply { mkdirs() }
        File(src, "a.txt").writeText("hidden")
        val zipFile = File(root, "secret.zip")
        val packed = submit(
            ctx, JobSnapshot.JOB_PACK, HostTestSupport.loc(zipFile.absolutePath),
            listOf(HostTestSupport.loc(src.absolutePath)), ArchiveFormats.packExtra(ArchiveFormats.Pack.ZIP, "hunter2"),
        )
        assertEquals(JobSnapshot.STATE_DONE, packed.state)
        val target = File(root, "out")
        val noPw = submit(ctx, JobSnapshot.JOB_EXTRACT, HostTestSupport.loc(target.absolutePath), listOf(HostTestSupport.loc(zipFile.absolutePath)), null)
        assertEquals(JobSnapshot.STATE_FAILED, noPw.state)
        // The activity re-asks on exactly this code (PaneFragment.ERR_PASSWORD_REQUIRED).
        assertEquals(13, noPw.lastErrorCode)
        val withPw = submit(
            ctx, JobSnapshot.JOB_EXTRACT, HostTestSupport.loc(target.absolutePath),
            listOf(HostTestSupport.loc(zipFile.absolutePath)), "hunter2".toByteArray(),
        )
        assertEquals(JobSnapshot.STATE_DONE, withPw.state)
        assertEquals("hidden", File(target, "secret/a.txt").readText())
    }
}
