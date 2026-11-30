package dev.blazer.files

import dev.blazer.files.logic.PathBytes
import dev.blazer.files.wire.JobSnapshot
import dev.blazer.files.wire.QuestionRecord
import org.junit.Assume.assumeTrue
import java.io.File
import java.nio.charset.StandardCharsets

/**
 * Shared plumbing for tests that need the host build of the JNI library.
 *
 * The library is built by the `cargoHostLib` Gradle task; when it is missing
 * the test is skipped instead of failing the build.
 */
object HostTestSupport {

    val available: Boolean by lazy {
        val path = System.getProperty("java.library.path") ?: return@lazy false
        val lib = path.split(File.pathSeparator)
            .map { File(it, "libblazer_fs_core.so") }
            .firstOrNull { it.exists() && it.canRead() } ?: return@lazy false
        lib.length() > 0 && runCatching {
            NativeBridge.nativeAbiVersion()
            true
        }.getOrDefault(false)
    }

    fun requireLibrary() {
        assumeTrue("host libblazer_fs_core.so not built", available)
    }

    fun context(): Long {
        val ctx = NativeBridge.nativeContextNew(2)
        check(ctx > 0) { "native context" }
        return ctx
    }

    fun loc(path: String): ByteArray =
        PathBytes.localLocationOf(PathBytes.of(path))

    fun loc(path: PathBytes): ByteArray = PathBytes.localLocationOf(path)

    fun workDir(name: String): File {
        val root = File("build/tmp/host-tests/$name")
        root.deleteRecursively()
        root.mkdirs()
        return root
    }

    fun waitFinished(ctx: Long, job: Long, timeoutMs: Long = 20_000): JobSnapshot {
        val start = System.currentTimeMillis()
        var last: JobSnapshot? = null
        while (System.currentTimeMillis() - start < timeoutMs) {
            val bytes = NativeBridge.nativeJobSnapshot(ctx, job)
            last = bytes?.let { JobSnapshot.decode(it) }
            if (last != null && last.isFinished) return last
            Thread.sleep(10)
        }
        error("job $job did not finish (last state ${last?.state})")
    }

    fun waitQuestion(ctx: Long, job: Long, timeoutMs: Long = 20_000): QuestionRecord {
        val start = System.currentTimeMillis()
        while (System.currentTimeMillis() - start < timeoutMs) {
            val bytes = NativeBridge.nativeJobQuestion(ctx, job)
            if (bytes != null && bytes.isNotEmpty()) {
                QuestionRecord.decode(bytes)?.let { return it }
            }
            Thread.sleep(10)
        }
        error("no question for job $job")
    }

    fun waitStateNot(ctx: Long, job: Long, state: Int, timeoutMs: Long = 10_000): JobSnapshot {
        val start = System.currentTimeMillis()
        var last = JobSnapshot.decode(NativeBridge.nativeJobSnapshot(ctx, job)!!)!!
        while (System.currentTimeMillis() - start < timeoutMs) {
            last = JobSnapshot.decode(NativeBridge.nativeJobSnapshot(ctx, job)!!)!!
            if (last.state != state) return last
            Thread.sleep(10)
        }
        error("job $job stayed in state $state")
    }

    fun bytes(text: String): ByteArray = text.toByteArray(StandardCharsets.UTF_8)
}
