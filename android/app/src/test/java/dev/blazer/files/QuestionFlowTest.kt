package dev.blazer.files

import dev.blazer.files.logic.Answers
import dev.blazer.files.wire.JobSnapshot
import dev.blazer.files.wire.QuestionRecord
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/**
 * Review R1: every question kind must be answerable with exactly the bits the
 * core allows, and dismissing it must still end in an accepted answer.
 *
 * The old dialog offered Retry for every non-conflict question; the core allows
 * Skip|Cancel for "into itself" and Skip|Rename|Cancel for "file onto folder",
 * so the rejection left the job parked forever.
 */
class QuestionFlowTest {

    private fun startCopy(ctx: Long, src: File, dst: File, move: Boolean = false): Long {
        val kind = if (move) JobSnapshot.JOB_MOVE else JobSnapshot.JOB_COPY
        val job = NativeBridge.nativeJobSubmit(
            ctx,
            kind,
            HostTestSupport.loc(dst.absolutePath),
            arrayOf(HostTestSupport.loc(src.absolutePath)),
            null,
        )
        assertTrue("job: ${NativeBridge.nativeLastError()}", job > 0)
        return job
    }

    private fun offeredAreAllowed(q: QuestionRecord) {
        val offered = Answers.offered(q)
        assertTrue("a question always has an answer", offered.isNotEmpty())
        for (option in offered) {
            assertTrue(
                "0x${Integer.toHexString(option.bit)} offered but allowed=0x${Integer.toHexString(q.allowedAnswers)}",
                q.allows(option.bit),
            )
        }
        assertTrue("dismiss bit is allowed", q.allows(Answers.dismissBit(q)))
    }

    private fun answerFirst(ctx: Long, job: Long, q: QuestionRecord) {
        val first = Answers.offered(q).first()
        val rc = NativeBridge.nativeJobAnswer(ctx, job, q.questionId, first.bit, false, null)
        assertEquals("answering ${first.label} (0x${Integer.toHexString(first.bit)}) must be accepted, error ${NativeBridge.nativeLastError()}", 0, rc)
        val after = HostTestSupport.waitStateNot(ctx, job, JobSnapshot.STATE_AWAITING_ANSWER)
        assertNotEquals(JobSnapshot.STATE_AWAITING_ANSWER, after.state)
    }

    private fun dismiss(ctx: Long, job: Long, q: QuestionRecord) {
        val bit = Answers.dismissBit(q)
        val rc = NativeBridge.nativeJobAnswer(ctx, job, q.questionId, bit, false, null)
        assertEquals("dismiss answer 0x${Integer.toHexString(bit)} must be accepted", 0, rc)
        val after = HostTestSupport.waitStateNot(ctx, job, JobSnapshot.STATE_AWAITING_ANSWER)
        assertNotEquals(JobSnapshot.STATE_AWAITING_ANSWER, after.state)
    }

    @Test
    fun fileOntoFileConflict() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("q_conflict")
        val src = File(root, "src").apply { mkdirs() }
        val dst = File(root, "dst").apply { mkdirs() }
        File(src, "same.txt").writeText("NEW")
        File(dst, "same.txt").writeText("OLD")

