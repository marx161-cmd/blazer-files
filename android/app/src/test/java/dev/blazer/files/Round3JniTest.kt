package dev.blazer.files

import dev.blazer.files.logic.PropertyFacts
import dev.blazer.files.wire.JobSnapshot
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import java.io.File
import java.security.MessageDigest

/**
 * The round-3 JNI additions through the real host library: checksums
 * (`hashing.rs`) and the truncation flag of a job's changed paths
 * (`job_extras.rs`).  Skipped when the host library is not built.
 */
class Round3JniTest {

    private var ctx = 0L

    @Before fun setUp() {
        HostTestSupport.requireLibrary()
        ctx = HostTestSupport.context()
    }

    @After fun tearDown() {
        if (ctx > 0) NativeBridge.nativeContextFree(ctx)
    }

    @Test fun sha256_through_jni_matches_the_jdk() {
        val dir = HostTestSupport.workDir("round3-hash")
        val file = File(dir, "data.bin")
        val data = ByteArray(2 * 1024 * 1024 + 3) { (it * 7).toByte() }
        file.writeBytes(data)
        val id = NativeBridge.nativeChecksumStart(ctx, HostTestSupport.loc(file.absolutePath), PropertyFacts.ALGO_SHA256)
        assertTrue("start: ${NativeBridge.nativeLastError()}", id > 0)
        var status: PropertyFacts.ChecksumStatus? = null
        val start = System.currentTimeMillis()
        while (System.currentTimeMillis() - start < 30_000) {
            status = PropertyFacts.decodeStatus(NativeBridge.nativeChecksumPoll(id))
            if (status?.finished == true) break
            Thread.sleep(10)
        }
        val want = MessageDigest.getInstance("SHA-256").digest(data).joinToString("") { "%02x".format(it) }
        assertEquals(PropertyFacts.STATE_DONE, status!!.state)
        assertEquals(listOf("SHA-256" to want), status.results())
        assertEquals(data.size.toLong(), status.done)
        NativeBridge.nativeChecksumFree(id)
        assertNull(NativeBridge.nativeChecksumPoll(id))
    }

    @Test fun a_folder_checksum_fails_and_a_bad_location_is_refused() {
        val dir = HostTestSupport.workDir("round3-hash-dir")
        val id = NativeBridge.nativeChecksumStart(ctx, HostTestSupport.loc(dir.absolutePath), PropertyFacts.ALGO_BLAKE3)
        assertTrue(id > 0)
        var status: PropertyFacts.ChecksumStatus? = null
        val start = System.currentTimeMillis()
        while (System.currentTimeMillis() - start < 10_000) {
            status = PropertyFacts.decodeStatus(NativeBridge.nativeChecksumPoll(id))
            if (status?.finished == true) break
            Thread.sleep(10)
        }
        assertEquals(PropertyFacts.STATE_FAILED, status!!.state)
        NativeBridge.nativeChecksumFree(id)
        assertTrue(NativeBridge.nativeChecksumStart(ctx, byteArrayOf(9), PropertyFacts.ALGO_BLAKE3) < 0)
    }

    @Test fun a_small_copy_reports_an_untruncated_change_list() {
        val root = HostTestSupport.workDir("round3-trunc")
        val src = File(root, "a.txt").apply { writeText("a") }
        val dst = File(root, "dst").apply { mkdirs() }
        val job = NativeBridge.nativeJobSubmit(
            ctx,
            JobSnapshot.JOB_COPY,
            HostTestSupport.loc(dst.absolutePath),
            arrayOf(HostTestSupport.loc(src.absolutePath)),
            null,
        )
        assertTrue(job > 0)
        assertEquals(JobSnapshot.STATE_DONE, HostTestSupport.waitFinished(ctx, job).state)
        assertEquals(0, NativeBridge.nativeJobResultsTruncated(ctx, job))
        // A job the core does not know cannot tell (-1), never "complete" (0).
        assertEquals(-1, NativeBridge.nativeJobResultsTruncated(ctx, 987_654))
    }
}
