package dev.blazer.files.logic

/**
 * Which files open as folders, which formats the core can write, and the
 * folder name an extract makes.
 *
 * Mirrors `fs-archive`'s `format_of` (by extension, case-insensitive) and the
 * bridge's pack format byte (`rust-jni/src/abi.rs`, `pack_format`): 1 zip,
 * 2 tar, 3 tar.gz, 4 tar.zst.  `.tar.xz`, `.7z` and single `.gz`/`.xz`/`.zst`
 * files are read-only formats: they open and extract, they cannot be made.
 */
object ArchiveFormats {

    /** A format the core can write, with the bridge byte and the extension. */
    enum class Pack(val code: Int, val extension: String, val label: String) {
        ZIP(1, ".zip", "zip"),
        TAR_ZST(4, ".tar.zst", "tar.zst"),
        TAR_GZ(3, ".tar.gz", "tar.gz"),
        TAR(2, ".tar", "tar"),
        ;

        /** Only zip can carry a password, and only to a local destination. */
        val takesPassword: Boolean get() = this == ZIP
    }

    /** Longest first, so `.tar.gz` wins over `.gz`. */
    private val READABLE = listOf(
        ".tar.gz", ".tar.zst", ".tar.xz",
        ".tgz", ".tzst", ".txz",
        ".zip", ".tar", ".7z",
        ".gz", ".xz", ".zst",
    )

    /** True when [name] opens as a folder (its extension is a known archive). */
    fun isArchive(name: String): Boolean = suffixOf(name) != null

    /**
     * Zip files with their own meaning: Android packages (`.apk`, split
     * `.apks`, `.xapk`) and Java archives.  A tap opens them (the installer);
     * the row menu's "Open as archive" browses them through the zip reader
     * (`fs-archive`'s `format_of` reads these suffixes as zip).
     */
    private val ZIP_LIKE = listOf(".apk", ".apks", ".xapk", ".jar")

    fun opensAsZip(name: String): Boolean {
        val lower = name.lowercase()
        return ZIP_LIKE.any { lower.length > it.length && lower.endsWith(it) }
    }

    fun isArchive(name: ByteArray): Boolean = isArchive(String(name, Charsets.UTF_8))

    /** The archive suffix of [name] as written (case kept), or null. */
    private fun suffixOf(name: String): String? {
        val lower = name.lowercase()
        for (s in READABLE) {
            if (lower.length > s.length && lower.endsWith(s)) return name.substring(name.length - s.length)
        }
        return null
    }

    /**
     * The folder an "extract here" makes: the name without its archive
     * suffix (`trip.tar.gz` -> `trip`).  Never empty, never `.`/`..`.
     */
    fun extractFolderName(name: String): String {
        val suffix = suffixOf(name)
        val stem = if (suffix != null) name.substring(0, name.length - suffix.length) else name
        val clean = stem.trim()
        return if (clean.isEmpty() || clean == "." || clean == "..") "extracted" else clean
    }

    /**
     * The archive name a pack proposes: the one item's name, else the
     * folder's, plus the format's extension.
     */
    fun proposedName(base: String, format: Pack): String {
        val b = base.trim().ifEmpty { "archive" }
        return if (b.lowercase().endsWith(format.extension)) b else b + format.extension
    }

    /**
     * [name] with its extension made to match [format]: a name typed for
     * another format (`trip.zip` while tar.gz is chosen) gets the right one.
     */
    fun withExtension(name: String, format: Pack): String {
        val suffix = suffixOf(name)
        val stem = if (suffix != null) name.substring(0, name.length - suffix.length) else name
        return proposedName(stem, format)
    }

    /** The extra bytes of a pack job: the format byte, then the password. */
    fun packExtra(format: Pack, password: String?): ByteArray {
        val pw = password?.takeIf { it.isNotEmpty() }?.toByteArray(Charsets.UTF_8) ?: ByteArray(0)
        return byteArrayOf(format.code.toByte()) + pw
    }
}
