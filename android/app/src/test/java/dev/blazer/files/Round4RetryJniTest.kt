package dev.blazer.files

import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.PlannedSize
import dev.blazer.files.logic.RetryRules
import dev.blazer.files.wire.JobSnapshot
import dev.blazer.files.wire.QuestionRecord
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test
import java.io.File

/**
 * Round 4 through the real host library: the core's per-item outcomes feed
 * [RetryRules.plan], the retry goes out through `nativeJobSubmitEx`, and the
 * copy confirm's pre-scan.  Skipped when the host library is not built.
 */
class Round4RetryJniTest {

    private var ctx = 0L

    @Before fun setUp() {
        HostTestSupport.requireLibrary()
        ctx = HostTestSupport.context()
    }

    @After fun tearDown() {
        if (ctx > 0) NativeBridge.nativeContextFree(ctx)
    }

    private fun names(dir: File) = dir.list()!!.sorted()

    @Test fun keep_both_folder_with_an_unreadable_child_is_retried_exactly() {
        val root = HostTestSupport.workDir("round4-retry").absoluteFile
        val src = File(root, "src/dir").apply { mkdirs() }
        File(src, "ok.txt").writeText("ok")
        val locked = File(src, "locked.txt").apply { writeText("locked") }
        assumeTrue("needs a non-root user", locked.setReadable(false, false) && !locked.canRead())
        val dst = File(root, "dst").apply { mkdirs() }
        File(dst, "dir").mkdirs()
        File(dst, "dir/own.txt").writeText("mine")

        // Keep both, apply to all, given at submit: no conflict question.
        val job = NativeBridge.nativeJobSubmitEx(
            ctx, JobSnapshot.JOB_COPY, HostTestSupport.loc(dst.path), arrayOf(HostTestSupport.loc(src.path)),
            null, null, 16, null,
        )
        assertTrue("submit: ${NativeBridge.nativeLastError()}", job > 0)
        val q = HostTestSupport.waitQuestion(ctx, job)
        assertEquals(QuestionRecord.Q_ERROR, q.kind)
        assertEquals(0, NativeBridge.nativeJobAnswer(ctx, job, q.questionId, QuestionRecord.A_SKIP, true, null))
        val snap = HostTestSupport.waitFinished(ctx, job)
        assertTrue(RetryRules.worthOffering(snap.state, snap.errors))

        val spec = RetryRules.Spec(false, listOf(HostTestSupport.loc(src.path)), listOf(true), HostTestSupport.loc(dst.path), PathBytes.of(dst.path))
        val report = RetryRules.decode(NativeBridge.nativeJobOutcomes(ctx, job))!!
        assertTrue(report.finished)
        val plan = RetryRules.plan(spec, report) as RetryRules.Outcome.Plan
        assertEquals(listOf("dir/locked.txt"), plan.retry.map { it.label })
        assertEquals("${dst.path}/dir (1)/locked.txt", String(plan.retry[0].target))
        assertTrue(plan.byHand.isEmpty())

        locked.setReadable(true, false)
        val retry = NativeBridge.nativeJobSubmitEx(
            ctx, JobSnapshot.JOB_COPY, HostTestSupport.loc(dst.path),
            plan.retry.map { it.source }.toTypedArray(), plan.retry.map { it.target }.toTypedArray(),
            plan.retry.map { it.replace }.toBooleanArray(), plan.policy, null,
        )
        assertTrue(retry > 0)
        assertEquals(JobSnapshot.STATE_DONE, HostTestSupport.waitFinished(ctx, retry).state)
        assertEquals("locked", File(dst, "dir (1)/locked.txt").readText())
        assertEquals(listOf("own.txt"), names(File(dst, "dir")))
        assertEquals(listOf("dir", "dir (1)"), names(dst))
        // The retry finished everything.
        val again = RetryRules.plan(
            RetryRules.Spec(false, plan.retry.map { it.source }, plan.retry.map { it.isDir }, spec.target, spec.targetPath),
            RetryRules.decode(NativeBridge.nativeJobOutcomes(ctx, retry)),
        ) as RetryRules.Outcome.Plan
        assertTrue(again.isEmpty)
    }

    @Test fun unknown_jobs_and_bad_submits() {
        assertNull(NativeBridge.nativeJobOutcomes(ctx, 987_654))
        val root = HostTestSupport.workDir("round4-bad").absoluteFile
        val a = File(root, "a").apply { writeText("a") }
        // One target for two sources.
        assertTrue(
            NativeBridge.nativeJobSubmitEx(
                ctx, JobSnapshot.JOB_COPY, HostTestSupport.loc(root.path),
                arrayOf(HostTestSupport.loc(a.path), HostTestSupport.loc(a.path)), arrayOf("/x".toByteArray()), null, 0, null,
            ) < 0,
        )
        assertTrue(
            NativeBridge.nativeJobSubmitEx(
                ctx, JobSnapshot.JOB_DELETE, HostTestSupport.loc(root.path), arrayOf(HostTestSupport.loc(a.path)), null, null, 0, null,
            ) < 0,
        )
    }

    @Test fun prescan_counts_and_is_freed() {
        val root = HostTestSupport.workDir("round4-prescan").absoluteFile
        File(root, "d/sub").mkdirs()
        File(root, "d/a").writeBytes(ByteArray(1000))
        File(root, "d/sub/b").writeBytes(ByteArray(24))
        val id = NativeBridge.nativePrescanStart(ctx, arrayOf(HostTestSupport.loc(File(root, "d").path)), 0, 0)
        assertTrue(id > 0)
        var p: PlannedSize? = null
        val start = System.currentTimeMillis()
        while (System.currentTimeMillis() - start < 10_000) {
            p = PlannedSize.decode(NativeBridge.nativePrescanPoll(id))
            if (p != null && !p.running) break
            Thread.sleep(10)
        }
        assertEquals(PlannedSize.DONE, p!!.state)
        assertTrue(p.complete)
        assertEquals(2L, p.files)
        assertEquals(2L, p.dirs)
        assertEquals(1024L, p.bytes)
        NativeBridge.nativePrescanFree(id)
        assertNull(NativeBridge.nativePrescanPoll(id))
        NativeBridge.nativePrescanFree(id)
        assertFalse(NativeBridge.nativePrescanStart(ctx, arrayOf(byteArrayOf(9)), 0, 0) > 0)
    }
}
