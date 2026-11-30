package dev.blazer.files

import dev.blazer.files.wire.ChangedPaths
import dev.blazer.files.wire.EntryView
import dev.blazer.files.wire.JobSnapshot
import dev.blazer.files.wire.ListingModel
import dev.blazer.files.wire.MimeTable
import dev.blazer.files.wire.PropertiesRecord
import dev.blazer.files.wire.QuestionRecord
import dev.blazer.files.wire.WatchDiffBatch
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Decoder tests against buffers produced by the Rust build itself
 * (`rust-jni/tests/host_fixtures.rs` writes these on every `cargo test`).
 */
class DecoderTest {

    private fun fixture(name: String): ByteArray {
        val stream = javaClass.classLoader!!.getResourceAsStream("fixtures/$name")
            ?: error("missing fixture $name — run cargo test in rust-jni/")
        return stream.use { it.readBytes() }
    }

    @Test
    fun listingHeaderAndOrder() {
        val model = ListingModel(fixture("listing.bin"))
        assertEquals(4, model.entryCount)
        assertEquals(3, model.positions)
        assertEquals(listOf("sub", "a.txt", "b.txt"), (0 until model.positions).map {
            model.name(model.entryIndexAt(it))
        })
        assertTrue(model.isDir(0))
        assertEquals(1L, model.size(1))
        assertEquals(2L, model.size(2))
        assertTrue(model.isHidden(3))
        assertTrue(model.extension(1) == "txt")
    }

    @Test
    fun resortReplacesOnlyTheOrder() {
        val model = ListingModel(fixture("listing.bin"))
        val bytes = fixture("resort_size_desc.bin")
        assertEquals(12, bytes.size)
        val order = IntArray(3) { i ->
            (bytes[i * 4].toInt() and 0xFF) or
                ((bytes[i * 4 + 1].toInt() and 0xFF) shl 8) or
                ((bytes[i * 4 + 2].toInt() and 0xFF) shl 16) or
                ((bytes[i * 4 + 3].toInt() and 0xFF) shl 24)
        }
        model.reOrder(order)
        assertEquals(listOf("sub", "b.txt", "a.txt"), order.map { model.name(it) })
        // The entry table is unchanged by a re-sort.
        assertEquals(4, model.entryCount)
    }

    @Test
    fun snapshotFields() {
        val snap = JobSnapshot.decode(fixture("snapshot.bin"))!!
        assertEquals(42L, snap.jobId)
        assertEquals(7L, snap.seq)
        assertEquals(JobSnapshot.JOB_COPY, snap.kind)
        assertEquals(JobSnapshot.STATE_RUNNING, snap.state)
        assertEquals(JobSnapshot.PHASE_TRANSFER, snap.phase)
        assertTrue(snap.isCancellable)
        assertTrue(snap.isPaused)
        assertEquals(10L, snap.filesTotal)
        assertEquals(4L, snap.filesDone)
        assertEquals(1000L, snap.bytesTotal)
        assertEquals(400L, snap.bytesDone)
        assertEquals(1L, snap.skipped)
        assertEquals(2L, snap.errors)
        assertEquals(123456L, snap.rateBps)
        assertFalse(snap.isFinished)
    }

    @Test
    fun questionFields() {
        val q = QuestionRecord.decode(fixture("question.bin"))!!
        assertEquals(QuestionRecord.Q_CONFLICT, q.kind)
        assertEquals("a.txt", q.srcName)
        assertEquals("a.txt", q.dstName)
        assertTrue(q.hasDst)
        assertTrue(q.allows(QuestionRecord.A_REPLACE))
        assertTrue(q.allows(QuestionRecord.A_SKIP))
        assertTrue(q.allows(QuestionRecord.A_KEEP_BOTH))
        assertTrue(q.allows(QuestionRecord.A_CANCEL))
    }

    @Test
    fun propertiesRecord() {
        val props = PropertiesRecord.decode(fixture("properties.bin"))!!
        assertEquals("sub", props.name)
        assertTrue(props.isDir)
        assertTrue(props.isRecursive)
        assertEquals(1L, props.files)
        assertEquals(0L, props.dirs)
        assertEquals(5L, props.apparent)
        assertEquals(4096L, props.allocated)
        assertNotNull(props.entry)
    }

    @Test
    fun mimeTableDecodes() {
        val table = MimeTable.decode(fixture("mimes.bin"))
        assertTrue(table.size > 10)
        assertTrue((0 until table.size).any { table.string(it) == "image/jpeg" })
        assertTrue((0 until table.size).any { table.string(it) == "text/plain" })
        assertTrue((0 until table.size).any { table.string(it) == "vnd.android.document/directory" })
        assertEquals(MimeTable.EMPTY.size, MimeTable.decode(null).size)
    }

    @Test
    fun watchDiffsAddedAndRemoved() {
        val added = WatchDiffBatch.decode(fixture("diffs_added.bin"))!!
        assertEquals(1, added.diffs.size)
        val a = added.diffs[0]
        assertEquals(WatchDiffBatch.ADDED, a.kind)
        assertEquals("new.txt", a.name)
        val entry: EntryView = a.entry!!
        assertFalse(entry.isDir)
        assertEquals(3L, entry.size)

        val removed = WatchDiffBatch.decode(fixture("diffs_removed.bin"))!!
        assertEquals(1, removed.diffs.size)
        assertEquals(WatchDiffBatch.REMOVED, removed.diffs[0].kind)
        assertEquals("new.txt", removed.diffs[0].name)
        assertNull(removed.diffs[0].entry)
    }

    @Test
    fun changedPathsBatch() {
        val changes = ChangedPaths.decode(fixture("results.bin"))
        assertEquals(1, changes.size)
        assertTrue(changes[0].path.endsWith("dst/a.txt"))
        assertTrue(changes[0].kind in 1..3)
    }
}
