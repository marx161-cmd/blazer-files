package dev.blazer.files.ui

import android.content.Context
import dev.blazer.files.Core
import dev.blazer.files.NativeBridge
import java.io.File
import java.util.zip.CRC32
import java.util.zip.ZipFile

/**
 * Makes the shipped root daemon executable and tells the native core where it
 * is.
 *
 * One daemon file, several native contexts: the pane's ([Core.ctx]) and the
 * DocumentsProvider's own ([dev.blazer.files.provider.ProviderIo]) are separate
 * sessions on purpose, so [configure] takes the context it is configuring.  The
 * file itself is verified and extracted once per call; only the
 * `nativeSetRootdPath` call is per-context.
 *
 * The daemon is packaged as `lib/arm64-v8a/libblazer_rootd.so`.  With
 * uncompressed native libraries the loader maps `.so` files from the APK and
 * never extracts them, so this copies the entry out to
 * `filesDir/native/blazer-rootd-<build>`, mode 700, and `su -c` starts it as
 * uid 0.
 *
 * On every start the file is verified against the APK (size + CRC32); a
 * mismatch re-extracts through a temp file and a rename, and older copies are
 * removed (review R9).
 */
object RootSupport {

    private const val ENTRY = "lib/arm64-v8a/libblazer_rootd.so"

    /**
     * The native contexts that were actually told the daemon path.  `configure`
     * is per-context (the pane's and the provider's sessions are separate), so
     * the answer must be too: a global flag made the pane believe its own
     * context was configured because the provider got there first.
     */
    private val configuredContexts = HashSet<Long>()

    @Volatile
    private var lastError: String? = null

    val error: String? get() = lastError

    /** Whether the pane's own context ([Core.ctx]) was configured. */
    fun isConfigured(): Boolean = isConfigured(Core.ctx)

    /** Whether *this* native context was configured. */
    @Synchronized
    fun isConfigured(ctx: Long): Boolean = configuredContexts.contains(ctx)

    @Synchronized
    fun configure(context: Context, ctx: Long = Core.ctx): String? {
        val app = context.applicationContext
        val info = runCatching {
            app.packageManager.getPackageInfo(app.packageName, 0)
        }.getOrNull()
        val stamp = info?.lastUpdateTime ?: 0L
        if (stamp <= 0L) {
            lastError = "the app's build time is unknown; refusing to trust a cached daemon"
            return null
        }
        val dir = File(app.filesDir, "native").apply { mkdirs() }
        val target = File(dir, "blazer-rootd-$stamp")

        // The APK entry is the source of truth.
        val apk = File(app.applicationInfo.sourceDir)
        val entry = runCatching {
            ZipFile(apk).use { zip ->
                val e = zip.getEntry(ENTRY) ?: return@use null
                val bytes = zip.getInputStream(e).use { it.readBytes() }
                ApkDaemon(e.size, e.crc, bytes)
            }
        }.getOrNull()
        if (entry == null) {
            lastError = "the root daemon is missing from this build"
            return null
        }

        if (!verified(target, entry)) {
            if (!extractAtomically(dir, target, entry)) {
                lastError = "the root daemon could not be extracted"
                return null
            }
        }
        if (!target.canExecute()) {
            target.setReadable(true, true)
            target.setWritable(true, true)
            target.setExecutable(true, true)
        }
        if (!target.canExecute()) {
            lastError = "the root daemon could not be made executable (${target.absolutePath})"
            return null
        }

        // Old copies of previous builds are dead weight in the app's data dir.
        dir.listFiles()?.forEach { f ->
            if (f.name.startsWith("blazer-rootd-") && f.name != target.name) {
                f.delete()
            }
        }

        val rc = NativeBridge.nativeSetRootdPath(
            ctx,
            target.absolutePath.toByteArray(Charsets.UTF_8),
        )
        if (rc != 0) {
            lastError = Core.lastError()
            return null
        }
        configuredContexts.add(ctx)
        lastError = null
        return target.absolutePath
    }

    private class ApkDaemon(val size: Long, val crc: Long, val bytes: ByteArray)

    /** Size and CRC32 must both match the APK entry (R9). */
    private fun verified(file: File, entry: ApkDaemon): Boolean {
        if (!file.exists() || file.length() != entry.size) return false
        if (entry.size < 0) return false
        val crc = CRC32()
        runCatching {
            file.inputStream().use { input ->
                val buf = ByteArray(64 * 1024)
                while (true) {
                    val n = input.read(buf)
                    if (n <= 0) break
                    crc.update(buf, 0, n)
                }
            }
        }.getOrElse { return false }
        return crc.value == entry.crc
    }

    /** Write a temp file, fsync it, rename it into place (R9). */
    private fun extractAtomically(dir: File, target: File, entry: ApkDaemon): Boolean {
        val tmp = File(dir, "${target.name}.tmp")
        return runCatching {
            tmp.outputStream().use { out ->
                out.write(entry.bytes)
                out.flush()
                out.fd.sync()
            }
            tmp.setReadable(true, true)
            tmp.setWritable(true, true)
            tmp.setExecutable(true, true)
            if (target.exists() && !target.delete()) return false
            if (!tmp.renameTo(target)) return false
            true
        }.getOrDefault(false)
    }
}
