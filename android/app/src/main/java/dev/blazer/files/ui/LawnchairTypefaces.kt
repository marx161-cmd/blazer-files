package dev.blazer.files.ui

import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Typeface
import android.graphics.fonts.Font
import android.graphics.fonts.FontFamily
import android.os.Looper
import android.util.Log
import dev.blazer.files.Core
import dev.blazer.files.NativeBridge
import dev.blazer.files.logic.LawnchairFonts
import dev.blazer.files.logic.LawnchairFonts.Role
import dev.blazer.files.logic.LawnchairFonts.Spec
import dev.blazer.files.logic.PathBytes
import java.io.File
import java.io.IOException
import java.io.InputStream

/**
 * The typefaces of Lawnchair's font roles ([LawnchairFonts]), for
 * [TextFonts] to draw Blazer's text elements in.
 *
 * - Read at the first activity start and again whenever a Blazer screen comes
 *   to the foreground ([refresh], off the main thread): Lawnchair's preference
 *   file and its custom font files are private to it, so they are read through
 *   Blazer's root daemon (the same `blazer-rootd` the Root rows use); a font
 *   inside Lawnchair's APK (bundled set, the Google Sans Flex defaults) is read
 *   through a package context, no root needed.
 * - Every font is copied once into `files/lawnchair_fonts/` and made into ONE
 *   typeface per role; nothing is created per row.  The copies + a small
 *   manifest give the next cold start its fonts at once ([warm]).
 * - Lawnchair missing, a role unset in a way Blazer cannot draw, a file that
 *   does not load: that role is the system font and one log line, never a
 *   crash.
 */
object LawnchairTypefaces {

    private const val TAG = "blazer-fonts"
    private const val DIR = "lawnchair_fonts"
    private const val MANIFEST = "roles.txt"

    /** Per [Role.ordinal]: the typeface, or null = the system font (the view's own). */
    @Volatile
    private var faces: Array<Typeface?> = arrayOfNulls(Role.values().size)

    /** Per role: the [Spec.key] the face was made from ("" = none). */
    @Volatile
    private var keys: Array<String> = Array(Role.values().size) { "" }

    /** Bumped on the main thread whenever [faces] changes. */
    @Volatile
    var generation: Int = 0
        private set

    /** What each role resolved to, for the debug info. */
    @Volatile
    var summary: List<String> = emptyList()
        private set

    @Volatile
    private var warmed = false

    @Volatile
    private var running = false

    private val listeners = LinkedHashSet<() -> Unit>()

    fun typeface(role: Role): Typeface? = faces[role.ordinal]

    fun addListener(l: () -> Unit) {
        listeners.add(l)
    }

    fun removeListener(l: () -> Unit) {
        listeners.remove(l)
    }

    private fun dir(ctx: Context): File = File(ctx.applicationContext.filesDir, DIR)

    /**
     * Cold start: the faces of the last refresh, from Blazer's own copies, on
     * the calling (main) thread — at most five small files, so the first
     * frame already has them.  Once per process.
     */
    fun warm(ctx: Context) {
        if (warmed) return
        warmed = true
        val d = dir(ctx)
        val text = runCatching { File(d, MANIFEST).takeIf { it.isFile }?.readText() }.getOrNull() ?: return
        val newFaces = arrayOfNulls<Typeface>(Role.values().size)
        val newKeys = Array(Role.values().size) { "" }
        for (w in LawnchairFonts.decodeWarm(text)) {
            val tf = fromFile(File(d, w.file), w.variation) ?: continue
            newFaces[w.role.ordinal] = tf
            newKeys[w.role.ordinal] = w.key
        }
        faces = newFaces
        keys = newKeys
        generation++
    }

    /** Re-reads Lawnchair's choice in the background; listeners hear about a change. */
    fun refresh(ctx: Context) {
        val app = ctx.applicationContext
        synchronized(this) {
            if (running) return
            running = true
        }
        Core.rootIo {
            try {
                load(app)
            } catch (t: Throwable) {
                Log.w(TAG, "reading Lawnchair's fonts failed: $t")
            } finally {
                synchronized(this) { running = false }
            }
        }
    }

