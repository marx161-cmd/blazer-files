package dev.blazer.files

import dev.blazer.files.wire.JobSnapshot
import dev.blazer.files.wire.ListingModel
import dev.blazer.files.wire.MimeTable
import dev.blazer.files.wire.PropertiesRecord
import dev.blazer.files.wire.QuestionRecord
import dev.blazer.files.wire.WatchDiffBatch
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import java.io.File

/**
 * End-to-end test of the JNI layer on this machine: the host build of
 * `libblazer_fs_core.so` is loaded by the JVM, and every call goes through the
 * same `NativeBridge` object the app uses.  This is what proves the exported
 * names, argument types and buffer handling, not just the Rust logic.
 *
 * The library is built by the `cargoHostLib` Gradle task before tests run; if
 * it is missing the test is skipped instead of failing the build.
 */
class NativeBridgeHostTest {

    private val ctx: Long by lazy {
        assumeTrue(libraryPresent())
        val h = NativeBridge.nativeContextNew(2)
        assertTrue("native context", h > 0)
        h
    }

    private fun libraryPresent(): Boolean {
        val path = System.getProperty("java.library.path") ?: return false
        val lib = path.split(File.pathSeparator)
            .map { File(it, "libblazer_fs_core.so") }
            .firstOrNull { it.exists() } ?: return false
        if (!lib.canRead()) return false
        return runCatching { NativeBridge.nativeAbiVersion(); true }.getOrDefault(false)
    }

    private fun workDir(name: String): File {
        val root = File("build/tmp/host-jni-test/$name")
        root.deleteRecursively()
        root.mkdirs()
        return root
    }

    private fun waitFinished(job: Long, timeoutMs: Long = 20_000): JobSnapshot {
        val start = System.currentTimeMillis()
        while (System.currentTimeMillis() - start < timeoutMs) {
            val snap = NativeBridge.nativeJobSnapshot(ctx, job)?.let { JobSnapshot.decode(it) }
                ?: error("no snapshot for job $job")
            if (snap.isFinished) return snap
            Thread.sleep(10)
        }
        error("job $job did not finish")
    }

    private fun waitQuestion(job: Long): QuestionRecord {
        val start = System.currentTimeMillis()
        while (System.currentTimeMillis() - start < 20_000) {
            val bytes = NativeBridge.nativeJobQuestion(ctx, job)
            if (bytes != null && bytes.isNotEmpty()) {
                return QuestionRecord.decode(bytes) ?: error("question does not decode")
            }
            Thread.sleep(10)
        }
        error("no question for job $job")
    }

    @Test
    fun abiAndContext() {
        assumeTrue(libraryPresent())
        assertEquals(1, NativeBridge.nativeAbiVersion())
        assertTrue(ctx > 0)
        val mimes = MimeTable.decode(NativeBridge.nativeMimeTable(ctx))
        assertTrue(mimes.size > 10)
    }

    @Test
    fun listResortAndPropertiesThroughJni() {
        val dir = workDir("list")
        File(dir, "sub").mkdirs()
        File(dir, "a.txt").writeText("x")
        File(dir, "b.txt").writeText("yy")
        File(dir, ".hidden").writeText("zzz")

        val id = NativeBridge.nativeList(ctx, Core.local(dir.absolutePath), 0, false, false)
        assertTrue("list id $id, error ${NativeBridge.nativeLastError()}", id > 0)
        val bytes = NativeBridge.nativeListBytes(ctx, id)
        assertNotNull(bytes)
        val model = ListingModel(bytes!!)
        assertEquals(4, model.entryCount)
        assertEquals(3, model.positions)
        assertEquals(listOf("sub", "a.txt", "b.txt"), (0 until model.positions).map {
            model.name(model.entryIndexAt(it))
        })

        val order = NativeBridge.nativeResort(ctx, id, 1, false, false)
        assertNotNull(order)
        assertEquals(3, order!!.size)

        val props = NativeBridge.nativeProperties(ctx, Core.local(File(dir, "sub").absolutePath), true)
        val record = PropertiesRecord.decode(props!!)
        assertNotNull(record)
        assertEquals("sub", record!!.name)
        assertTrue(record.isDir)

        // Errors are typed, not crashes.
        val missing = NativeBridge.nativeList(ctx, Core.local(File(dir, "nope").absolutePath), 0, false, false)
        assertTrue(missing < 0)
        assertTrue(NativeBridge.nativeLastError().orEmpty().isNotEmpty())
        NativeBridge.nativeListFree(ctx, id)
    }

