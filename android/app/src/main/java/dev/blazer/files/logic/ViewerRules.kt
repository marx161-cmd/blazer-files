package dev.blazer.files.logic

import java.nio.ByteBuffer
import java.nio.charset.CharacterCodingException
import java.nio.charset.Charset
import java.nio.charset.CodingErrorAction
import java.util.Locale

/**
 * The built-in viewers (2026-12-24): which files a tap opens in Blazer's own
 * picture / text / Markdown viewer, which pictures are the swipe neighbours,
 * which ones are loaded ahead, how text bytes become a string and the size
 * limits.  Android-free so the host tests pin every rule (`ViewerRulesTest`).
 */
object ViewerRules {

    enum class Kind { NONE, IMAGE, TEXT, MARKDOWN }

    /** Pictures the platform decoder reads (BitmapFactory / ImageDecoder). SVG is not one. */
    val IMAGE_EXT: Set<String> = setOf(
        "jpg", "jpeg", "jpe", "jfif", "png", "webp", "gif", "bmp", "heic", "heif", "avif",
    )

    /** The same pictures by type, for a name without a usable extension. */
    private val IMAGE_MIME: Set<String> = setOf(
        "image/jpeg", "image/png", "image/webp", "image/gif", "image/bmp", "image/x-ms-bmp",
        "image/heic", "image/heif", "image/avif",
    )

    val MARKDOWN_EXT: Set<String> = setOf("md", "markdown", "mdown", "mkd", "mkdn")

    /** Plain text, logs, code and config: opened read-only in the text viewer. */
    val TEXT_EXT: Set<String> = setOf(
        "txt", "text", "log", "out", "nfo", "diff", "patch",
        // shaders
        "glsl", "frag", "vert", "comp", "geom", "tesc", "tese", "wgsl", "hlsl",
        // scripts and code
        "sh", "bash", "zsh", "fish", "py", "rs", "kt", "kts", "java", "gradle", "js", "mjs", "cjs", "ts",
        "c", "h", "cc", "cpp", "cxx", "hpp", "hh", "go", "rb", "pl", "lua", "sql", "css", "html", "htm",
        "cmake", "mk",
        // config and data
        "json", "jsonl", "toml", "yml", "yaml", "xml", "ini", "conf", "cfg", "properties", "csv", "tsv",
        "service", "desktop", "srt", "vtt",
    )

    private fun extOf(name: String): String {
        val dot = name.lastIndexOf('.')
        if (dot <= 0 || dot == name.length - 1) return ""
        return name.substring(dot + 1).lowercase(Locale.ROOT)
    }

    /**
     * Which viewer [name] opens in.  The extension decides first; a name the
     * table does not know falls back to [mime] (the core's type): a decodable
     * `image/` type is a picture, any `text/` type is text.  Everything else
     * (videos, audio, PDF, APKs, SVG …) is [Kind.NONE] and keeps opening in
     * another app as before.
     */
    fun kindOf(name: String, mime: String?): Kind {
        val ext = extOf(name)
        if (ext in IMAGE_EXT) return Kind.IMAGE
        if (ext in MARKDOWN_EXT) return Kind.MARKDOWN
        if (ext in TEXT_EXT) return Kind.TEXT
        val m = mime?.trim()?.lowercase(Locale.ROOT) ?: return Kind.NONE
        if (m in IMAGE_MIME) return Kind.IMAGE
        if (m == "text/markdown" || m == "text/x-markdown") return Kind.MARKDOWN
        if (m.startsWith("text/")) return Kind.TEXT
        return Kind.NONE
    }

    /** True when a picture may be animated (GIF / WebP): the current one is decoded as an animation. */
    fun mayAnimate(name: String): Boolean = extOf(name) == "gif" || extOf(name) == "webp"

    /** One row of the pane, as far as the neighbour rule needs it. */
    class Candidate(
        val parent: PathBytes?,
        val path: PathBytes,
        val isDir: Boolean,
        val name: String,
        val mime: String?,
    )

    /** The pictures of one folder in pane order, and where the tapped one is among them. */
    class Group(val indices: List<Int>, val position: Int)

    /**
     * The swipe neighbours of the tapped picture [tapped]: every picture row in
     * [rows] (the pane's own rows, in the order it shows them, so its sort,
     * filter and hidden-files state) whose folder is the tapped picture's
     * folder.  Other folders' rows that are open in the tree are not part of
     * it.  `indices` point into [rows]; null when [tapped] is not a picture row.
     */
    fun imageGroup(rows: List<Candidate>, tapped: PathBytes): Group? {
        val at = rows.indexOfFirst { !it.isDir && it.path == tapped }
        if (at < 0) return null
        val folder = rows[at].parent
        if (kindOf(rows[at].name, rows[at].mime) != Kind.IMAGE) return null
        val out = ArrayList<Int>()
        var position = 0
        val seen = HashSet<PathBytes>()
        for ((i, r) in rows.withIndex()) {
            if (r.isDir || r.parent != folder) continue
            if (kindOf(r.name, r.mime) != Kind.IMAGE) continue
            // A search can list the same file twice; the viewer shows it once.
            if (!seen.add(r.path)) continue
            if (i == at) position = out.size
            out.add(i)
        }
        return Group(out, position)
    }

    /**
     * The pictures to have ready, in the order to load them: the current one,
     * then the next, then the previous (the usual swipe direction first).
     * No wrap-around: the first and last pictures have one neighbour.
     */
    fun loadOrder(position: Int, size: Int): List<Int> {
        if (size <= 0 || position !in 0 until size) return emptyList()
        val out = ArrayList<Int>(3)
        out.add(position)
        if (position + 1 < size) out.add(position + 1)
        if (position - 1 >= 0) out.add(position - 1)
        return out
    }