    private fun load(app: Context) {
        val pm = app.packageManager
        val installed = LawnchairFonts.PACKAGES.filter { installed(pm, it) }.toMutableList()
        val home = runCatching {
            pm.resolveActivity(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME), PackageManager.MATCH_DEFAULT_ONLY)
                ?.activityInfo?.packageName
        }.getOrNull()
        if (home != null && LawnchairFonts.isLawnchair(home) && home !in installed) installed.add(home)
        val pkg = LawnchairFonts.pickPackage(home, installed)
        if (pkg == null) {
            publish(app, emptyMap(), emptyList(), listOf("Lawnchair not installed: system font everywhere"))
            return
        }
        val info = runCatching { pm.getApplicationInfo(pkg, 0) }.getOrNull()
        val version = runCatching { pm.getPackageInfo(pkg, 0).longVersionCode }.getOrDefault(0L)
        val dataDir = info?.dataDir
        val xml = dataDir?.let { readRoot(app, "$it/${LawnchairFonts.PREFS_FILE}", LawnchairFonts.MAX_PREFS_BYTES.toLong()) }
            ?.toString(Charsets.UTF_8)
        if (xml == null) Log.w(TAG, "$pkg: preference file not readable; using Lawnchair's defaults")
        val specs = LawnchairFonts.specs(xml)
        val pkgCtx = runCatching { app.createPackageContext(pkg, 0) }.getOrNull()