    @Test
    fun copyJobWithConflictQuestion() {
        val root = workDir("copy")
        val src = File(root, "src").apply { mkdirs() }
        val dst = File(root, "dst").apply { mkdirs() }
        File(src, "same.txt").writeText("NEW")
        File(dst, "same.txt").writeText("OLD")

        val job = NativeBridge.nativeJobSubmit(
            ctx,
            JobSnapshot.JOB_COPY,
            Core.local(dst.absolutePath),
            arrayOf(Core.local(File(src, "same.txt").absolutePath)),
            null,
        )
        assertTrue("job $job: ${NativeBridge.nativeLastError()}", job > 0)

        val q = waitQuestion(job)
        assertEquals(QuestionRecord.Q_CONFLICT, q.kind)
        assertEquals("same.txt", q.srcName)
        assertEquals(0, NativeBridge.nativeJobAnswer(ctx, job, q.questionId, QuestionRecord.A_REPLACE, false, null))

        val end = waitFinished(job)
        assertEquals(JobSnapshot.STATE_DONE, end.state)
        assertEquals("NEW", File(dst, "same.txt").readText())

        val results = NativeBridge.nativeJobResults(ctx, job)
        assertNotNull(results)
        assertTrue(results!!.isNotEmpty())
    }

    @Test
    fun cancelParkedJob() {
        val root = workDir("cancel")
        val src = File(root, "src").apply { mkdirs() }
        val dst = File(root, "dst").apply { mkdirs() }
        File(src, "same.txt").writeText("A")
        File(dst, "same.txt").writeText("B")
        val job = NativeBridge.nativeJobSubmit(
            ctx,
            JobSnapshot.JOB_COPY,
            Core.local(dst.absolutePath),
            arrayOf(Core.local(File(src, "same.txt").absolutePath)),
            null,
        )
        waitQuestion(job)
        NativeBridge.nativeJobCancel(ctx, job)
        assertEquals(JobSnapshot.STATE_CANCELLED, waitFinished(job).state)
        assertEquals("B", File(dst, "same.txt").readText())
    }

    @Test
    fun mkdirRenameDeleteThroughJobs() {
        val root = workDir("simple")
        val made = File(root, "made")
        val mk = NativeBridge.nativeJobSubmit(ctx, JobSnapshot.JOB_MKDIR, Core.local(made.absolutePath), emptyArray(), null)
        assertEquals(JobSnapshot.STATE_DONE, waitFinished(mk).state)
        assertTrue(made.isDirectory)

        val file = File(made, "f.txt")
        val create = NativeBridge.nativeJobSubmit(ctx, JobSnapshot.JOB_CREATE_FILE, Core.local(file.absolutePath), emptyArray(), null)
        assertEquals(JobSnapshot.STATE_DONE, waitFinished(create).state)
        assertTrue(file.exists())

        val rename = NativeBridge.nativeJobSubmit(
            ctx,
            JobSnapshot.JOB_RENAME,
            Core.local(file.absolutePath),
            emptyArray(),
            "renamed.txt".toByteArray(),
        )
        assertEquals(JobSnapshot.STATE_DONE, waitFinished(rename).state)
        assertTrue(File(made, "renamed.txt").exists())

        val del = NativeBridge.nativeJobSubmit(
            ctx,
            JobSnapshot.JOB_DELETE,
            Core.local(made.absolutePath),
            arrayOf(Core.local(made.absolutePath)),
            null,
        )
        assertEquals(JobSnapshot.STATE_DONE, waitFinished(del).state)
        assertTrue(!made.exists())
    }