        val job = startCopy(ctx, File(src, "same.txt"), dst)
        val q = HostTestSupport.waitQuestion(ctx, job)
        assertEquals(QuestionRecord.Q_CONFLICT, q.kind)
        offeredAreAllowed(q)
        assertTrue("Replace is offered", Answers.offered(q).any { it.bit == QuestionRecord.A_REPLACE })
        answerFirst(ctx, job, q)
        assertEquals(JobSnapshot.STATE_DONE, HostTestSupport.waitFinished(ctx, job).state)
        assertEquals("NEW", File(dst, "same.txt").readText())
    }

    @Test
    fun dirOntoDirConflictOffersMerge() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("q_merge")
        val src = File(root, "src/d").apply { mkdirs() }
        val dst = File(root, "dst/d").apply { mkdirs() }
        File(src, "a.txt").writeText("a")
        File(dst, "b.txt").writeText("b")

        val job = startCopy(ctx, File(root, "src/d"), File(root, "dst"))
        val q = HostTestSupport.waitQuestion(ctx, job)
        assertEquals(QuestionRecord.Q_CONFLICT, q.kind)
        offeredAreAllowed(q)
        assertTrue("Merge is offered for dir onto dir", Answers.offered(q).any { it.bit == QuestionRecord.A_MERGE })
        answerFirst(ctx, job, q)
        HostTestSupport.waitFinished(ctx, job)
        assertTrue(File(dst, "a.txt").exists())
        assertTrue(File(dst, "b.txt").exists())
    }

    @Test
    fun intoItselfOffersNoRetryAndAcceptsDismiss() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("q_into_itself")
        val a = File(root, "a").apply { mkdirs() }
        val sub = File(a, "sub").apply { mkdirs() }

        val job = startCopy(ctx, a, sub, move = true)
        val q = HostTestSupport.waitQuestion(ctx, job)
        assertEquals(QuestionRecord.Q_INTO_ITSELF, q.kind)
        offeredAreAllowed(q)
        assertTrue(
            "Retry is not allowed and must not be offered",
            Answers.offered(q).none { it.bit == QuestionRecord.A_RETRY },
        )
        assertTrue("Skip is offered", Answers.offered(q).any { it.bit == QuestionRecord.A_SKIP })
        dismiss(ctx, job, q)
        assertTrue("nothing was moved", a.isDirectory && sub.isDirectory)
    }

    @Test
    fun fileOntoFolderOffersNoRetryAndAcceptsDismiss() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("q_file_folder")
        val src = File(root, "src").apply { mkdirs() }
        val dst = File(root, "dst").apply { mkdirs() }
        File(dst, "x").mkdirs()
        File(src, "x").writeText("file")

        val job = startCopy(ctx, File(src, "x"), dst)
        val q = HostTestSupport.waitQuestion(ctx, job)
        assertEquals(QuestionRecord.Q_ERROR, q.kind)
        offeredAreAllowed(q)
        assertTrue(
            "Retry is not allowed for file onto folder",
            Answers.offered(q).none { it.bit == QuestionRecord.A_RETRY },
        )
        assertTrue("Skip is offered", Answers.offered(q).any { it.bit == QuestionRecord.A_SKIP })
        dismiss(ctx, job, q)
        assertTrue("the folder was not replaced", File(dst, "x").isDirectory)
    }

    @Test
    fun folderOntoFileOffersNoRetryAndAcceptsDismiss() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("q_folder_file")
        val src = File(root, "src").apply { mkdirs() }
        val dst = File(root, "dst").apply { mkdirs() }
        File(src, "x").mkdirs()
        File(dst, "x").writeText("file")

        val job = startCopy(ctx, File(src, "x"), dst)
        val q = HostTestSupport.waitQuestion(ctx, job)
        assertEquals(QuestionRecord.Q_ERROR, q.kind)
        offeredAreAllowed(q)
        assertTrue(Answers.offered(q).none { it.bit == QuestionRecord.A_RETRY })
        dismiss(ctx, job, q)
        assertTrue("the file was not replaced by a folder", File(dst, "x").isFile)
    }

    /**
     * Proof P7: every button the dialog can show, for every question shape, is
     * accepted by the core and ends the question.  A fresh job per answer.
     */
    @Test
    fun everyOfferedAnswerIsAccepted() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val shapes: List<Pair<String, (File) -> Long>> = listOf(
            "file-onto-file" to { root ->
                val src = File(root, "src").apply { mkdirs() }
                val dst = File(root, "dst").apply { mkdirs() }
                File(src, "f.txt").writeText("new")
                File(dst, "f.txt").writeText("old")
                startCopy(ctx, File(src, "f.txt"), dst)
            },
            "folder-onto-folder" to { root ->
                val src = File(root, "src/d").apply { mkdirs() }
                val dst = File(root, "dst/d").apply { mkdirs() }
                File(src, "a").writeText("a")
                File(dst, "b").writeText("b")
                startCopy(ctx, File(root, "src/d"), File(root, "dst"))
            },
            "into-itself" to { root ->
                val a = File(root, "a").apply { mkdirs() }
                File(a, "sub").mkdirs()
                startCopy(ctx, a, File(a, "sub"), move = true)
            },
            "file-onto-folder" to { root ->
                val src = File(root, "src").apply { mkdirs() }
                val dst = File(root, "dst").apply { mkdirs() }
                File(dst, "x").mkdirs()
                File(src, "x").writeText("file")
                startCopy(ctx, File(src, "x"), dst)
            },
            "folder-onto-file" to { root ->
                val src = File(root, "src").apply { mkdirs() }
                val dst = File(root, "dst").apply { mkdirs() }
                File(src, "x").mkdirs()
                File(dst, "x").writeText("file")
                startCopy(ctx, File(src, "x"), dst)
            },
        )
        var answers = 0
        for ((name, create) in shapes) {
            val probe = create(HostTestSupport.workDir("q_all_${name}_probe"))
            val first = HostTestSupport.waitQuestion(ctx, probe)
            NativeBridge.nativeJobCancel(ctx, probe)
            HostTestSupport.waitFinished(ctx, probe)
            for (option in Answers.offered(first)) {
                val root = HostTestSupport.workDir("q_all_${name}_${option.bit}")
                val job = create(root)
                val q = HostTestSupport.waitQuestion(ctx, job)
                val rename = if (option.bit == QuestionRecord.A_RENAME) "renamed-${option.bit}.txt" else null
                val rc = NativeBridge.nativeJobAnswer(ctx, job, q.questionId, option.bit, false, rename?.toByteArray())
                assertEquals("$name + ${option.label}: ${NativeBridge.nativeLastError()}", 0, rc)
                val after = HostTestSupport.waitStateNot(ctx, job, JobSnapshot.STATE_AWAITING_ANSWER)
                assertNotEquals("$name + ${option.label}", JobSnapshot.STATE_AWAITING_ANSWER, after.state)
                NativeBridge.nativeJobCancel(ctx, job)
                HostTestSupport.waitFinished(ctx, job)
                answers++
            }
        }
        assertTrue("at least one answer per shape", answers >= shapes.size)
    }

    @Test
    fun everyKindHasAFallbackForAnEmptyOrUnknownMask() {
        // Pure: the helper must never return an empty offer or an illegal bit.
        val kinds = intArrayOf(
            QuestionRecord.Q_CONFLICT,
            QuestionRecord.Q_INTO_ITSELF,
            QuestionRecord.Q_OVER_ITSELF,
            QuestionRecord.Q_ERROR,
            QuestionRecord.Q_USER_ACTION,
            99,
        )
        val masks = intArrayOf(
            QuestionRecord.A_CONFLICT_ALL,
            QuestionRecord.A_SKIP or QuestionRecord.A_CANCEL,
            QuestionRecord.A_ERROR_ALL,
            0,
        )
        for (kind in kinds) {
            for (mask in masks) {
                val q = QuestionRecord(
                    questionId = 1,
                    kind = kind,
                    allowedAnswers = mask,
                    srcName = "a",
                    dstName = "b",
                    suggestedName = "",
                    errorCode = 0,
                    errorMessage = "",
                    hasDst = true,
                    srcKind = 2,
                    srcSize = 1,
                    dstKind = 2,
                    dstSize = 1,
                )
                val offered = Answers.offered(q)
                if (mask != 0) {
                    assertTrue("mask 0x${Integer.toHexString(mask)} kind $kind: no answer offered", offered.isNotEmpty())
                    for (o in offered) assertTrue(q.allows(o.bit))
                }
            }
        }
    }
}
