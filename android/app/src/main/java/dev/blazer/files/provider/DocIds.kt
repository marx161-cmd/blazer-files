package dev.blazer.files.provider

import java.util.Base64

/**
 * The document id codec of our own DocumentsProvider (plan
 * `2026-11-29-documents-provider`).
 *
 * A docId names a document by (root, raw relative path), never by a resolved
 * absolute path a caller could steer elsewhere.  Everything here is bytes and
 * pure Kotlin — no Android imports — so the host tests run without
 * Robolectric, and so the same rules can be shared with the picker later.
 *
 * Form (base64url, no padding, over raw bytes):
 *
 * - path roots: `<rootId>:<b64(rel)>`; the root document itself is `<rootId>:`
 * - `apps`: `apps:`, `apps:<b64(pkg)>`, `apps:<b64(pkg)>:<b64(rel)>`
 * - `comrade` is a known root id but not a path root: [decode] rejects it.
 *
 * The decoder is the provider's trust boundary.  It fails closed on an unknown
 * root, malformed base64, and any relative path that starts with `/`, has a
 * `.`/`..` segment or a NUL byte.  It never throws: everything is a [Result].
 */
object DocIds {

    private const val SLASH: Byte = '/'.code.toByte()
    private const val DOT: Byte = '.'.code.toByte()
    private const val NUL: Byte = 0

    /** How a root is reachable.  Phase 1 only publishes [LOCAL]. */
    enum class Kind {
        /** Normal storage, readable by the app itself. */
        LOCAL,

        /** Needs the root backend (uid 0).  Decoded like a path, not served yet. */
        SYSTEM_ROOT,

        /** Synthetic tree (`apps`). */
        SYNTHETIC,

        /** A network place.  Not a path root at all. */
        NETWORK,
    }

    /**
     * @property path absolute UTF-8 path for [Kind.LOCAL]/[Kind.SYSTEM_ROOT],
     *   `null` for synthetic and network roots.
     */
    data class Root(val id: String, val title: String, val kind: Kind, val path: String?)

    /**
     * A decoded document id.  [rel] is the raw path relative to the root
     * (empty for the root itself); [pkg] is set only below `apps`.
     */
    class Doc internal constructor(
        val rootId: String,
        val rel: ByteArray,
        val pkg: String?,
    ) {
        val isRoot: Boolean get() = rel.isEmpty()

        override fun equals(other: Any?): Boolean =
            other is Doc && rootId == other.rootId && pkg == other.pkg && rel.contentEquals(other.rel)

        override fun hashCode(): Int =
            (rootId.hashCode() * 31 + (pkg?.hashCode() ?: 0)) * 31 + rel.contentHashCode()

        override fun toString(): String =
            "Doc($rootId, pkg=$pkg, rel=${rel.size} bytes)"
    }

    // ------------------------------------------------------------------ errors

    /** A decode failure a caller turns into `FileNotFoundException`. */
    sealed class DocIdError(message: String) : Exception(message)

    class UnknownRoot(val rootId: String) : DocIdError("unknown root id: $rootId")

    /** The root exists but has no path form yet (`comrade`). */
    class NotAPathRoot(val rootId: String) : DocIdError("not a path root: $rootId")

    /** Bad base64, wrong field count, or an unsafe relative path. */
    class Malformed(message: String) : DocIdError(message)

    // ------------------------------------------------------------------- roots

    private val ROOTS: List<Root> = listOf(
        Root("sd", "Internal storage", Kind.LOCAL, "/storage/emulated/0"),
        Root("dl", "Download", Kind.LOCAL, "/storage/emulated/0/Download"),
        Root("termux", "Termux home", Kind.SYSTEM_ROOT, "/data/data/com.termux/files/home"),
        Root("apps", "Apps", Kind.SYNTHETIC, null),
        Root("root", "Device root (uid 0)", Kind.SYSTEM_ROOT, "/"),
        Root("tmp", "tmp", Kind.SYSTEM_ROOT, "/data/local/tmp"),
        Root("comrade", "comrade", Kind.NETWORK, null),
    )

    private val byId: Map<String, Root> = ROOTS.associateBy { it.id }

    /** The closed set, in this order. */
    fun roots(): List<Root> = ROOTS

    fun root(id: String): Root? = byId[id]

    // ------------------------------------------------------------------ encode