    /** True while picture [index] is worth keeping (decoded or as a cache copy): two either side. */
    fun keep(index: Int, position: Int): Boolean = kotlin.math.abs(index - position) <= KEEP_RADIUS

    const val KEEP_RADIUS = 2

    /** A picture bigger than this is not copied for viewing (it would fill the cache). */
    const val IMAGE_MAX_BYTES: Long = 256L * 1024 * 1024

    /** The text viewer reads the first this-many bytes; above it the rest is left out with a note. */
    const val TEXT_MAX_BYTES: Int = 4 * 1024 * 1024

    /** Markdown above this is shown as plain text (rendering it would freeze the page). */
    const val MARKDOWN_RENDER_MAX_CHARS: Int = 1024 * 1024

    /**
     * "Copy all" puts at most this many characters on the clipboard: the
     * clipboard travels through one binder call (~1 MB, UTF-16), and a bigger
     * clip fails as a whole.
     */
    const val COPY_MAX_CHARS: Int = 200_000

    /** The decoded text and the encoding that produced it. */
    class Decoded(val text: String, val charset: String, val lossy: Boolean)

    /**
     * Text bytes to a string, after twig's TextCodec order without its
     * settings page: a BOM wins (UTF-8, UTF-16 LE/BE); then strict UTF-8 (when
     * the read was [truncated], up to three bytes of a character our cut split
     * are dropped); then strict windows-1252; then ISO-8859-1, which reads any
     * byte.  The result is never empty of meaning: the ASCII part always reads.
     */
    fun decode(bytes: ByteArray, len: Int = bytes.size, truncated: Boolean = false): Decoded {
        val n = len.coerceIn(0, bytes.size)
        if (n >= 3 && bytes[0] == 0xEF.toByte() && bytes[1] == 0xBB.toByte() && bytes[2] == 0xBF.toByte()) {
            strictWithCut(bytes, 3, n - 3, Charsets.UTF_8, truncated)?.let { return Decoded(it, "UTF-8", false) }
            return Decoded(String(bytes, 3, n - 3, Charsets.UTF_8), "UTF-8", true)
        }
        if (n >= 2 && bytes[0] == 0xFF.toByte() && bytes[1] == 0xFE.toByte()) {
            val m = if (truncated) (n - 2) and 1.inv() else n - 2
            return Decoded(String(bytes, 2, m, Charsets.UTF_16LE), "UTF-16LE", false)
        }
        if (n >= 2 && bytes[0] == 0xFE.toByte() && bytes[1] == 0xFF.toByte()) {
            val m = if (truncated) (n - 2) and 1.inv() else n - 2
            return Decoded(String(bytes, 2, m, Charsets.UTF_16BE), "UTF-16BE", false)
        }
        strictWithCut(bytes, 0, n, Charsets.UTF_8, truncated)?.let { return Decoded(it, "UTF-8", false) }
        val cp1252 = runCatching { Charset.forName("windows-1252") }.getOrNull()
        if (cp1252 != null) strict(bytes, 0, n, cp1252)?.let { return Decoded(it, "windows-1252", false) }
        return Decoded(String(bytes, 0, n, Charsets.ISO_8859_1), "ISO-8859-1", false)
    }

    private fun strictWithCut(bytes: ByteArray, off: Int, len: Int, cs: Charset, truncated: Boolean): String? {
        strict(bytes, off, len, cs)?.let { return it }
        if (!truncated) return null
        for (cut in 1..minOf(3, len)) strict(bytes, off, len - cut, cs)?.let { return it }
        return null
    }

    private fun strict(bytes: ByteArray, off: Int, len: Int, cs: Charset): String? = try {
        cs.newDecoder()
            .onMalformedInput(CodingErrorAction.REPORT)
            .onUnmappableCharacter(CodingErrorAction.REPORT)
            .decode(ByteBuffer.wrap(bytes, off, len))
            .toString()
    } catch (_: CharacterCodingException) {
        null
    }

    /**
     * Where the text viewer cuts [text] into blocks (start offsets, ascending,
     * first 0): one block per list row, so a long file lays out only the rows
     * on screen.  A block ends after the first line break at or past [target]
     * characters; a line longer than [hardMax] is cut there.  Never splits a
     * surrogate pair.
     */
    fun blocks(text: String, target: Int = 4096, hardMax: Int = 16384): IntArray {
        if (text.isEmpty()) return intArrayOf(0)
        val out = ArrayList<Int>()
        var start = 0
        while (start < text.length) {
            out.add(start)
            if (text.length - start <= target) break
            val nl = text.indexOf('\n', start + target)
            var end = if (nl < 0 || nl - start >= hardMax) start + hardMax else nl + 1
            if (end >= text.length) break
            if (end > start && Character.isHighSurrogate(text[end - 1])) end++
            start = end
        }
        return out.toIntArray()
    }

    /** The text "Copy all" puts on the clipboard, and whether it had to be cut. */
    fun copyText(text: String): Pair<String, Boolean> {
        if (text.length <= COPY_MAX_CHARS) return text to false
        var end = COPY_MAX_CHARS
        if (Character.isHighSurrogate(text[end - 1])) end--
        return text.substring(0, end) to true
    }

    /** The title line of the picture viewer: "3 / 41". */
    fun positionLabel(position: Int, size: Int): String = "${position + 1} / $size"
}