    @Test
    fun searchStreamsThroughJni() {
        val root = workDir("search")
        File(root, "deep").mkdirs()
        File(root, "one.txt").writeText("1")
        File(root, "deep/two.txt").writeText("22")
        File(root, "deep/other.bin").writeText("333")
        val handle = NativeBridge.nativeSearchStart(
            ctx,
            Core.local(root.absolutePath),
            "txt".toByteArray(),
            100,
        )
        assertTrue("search handle $handle: ${NativeBridge.nativeLastError()}", handle > 0)
        val names = ArrayList<String>()
        val start = System.currentTimeMillis()
        while (System.currentTimeMillis() - start < 10_000) {
            val batch = NativeBridge.nativeSearchPoll(ctx, handle)
            if (batch != null && batch.isNotEmpty()) {
                val model = ListingModel(batch)
                for (pos in 0 until model.positions) {
                    names.add(model.name(model.entryIndexAt(pos)))
                }
            }
            val done = NativeBridge.nativeSearchDone(handle)
            if (done) {
                // The walker sets `done` after its last push; drain once more.
                val tail = NativeBridge.nativeSearchPoll(ctx, handle)
                if (tail != null && tail.isNotEmpty()) {
                    val model = ListingModel(tail)
                    for (pos in 0 until model.positions) {
                        names.add(model.name(model.entryIndexAt(pos)))
                    }
                }
                break
            }
            Thread.sleep(10)
        }
        NativeBridge.nativeSearchFree(handle)
        names.sort()
        assertEquals(listOf("deep/two.txt", "one.txt"), names)
    }

    @Test
    fun watchReportsDiffsThroughJni() {
        val dir = workDir("watch")
        val handle = NativeBridge.nativeWatchStart(ctx, Core.local(dir.absolutePath))
        assertTrue("watch handle $handle: ${NativeBridge.nativeLastError()}", handle > 0)
        Thread.sleep(100)
        File(dir, "new.txt").writeText("new")
        var batch = 0
        val start = System.currentTimeMillis()
        while (System.currentTimeMillis() - start < 5_000) {
            val bytes = NativeBridge.nativeWatchPoll(handle)
            if (bytes != null && bytes.isNotEmpty()) {
                val decoded = WatchDiffBatch.decode(bytes)
                if (decoded != null && decoded.diffs.any { it.name == "new.txt" }) {
                    batch = decoded.diffs.size
                    break
                }
            }
            Thread.sleep(20)
        }
        NativeBridge.nativeWatchStop(handle)
        assertTrue("watch saw no add diff", batch > 0)
    }

    @Test
    fun invalidLocationIsAnErrorNotACrash() {
        val rc = NativeBridge.nativeCaps(ctx, byteArrayOf(9, '/'.code.toByte()))
        assertTrue(rc < 0)
        assertNotEquals("", NativeBridge.nativeLastError().orEmpty())
    }

    @Test
    fun snapshotAllCarriesNames() {
        val root = workDir("snapall")
        val src = File(root, "src").apply { mkdirs() }
        File(src, "x.txt").writeText("x".repeat(1000))
        val dst = File(root, "dst").apply { mkdirs() }
        val job = NativeBridge.nativeJobSubmit(
            ctx,
            JobSnapshot.JOB_COPY,
            Core.local(dst.absolutePath),
            arrayOf(Core.local(File(src, "x.txt").absolutePath)),
            null,
        )
        waitFinished(job)
        val all = NativeBridge.nativeJobSnapshots(ctx)
        assertNotNull(all)
        val decoded = JobSnapshot.decodeAllWithNames(all!!)
        assertTrue(decoded.any { it.first.jobId == job })
        assertNull(NativeBridge.nativeJobSnapshot(ctx, 99_999_999L))
    }
}
