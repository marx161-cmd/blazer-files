package dev.blazer.files.logic

/**
 * Path and tree rules for the picker, kept free of Android types so they can be
 * unit-tested on the JVM (review S2/W6).
 */
object PathRules {

    /**
     * Canonicalise an absolute path taken from an untrusted source
     * (`EXTRA_INITIAL_URI`, an edit-path dialog).  Rejects anything that is not
     * absolute and anything containing `.`/`..` segments: the core rejects
     * `..` too, and a lexical collapse here would differ from the provider's
     * own canonicalisation.
     */
    fun canonicalize(path: String): String? {
        if (!path.startsWith("/")) return null
        // Empty segments are collapsed exactly like the core does (review F11:
        // "/storage/emulated/0//Download" must be the blocked "Download").
        val out = ArrayList<String>(4)
        for (part in path.split('/')) {
            if (part.isEmpty() || part == ".") continue
            if (part == "..") return null
            if (part.indexOf('\u0000') >= 0) return null
            out.add(part)
        }
        return if (out.isEmpty()) "/" else "/" + out.joinToString("/")
    }

    /**
     * The same check on raw bytes, for a path that came from a listing (a name
     * may not be valid UTF-8, so it must never go through a String).
     */
    fun canonicalizeBytes(bytes: ByteArray): ByteArray? {
        if (bytes.isEmpty() || bytes[0] != '/'.code.toByte()) return null
        val slash = '/'.code.toByte()
        val dot = '.'.code.toByte()
        val segments = ArrayList<ByteArray>(4)
        var start = 0
        for (i in 0..bytes.size) {
            if (i == bytes.size || bytes[i] == slash) {
                val len = i - start
                if (len == 0) {
                    // empty segment: collapsed, like the core
                } else if (len == 1 && bytes[start] == dot) {
                    // "." collapsed
                } else if (len == 2 && bytes[start] == dot && bytes[start + 1] == dot) {
                    return null
                } else {
                    val segment = bytes.copyOfRange(start, i)
                    if (segment.contains(0)) return null
                    segments.add(segment)
                }
                start = i + 1
            }
        }
        if (segments.isEmpty()) return byteArrayOf(slash)
        var total = 1
        for (s in segments) total += s.size + 1
        val out = ByteArray(total - 1)
        var p = 0
        for (s in segments) {
            out[p++] = slash
            System.arraycopy(s, 0, out, p, s.size)
            p += s.size
        }
        return out
    }

    /**
     * A document id's relative part must not smuggle `.`/`..` or NUL segments
     * (review S2): the provider would canonicalise them into a different folder.
     */
    fun docIdRelativeOk(rel: String): Boolean {
        if (rel.isEmpty()) return true
        for (part in rel.split('/')) {
            if (part == "." || part == "..") return false
            if (part.indexOf('\u0000') >= 0) return false
        }
        return true
    }

    /** Relative part of a path under the primary volume, or null if outside it. */
    fun primaryRelative(path: String, primary: String = "/storage/emulated/0"): String? {
        val canonical = canonicalize(path) ?: return null
        if (canonical == primary) return ""
        if (!canonical.startsWith("$primary/")) return null
        return canonical.substring(primary.length + 1)
    }

    /**
     * Stock's OPEN_TREE block rule for the shared volume: the volume root,
     * `Download` itself and `Android` itself (plus everything under
     * Android/data|obb|sandbox) are blocked; a normal sub-folder such as
     * `Download/Telegram` is allowed (review W6).
     */
    fun blockedTreeRelative(rel: String): Boolean {
        if (rel.isEmpty()) return true
        if (rel.equals("Download", ignoreCase = true)) return true
        if (rel.equals("Android", ignoreCase = true)) return true
        return restrictedInitialRelative(rel)
    }

    /** `Android/data|obb|sandbox` and everything below it. */
    fun restrictedInitialRelative(rel: String): Boolean {
        val lower = rel.lowercase()
        for (prefix in listOf("android/data", "android/obb", "android/sandbox")) {
            if (lower == prefix || lower.startsWith("$prefix/")) return true
        }
        return false
    }

    /**
     * A path the app must never hand out as a document (its own data dir).
     *
     * The directory has three spellings on the device — the pane's Apps row
     * browses `/data/data/<pkg>`, `ApplicationInfo.dataDir` is
     * `/data/user/0/<pkg>`, and the device-encrypted copy is
     * `/data/user_de/0/<pkg>` — so the guard asks [PathDanger.appDirs] (which
     * derives every alias) instead of comparing one string (review F1: the
     * `/data/data` spelling was passed through to the picker's provider
     * mapping, which happily returned a `root:` id for our own prefs).
     */
    fun isPrivateAppPath(path: String, appDataDir: String?): Boolean {
        if (appDataDir.isNullOrEmpty()) return false
        val canonical = canonicalize(path) ?: return true
        for (dir in PathDanger.appDirs(appDataDir)) {
            if (canonical == dir || canonical.startsWith("$dir/")) return true
        }
        return false
    }
}

/**
 * The provider trust gate of stock DocumentsUI (review S3): exportable, grant
 * capable, and guarded read *and* write by MANAGE_DOCUMENTS.
 */
object ProviderTrust {

    const val MANAGE_DOCUMENTS = "android.permission.MANAGE_DOCUMENTS"

    fun trusted(
        exported: Boolean,
        grantUriPermissions: Boolean,
        readPermission: String?,
        writePermission: String?,
    ): Boolean =
        exported && grantUriPermissions &&
            readPermission == MANAGE_DOCUMENTS &&
            writePermission == MANAGE_DOCUMENTS
}