        val d = dir(app).apply { mkdirs() }
        val made = HashMap<Role, Pair<String, Typeface>>()
        val warm = ArrayList<LawnchairFonts.Warm>()
        val lines = ArrayList<String>()
        val keep = HashSet<String>()
        val current = keys
        for (role in Role.values()) {
            if (role !in dev.blazer.files.logic.TextRoles.USED) continue // declared, not drawn by Blazer
            val spec = specs.getValue(role)
            // The same key as now: keep the face already in use (no new object, no rebind).
            val existing = if (current[role.ordinal] == spec.key()) faces[role.ordinal] else null
            val result = runCatching { faceFor(app, pkg, pkgCtx, dataDir, version, spec, d, existing) }
                .onFailure { Log.w(TAG, "${role.key}: ${LawnchairFonts.describe(spec)}: $it") }
                .getOrNull()
            if (result == null) {
                lines.add("${role.key} = ${LawnchairFonts.describe(spec)} -> system font")
                continue
            }
            val (tf, file) = result
            made[role] = spec.key() to tf
            if (file != null) {
                keep.add(file.name)
                warm.add(LawnchairFonts.Warm(role, spec.key(), file.name, spec.variationSettings()))
            }
            lines.add("${role.key} = ${LawnchairFonts.describe(spec)}")
        }
        runCatching { File(d, MANIFEST).writeText(LawnchairFonts.encodeWarm(warm)) }
        // Copies no role uses any more go (only names this code makes, in its own dir).
        d.listFiles()?.forEach { f ->
            if (LawnchairFonts.isCacheName(f.name) && f.name !in keep) f.delete()
        }
        publish(app, made, warm, lines)
    }

    private fun publish(app: Context, made: Map<Role, Pair<String, Typeface>>, warm: List<LawnchairFonts.Warm>, lines: List<String>) {
        val newKeys = Array(Role.values().size) { made[Role.values()[it]]?.first ?: "" }
        val newFaces = Array(Role.values().size) { made[Role.values()[it]]?.second }
        if (warm.isEmpty() && made.isEmpty()) runCatching { File(dir(app), MANIFEST).delete() }
        Core.main {
            summary = lines
            if (newKeys.contentEquals(keys)) return@main
            Log.i(TAG, "fonts from Lawnchair: " + lines.joinToString("; "))
            faces = newFaces
            keys = newKeys
            generation++
            for (l in listeners.toList()) runCatching { l() }
        }
    }

    private fun installed(pm: PackageManager, pkg: String): Boolean =
        runCatching { pm.getApplicationInfo(pkg, 0); true }.getOrDefault(false)

    /** The face for one spec and Blazer's copy of its file (null file = a platform font). */
    private fun faceFor(
        app: Context,
        pkg: String,
        pkgCtx: Context?,
        dataDir: String?,
        version: Long,
        spec: Spec,
        d: File,
        existing: Typeface?,
    ): Pair<Typeface, File?>? {
        when (spec) {
            is Spec.System -> return (existing ?: Typeface.create(spec.family, spec.style)) to null
            is Spec.Google, is Spec.None -> return null
            else -> Unit
        }
        val (source, open) = when (spec) {
            is Spec.Custom -> {
                val path = "${dataDir ?: return null}/${LawnchairFonts.CUSTOM_DIR}/${spec.fileName}"
                // Lawnchair never replaces a file under the same name (addCustomFont returns when
                // it exists), so name + size identify the content; only a missing copy is read.
                val size = rootSize(app, path)
                if (size == null || size <= 0 || size > LawnchairFonts.MAX_FONT_BYTES) throw IOException("$path not readable")
                "$size" to {
                    val bytes = readRoot(app, path, LawnchairFonts.MAX_FONT_BYTES) ?: throw IOException("$path not readable")
                    bytes.inputStream() as InputStream
                }
            }
            is Spec.Bundled -> {
                val assets = (pkgCtx ?: return null).assets
                "$pkg:$version" to { assets.open(spec.assetPath) }
            }
            is Spec.Asset -> {
                val assets = (pkgCtx ?: return null).assets
                "$pkg:$version" to { assets.open("${spec.name}.ttf") }
            }
            is Spec.Resource -> {
                val res = (pkgCtx ?: return null).resources
                val id = resourceId(res, pkg, spec)
                "$pkg:$version" to { res.openRawResource(id) }
            }
            else -> return null
        }
        val file = File(d, LawnchairFonts.cacheName(spec, source))
        if (!file.isFile || file.length() == 0L) copyAtomically(open, file)
        val tf = existing ?: fromFile(file, spec.variationSettings()) ?: throw IOException("not a font Android can load")
        return tf to file
    }

    /** The stored resource id if it still names a font resource, else the default font by name. */
    private fun resourceId(res: android.content.res.Resources, pkg: String, spec: Spec.Resource): Int {
        if (spec.resId != 0) {
            val type = runCatching { res.getResourceTypeName(spec.resId) }.getOrNull()
            if (type == "font") return spec.resId
        }
        @Suppress("DiscouragedApi")
        val id = res.getIdentifier(spec.resName ?: LawnchairFonts.DEFAULT_FONT_RES, "font", pkg)
        if (id == 0) throw IOException("font resource not found in $pkg")
        return id
    }

    private fun copyAtomically(open: () -> InputStream, target: File) {
        val tmp = File(target.parentFile, target.name + ".tmp")
        open().use { input -> tmp.outputStream().use { out -> input.copyTo(out) } }
        if (!tmp.renameTo(target)) {
            tmp.delete()
            throw IOException("could not store the font copy")
        }
    }

    /** One typeface from a file; missing glyphs fall back per character to the system font. */
    private fun fromFile(file: File, variation: String?): Typeface? = try {
        val b = Font.Builder(file)
        if (variation != null) b.setFontVariationSettings(variation)
        val font = b.build()
        Typeface.CustomFallbackBuilder(FontFamily.Builder(font).build())
            .setSystemFallback("sans-serif")
            .build()
    } catch (t: Throwable) {
        Log.w(TAG, "${file.name}: $t")
        null
    }

    /** The size of a file through the root daemon, or null. */
    private fun rootSize(app: Context, path: String): Long? {
        if (RootSupport.configure(app) == null) return null
        val handle = NativeBridge.nativeDocOpen(Core.ctx, Core.at(Core.KIND_ROOT, PathBytes.of(path)), 0)
        if (handle <= 0) return null
        return try {
            NativeBridge.nativeDocSize(handle).takeIf { it >= 0 }
        } finally {
            NativeBridge.nativeDocClose(handle)
        }
    }

    /** A whole file through the root daemon, at most [max] bytes (null = not readable / too big). */
    private fun readRoot(app: Context, path: String, max: Long): ByteArray? {
        check(Looper.myLooper() != Looper.getMainLooper())
        if (RootSupport.configure(app) == null) {
            Log.w(TAG, "root daemon unavailable: ${RootSupport.error}")
            return null
        }
        val location = Core.at(Core.KIND_ROOT, PathBytes.of(path))
        val handle = NativeBridge.nativeDocOpen(Core.ctx, location, 0)
        if (handle <= 0) return null
        try {
            val size = NativeBridge.nativeDocSize(handle)
            if (size < 0 || size > max) return null
            val out = java.io.ByteArrayOutputStream(size.toInt().coerceAtLeast(16))
            val buf = ByteArray(64 * 1024)
            var offset = 0L
            while (true) {
                val n = NativeBridge.nativeDocRead(handle, offset, buf)
                if (n < 0) return null
                if (n == 0) break
                out.write(buf, 0, n)
                offset += n
                if (offset > max) return null
            }
            return out.toByteArray()
        } finally {
            NativeBridge.nativeDocClose(handle)
        }
    }
}