    /**
     * @throws IllegalArgumentException for an unknown root, a root that is not
     *   a path root, or an unsafe relative path (this is a caller bug, not
     *   untrusted input).
     */
    fun encodePath(rootId: String, rel: ByteArray): String {
        val root = byId[rootId] ?: throw IllegalArgumentException("unknown root id: $rootId")
        if (root.kind == Kind.SYNTHETIC || root.kind == Kind.NETWORK) {
            throw IllegalArgumentException("not a path root: $rootId")
        }
        relProblem(rel)?.let { throw IllegalArgumentException(it) }
        return "$rootId:${b64(rel)}"
    }

    /**
     * @param pkg `null` for the apps root, otherwise the package name.
     * @param rel `null` or empty for the package root.
     * @throws IllegalArgumentException for an unsafe package name or path.
     */
    fun encodeApps(pkg: String?, rel: ByteArray?): String {
        if (pkg == null) {
            require(rel == null || rel.isEmpty()) { "the apps root has no relative path" }
            return "apps:"
        }
        pkgProblem(pkg)?.let { throw IllegalArgumentException(it) }
        val encodedPkg = b64(pkg.toByteArray(Charsets.UTF_8))
        if (rel == null || rel.isEmpty()) return "apps:$encodedPkg"
        relProblem(rel)?.let { throw IllegalArgumentException(it) }
        return "apps:$encodedPkg:${b64(rel)}"
    }

    /**
     * Re-encode a decoded document to its canonical id, for every form: path
     * roots (root document and nested), the apps root, an apps package root and
     * a document inside a package.  The provider publishes ids with this, so a
     * docId it hands out always equal to the one [decode] accepts.
     *
     * @throws IllegalArgumentException for a doc that cannot have an id (a
     *   network root), or an inconsistent `(rootId, pkg)` pair.
     */
    fun encode(doc: Doc): String {
        val root = byId[doc.rootId] ?: throw IllegalArgumentException("unknown root id: ${doc.rootId}")
        return when (root.kind) {
            Kind.SYNTHETIC -> encodeApps(doc.pkg, doc.rel)
            Kind.NETWORK -> throw IllegalArgumentException("not a path root: ${doc.rootId}")
            Kind.LOCAL, Kind.SYSTEM_ROOT -> {
                require(doc.pkg == null) { "path roots carry no package name" }
                encodePath(doc.rootId, doc.rel)
            }
        }
    }

    // ------------------------------------------------------------------ decode

    /** Never throws: every failure is the `Result`'s exception. */
    fun decode(docId: String): Result<Doc> = runCatching { decodeOrThrow(docId) }

    private fun decodeOrThrow(docId: String): Doc {
        val fields = splitFields(docId)
        val rootId = fields[0]
        val root = byId[rootId] ?: throw UnknownRoot(rootId)
        return when (root.kind) {
            Kind.SYNTHETIC -> decodeApps(fields)
            Kind.NETWORK -> throw NotAPathRoot(rootId)
            Kind.LOCAL, Kind.SYSTEM_ROOT -> {
                if (fields.size != 2) throw Malformed("path docId needs exactly two fields")
                val rel = b64decode(fields[1])
                relProblem(rel)?.let { throw Malformed(it) }
                Doc(rootId, rel, null)
            }
        }
    }

    private fun decodeApps(fields: List<String>): Doc {
        if (fields.size == 2 && fields[1].isEmpty()) return Doc("apps", ByteArray(0), null)
        if (fields.size == 2) return Doc("apps", ByteArray(0), decodePkg(fields[1]))
        if (fields.size == 3) {
            val pkg = decodePkg(fields[1])
            val rel = b64decode(fields[2])
            // `apps:<pkg>:` would be a second encoding of the package root.
            if (rel.isEmpty()) throw Malformed("apps: the three-field form needs a relative path")
            relProblem(rel)?.let { throw Malformed(it) }
            return Doc("apps", rel, pkg)
        }
        throw Malformed("apps docId needs two or three fields")
    }

    private fun decodePkg(encoded: String): String {
        val raw = b64decode(encoded)
        if (raw.isEmpty()) throw Malformed("apps: empty package name")
        val pkg = String(raw, Charsets.UTF_8)
        if (!pkg.toByteArray(Charsets.UTF_8).contentEquals(raw)) {
            throw Malformed("apps: package name is not valid UTF-8")
        }
        pkgProblem(pkg)?.let { throw Malformed(it) }
        return pkg
    }

