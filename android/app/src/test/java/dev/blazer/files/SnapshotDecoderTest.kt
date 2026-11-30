package dev.blazer.files

import dev.blazer.files.wire.JobSnapshot
import dev.blazer.files.wire.ListingModel
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * Decoder regressions from the review.
 *
 * C2: `snapshot_all` writes N records followed by a name arena; the old decoder
 * split `bytes.size / 128`, read the arena as records and threw
 * `StringIndexOutOfBoundsException` on the main thread.
 */
class SnapshotDecoderTest {

    /** Build `'BLJ2' + count + header`, records, arena — what the bridge sends. */
    private fun buffer(records: Int, arena: ByteArray, nameLens: IntArray): ByteArray {
        val header = 16
        val recordsEnd = header + records * JobSnapshot.LEN
        val out = ByteBuffer.allocate(recordsEnd + arena.size).order(ByteOrder.LITTLE_ENDIAN)
        out.putInt(0, JobSnapshot.SNAPSHOTS_MAGIC)
        out.putInt(4, records)
        out.putInt(8, header)
        var arenaOff = 0
        for (i in 0 until records) {
            val off = header + i * JobSnapshot.LEN
            out.putLong(off + 0, (i + 1).toLong())              // job_id
            out.putLong(off + 8, 1)                              // seq
            out.put(off + 16, JobSnapshot.JOB_COPY.toByte())
            out.put(off + 17, JobSnapshot.STATE_DONE.toByte())
            val len = nameLens.getOrElse(i) { 0 }
            out.putInt(off + 88, recordsEnd + arenaOff)
            out.putInt(off + 92, len)
            arenaOff += len
        }
        out.position(recordsEnd)
        out.put(arena)
        return out.array()
    }

    @Test
    fun arenaBytesAreNeverReadAsRecords() {
        // Three "long camera names" ~70 bytes each: exactly the review's repro.
        val names = (0 until 3).map {
            "PXL_20261127_1830${it}_holiday_video_from_the_coast_with_friends_4k.mp4"
        }
        val arena = names.joinToString("").toByteArray()
        val bytes = buffer(3, arena, names.map { it.length }.toIntArray())
        assertEquals(3 * JobSnapshot.LEN + 16 + arena.size, bytes.size)

        val decoded = JobSnapshot.decodeAllWithNames(bytes)
        assertEquals("one record per job, no phantoms", 3, decoded.size)
        assertEquals(listOf(1L, 2L, 3L), decoded.map { it.first.jobId })
        assertEquals(names[0], decoded[0].second)
        assertEquals(names[1], decoded[1].second)
        assertTrue(decoded.all { it.first.state == JobSnapshot.STATE_DONE })

        assertEquals(3, JobSnapshot.decodeAll(bytes).size)
    }

    @Test
    fun manyJobsWithLongNames() {
        val count = 12
        val name = "PXL_20261127_183000_" + "x".repeat(80) + ".mp4"
        val arena = name.repeat(count).toByteArray()
        val bytes = buffer(count, arena, IntArray(count) { name.length })
        val decoded = JobSnapshot.decodeAllWithNames(bytes)
        assertEquals(count, decoded.size)
        for ((snap, text) in decoded) {
            assertTrue(snap.jobId in 1..count.toLong())
            assertEquals(name, text)
            assertEquals(JobSnapshot.STATE_DONE, snap.state)
        }
    }

    @Test
    fun aTruncatedOrUnknownBufferYieldsNothing() {
        assertTrue(JobSnapshot.decodeAllWithNames(ByteArray(4)).isEmpty())
        assertTrue(JobSnapshot.decodeAll(ByteArray(0)).isEmpty())
        // Wrong magic.
        assertTrue(JobSnapshot.decodeAllWithNames(ByteArray(200)).isEmpty())
        // Count larger than the buffer.
        val bad = buffer(2, ByteArray(8), intArrayOf(4, 4))
        val b = ByteBuffer.wrap(bad).order(ByteOrder.LITTLE_ENDIAN)
        b.putInt(4, 999)
        assertTrue(JobSnapshot.decodeAllWithNames(bad).isEmpty())
    }

    @Test
    fun listingAccessorsAreBoundsChecked() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val dir = HostTestSupport.workDir("bounds")
        File(dir, "a.txt").writeText("a")
        val id = NativeBridge.nativeList(ctx, HostTestSupport.loc(dir.absolutePath), 0, false, false)
        val model = ListingModel(NativeBridge.nativeListBytes(ctx, id)!!)
        // A stale order array from an older, larger listing must not crash.
        model.reOrder(intArrayOf(0, 1, 500, -1))
        assertEquals(-1, model.entryIndexAt(2))
        assertEquals(0, model.nameBytes(500).size)
        assertEquals(0L, model.size(999))
        assertNotNull(model.name(0))
    }
}