    // ------------------------------------------------------------------- names

    /** Last path segment, UTF-8 with replacement characters for invalid bytes. */
    fun displayName(doc: Doc): String {
        if (doc.pkg != null && doc.rel.isEmpty()) return doc.pkg
        if (doc.rel.isEmpty()) return byId[doc.rootId]?.title ?: doc.rootId
        return String(lastSegment(doc.rel), Charsets.UTF_8)
    }

    /**
     * True when [child] is below [parent] in the same root.  Path comparison is
     * byte-level and on segment boundaries, so `x` is not the parent of `xy`
     * and `/data/local/tmp` does not contain `/data/local/tmpfoo`.
     */
    fun isChild(parent: Doc, child: Doc): Boolean {
        if (parent.rootId != child.rootId) return false
        if (parent.rootId == "apps") {
            if (parent.pkg == null) return child.pkg != null
            if (child.pkg != parent.pkg) return false
        }
        return relChild(parent.rel, child.rel)
    }

    private fun relChild(parentRel: ByteArray, childRel: ByteArray): Boolean {
        if (parentRel.isEmpty()) return childRel.isNotEmpty()
        if (childRel.size <= parentRel.size) return false
        for (i in parentRel.indices) if (parentRel[i] != childRel[i]) return false
        return childRel[parentRel.size] == SLASH
    }

    private fun lastSegment(rel: ByteArray): ByteArray {
        var start = rel.size - 1
        while (start >= 0 && rel[start] != SLASH) start--
        return rel.copyOfRange(start + 1, rel.size)
    }

    // ------------------------------------------------------------- validation

    /** `null` when [rel] is a safe relative path, otherwise the reason. */
    private fun relProblem(rel: ByteArray): String? {
        if (rel.isEmpty()) return null
        if (rel[0] == SLASH) return "relative path starts with '/'"
        for (b in rel) if (b == NUL) return "relative path contains a NUL byte"
        var start = 0
        for (i in 0..rel.size) {
            if (i == rel.size || rel[i] == SLASH) {
                val len = i - start
                if (len == 0) {
                    return if (i == rel.size) "relative path ends with '/'" else "relative path has an empty segment"
                }
                if (len == 1 && rel[start] == DOT) return "'.' segment"
                if (len == 2 && rel[start] == DOT && rel[start + 1] == DOT) return "'..' segment"
                start = i + 1
            }
        }
        return null
    }

    private fun pkgProblem(pkg: String): String? {
        if (pkg.isEmpty()) return "empty package name"
        if (pkg == "." || pkg == "..") return "package name is a directory step"
        for (c in pkg) {
            if (c == '/') return "package name contains '/'"
            if (c == '\u0000') return "package name contains a NUL byte"
        }
        return null
    }

    // ------------------------------------------------------------- base64url

    private val encoder: Base64.Encoder = Base64.getUrlEncoder().withoutPadding()
    private val decoder: Base64.Decoder = Base64.getUrlDecoder()

    private fun b64(bytes: ByteArray): String = encoder.encodeToString(bytes)

    private fun b64decode(text: String): ByteArray {
        // Only the canonical alphabet: no '+', '/', '=' or whitespace.
        for (c in text) {
            val ok = c in 'A'..'Z' || c in 'a'..'z' || c in '0'..'9' || c == '-' || c == '_'
            if (!ok) throw Malformed("base64url expected, found '$c'")
        }
        val raw = try {
            decoder.decode(text)
        } catch (e: IllegalArgumentException) {
            throw Malformed("malformed base64url")
        }
        // The decoder ignores the unused low bits of the final character, so
        // "sd:aa" and "sd:aQ" would otherwise be two ids for one document.
        // Accept exactly the bytes' canonical spelling and nothing else.
        if (b64(raw) != text) throw Malformed("non-canonical base64url")
        return raw
    }

    /**
     * Split on every ':' and keep empty fields: `"apps:"` must stay two fields,
     * not become `["apps"]`.
     */
    private fun splitFields(docId: String): List<String> {
        val out = ArrayList<String>(3)
        var start = 0
        while (true) {
            val idx = docId.indexOf(':', start)
            if (idx < 0) {
                out.add(docId.substring(start))
                return out
            }
            out.add(docId.substring(start, idx))
            start = idx + 1
            if (out.size >= 4) return out
        }
    }
}
