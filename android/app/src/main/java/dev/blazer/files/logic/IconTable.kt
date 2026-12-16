package dev.blazer.files.logic

import dev.blazer.files.R

/**
 * The ONE table that decides which icon a row, place or action gets.
 *
 * Icons come from the Daemon icon set (GPL-3, see NOTICE) converted to vector
 * drawables by `android/tools/daemon_icons.py`; every name below must exist as
 * `res/drawable/<name>.xml` (a unit test checks that against the source tree).
 *
 * Tint is applied at runtime, never baked in: the phone's two accent colours are
 * teal `#66FFE8` for everything and red `#FF0062` for destructive actions and
 * danger confirmations (`TintRules`).
 */
object IconTable {

    // -- tint -----------------------------------------------------------------

    /** Teal, the phone's primary accent. */
    const val TEAL = 0xFF66FFE8.toInt()

    /** Red, the phone's danger accent. */
    const val RED = 0xFFFF0062.toInt()

    enum class ActionKind { NORMAL, DESTRUCTIVE }

    /** One function for the tint rule, so no view invents its own colour. */
    fun tint(kind: ActionKind): Int = when (kind) {
        ActionKind.NORMAL -> TEAL
        ActionKind.DESTRUCTIVE -> RED
    }

    fun tintForIcon(name: String): Int =
        if (name in DESTRUCTIVE_ICONS) RED else TEAL

    // -- file families --------------------------------------------------------

    /**
     * The MIME families the brief names.  `mime` prefix wins over extension
     * where both exist (a `.txt` that the core reports as `text/html` shows the
     * html icon).
     */
    enum class Family(val drawable: String, val label: String) {
        TEXT("ic_daemon_file_text", "text"),
        IMAGE("ic_daemon_file_image", "image"),
        VIDEO("ic_daemon_file_video", "video"),
        AUDIO("ic_daemon_file_audio", "audio"),
        PDF("ic_daemon_file_pdf", "pdf"),
        ARCHIVE("ic_daemon_file_archive", "archive"),
        EXECUTABLE("ic_daemon_file_exec", "executable"),
        HTML("ic_daemon_file_html", "html"),
        GENERIC("ic_daemon_file_generic", "file"),
    }

    /**
     * MIME prefix -> family.  Checked longest-first so `application/x-7z…` is
     * not caught by a shorter generic `application/` rule.
     */
    private val MIME_TABLE: List<Pair<String, Family>> = listOf(
        "text/html" to Family.HTML,
        "application/xhtml" to Family.HTML,
        "text/xml" to Family.TEXT,
        "application/xml" to Family.TEXT,
        "text/" to Family.TEXT,
        "application/json" to Family.TEXT,
        "application/x-shellscript" to Family.EXECUTABLE,
        "application/x-executable" to Family.EXECUTABLE,
        "application/x-sharedlib" to Family.EXECUTABLE,
        "application/x-pie-executable" to Family.EXECUTABLE,
        "application/vnd.android.package-archive" to Family.ARCHIVE,
        "application/x-deb" to Family.ARCHIVE,
        "application/vnd.debian.binary-package" to Family.ARCHIVE,
        "application/x-rpm" to Family.ARCHIVE,
        "application/zip" to Family.ARCHIVE,
        "application/x-tar" to Family.ARCHIVE,
        "application/gzip" to Family.ARCHIVE,
        "application/x-gzip" to Family.ARCHIVE,
        "application/x-bzip2" to Family.ARCHIVE,
        "application/x-xz" to Family.ARCHIVE,
        "application/zstd" to Family.ARCHIVE,
        "application/x-7z-compressed" to Family.ARCHIVE,
        "application/vnd.rar" to Family.ARCHIVE,
        "application/epub+zip" to Family.ARCHIVE,
        "application/pdf" to Family.PDF,
        "image/" to Family.IMAGE,
        "video/" to Family.VIDEO,
        "audio/" to Family.AUDIO,
        "font/" to Family.GENERIC,
        "application/octet-stream" to Family.GENERIC,
    )

    /** Extension table, one place, complete for the families above. */
    private val EXT_TABLE: Map<String, Family> = buildMap {
        for (e in listOf(
            "txt", "text", "log", "md", "markdown", "rst", "csv", "tsv", "json", "xml",
            "yml", "yaml", "ini", "conf", "toml", "css", "js", "mjs", "c", "h", "cpp",
            "hpp", "go", "rs", "py", "rb", "java", "kt", "kts", "sh", "bash", "zsh",
            "sql", "nfo", "diff", "patch", "org", "tex",
        )) put(e, Family.TEXT)
        for (e in listOf(
            "png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico", "heic", "heif",
            "avif", "tif", "tiff", "raw", "dng", "psd", "xcf",
        )) put(e, Family.IMAGE)
        for (e in listOf(
            "mp4", "m4v", "mkv", "webm", "avi", "mov", "3gp", "mpg", "mpeg", "ts",
            "m2ts", "flv", "wmv", "ogv",
        )) put(e, Family.VIDEO)
        for (e in listOf(
            "mp3", "m4a", "aac", "flac", "ogg", "oga", "opus", "wav", "mid", "midi",
            "wma", "aiff", "ape", "alac",
        )) put(e, Family.AUDIO)
        put("pdf", Family.PDF)
        for (e in listOf(
            "zip", "7z", "tar", "gz", "tgz", "xz", "zst", "rar", "bz2", "apk", "apks",
            "xapk", "apkm", "deb", "rpm", "iso", "jar", "war", "epub", "z",
        )) put(e, Family.ARCHIVE)
        for (e in listOf(
            "exe", "bin", "elf", "so", "sh", "bash", "zsh", "fish", "py", "pl", "rb",
            "appimage", "run", "bat", "cmd", "ps1",
        )) put(e, Family.EXECUTABLE)
        for (e in listOf("html", "htm", "xhtml", "mhtml", "hta")) put(e, Family.HTML)
    }

    /** Families whose icon is decided by a MIME string. */
    val families: List<Family> get() = Family.values().toList()

    fun familyOfMime(mime: String?): Family? {
        if (mime.isNullOrBlank()) return null
        val m = mime.lowercase().substringBefore(';').trim()
        return MIME_TABLE.firstOrNull { m.startsWith(it.first) }?.second
    }

    fun familyOfExtension(extension: String?): Family? =
        extension?.lowercase()?.let { EXT_TABLE[it] }

    /**
     * File icon: the core's MIME name first (it is derived from the same
     * extension table), the extension second, generic last.  Script extensions
     * that the MIME table reports as `text/x-…` are executables on this phone.
     */
    fun familyForFile(mime: String?, extension: String?): Family {
        val byExt = familyOfExtension(extension)
        val byMime = familyOfMime(mime)
        if (byExt == Family.EXECUTABLE && byMime == Family.TEXT) return Family.EXECUTABLE
        if (byMime == Family.TEXT && byExt == Family.HTML) return Family.HTML
        return byMime ?: byExt ?: Family.GENERIC
    }

    fun drawableForFile(mime: String?, extension: String?): Int =
        drawableOf(familyForFile(mime, extension).drawable)

    // -- folders --------------------------------------------------------------

    private val FOLDER_TABLE: List<Pair<Set<String>, String>> = listOf(
        setOf("download", "downloads") to "ic_daemon_folder_download",
        setOf("dcim", "camera") to "ic_daemon_folder_pictures",
        setOf("pictures", "photos", "images") to "ic_daemon_folder_pictures",
        setOf("music", "audio", "podcasts") to "ic_daemon_folder_music",
        setOf("movies", "movie", "video", "videos") to "ic_daemon_folder_videos",
        setOf("documents", "docs", "books") to "ic_daemon_folder_documents",
    )

    fun folderDrawableName(name: String): String =
        FOLDER_TABLE.firstOrNull { name.lowercase() in it.first }?.second
            ?: "ic_daemon_folder"

    fun drawableForFolder(name: String): Int = drawableOf(folderDrawableName(name))

    // -- places ---------------------------------------------------------------

    /** 0 local, 2 root (uid 0), 3 network place. */
    fun drawableForPlace(kind: Int, path: String): Int = when {
        kind == 3 -> drawableOf("ic_daemon_network")
        kind == 2 -> drawableOf("ic_daemon_root")
        path == "/" -> drawableOf("ic_daemon_storage_phone")
        path == "/storage/emulated/0" -> drawableOf("ic_daemon_storage_phone")
        path.startsWith("/storage/") -> drawableOf("ic_daemon_storage_sd")
        path == "/data/data/com.termux/files/home" -> drawableOf("ic_daemon_home")
        path.startsWith("/mnt/") || path.startsWith("/media/") -> drawableOf("ic_daemon_storage_usb")
        else -> drawableOf("ic_daemon_storage_phone")
    }

    // -- actions --------------------------------------------------------------

    enum class Action(val drawable: String, val kind: ActionKind) {
        UP("ic_daemon_up", ActionKind.NORMAL),
        SORT("ic_daemon_sort", ActionKind.NORMAL),
        REFRESH("ic_daemon_refresh", ActionKind.NORMAL),
        NEW_FOLDER("ic_daemon_new_folder", ActionKind.NORMAL),
        NEW_FILE("ic_daemon_new_file", ActionKind.NORMAL),
        COPY("ic_daemon_copy", ActionKind.NORMAL),
        MOVE("ic_daemon_cut", ActionKind.NORMAL),
        PASTE("ic_daemon_paste", ActionKind.NORMAL),
        DELETE("ic_daemon_delete", ActionKind.DESTRUCTIVE),
        RENAME("ic_daemon_rename", ActionKind.NORMAL),
        SEARCH("ic_daemon_search", ActionKind.NORMAL),
        PROPERTIES("ic_daemon_properties", ActionKind.NORMAL),
        SELECT_ALL("ic_daemon_select_all", ActionKind.NORMAL),
        HIDDEN("ic_daemon_hidden", ActionKind.NORMAL),
        PANE_TOGGLE("ic_daemon_pane", ActionKind.NORMAL),
        SETTINGS("ic_daemon_settings", ActionKind.NORMAL),
        CANCEL("ic_daemon_cancel", ActionKind.NORMAL),
        PAUSE("ic_daemon_pause", ActionKind.NORMAL),
        RESUME("ic_daemon_resume", ActionKind.NORMAL),
        REPLACE("ic_daemon_replace", ActionKind.DESTRUCTIVE),
        ADD_PLACE("ic_daemon_network", ActionKind.NORMAL),
        SHARE("ic_daemon_share", ActionKind.NORMAL),
    }

    fun drawableForAction(action: Action): Int = drawableOf(action.drawable)

    fun tintForAction(action: Action): Int = tint(action.kind)

    // -- name -> R.drawable, one resolver -------------------------------------

    private val DRAWABLES: Map<String, Int> = mapOf(
        "ic_daemon_folder" to R.drawable.ic_daemon_folder,
        "ic_daemon_folder_download" to R.drawable.ic_daemon_folder_download,
        "ic_daemon_folder_music" to R.drawable.ic_daemon_folder_music,
        "ic_daemon_folder_pictures" to R.drawable.ic_daemon_folder_pictures,
        "ic_daemon_folder_videos" to R.drawable.ic_daemon_folder_videos,
        "ic_daemon_folder_documents" to R.drawable.ic_daemon_folder_documents,
        "ic_daemon_home" to R.drawable.ic_daemon_home,
        "ic_daemon_root" to R.drawable.ic_daemon_root,
        "ic_daemon_file_text" to R.drawable.ic_daemon_file_text,
        "ic_daemon_file_image" to R.drawable.ic_daemon_file_image,
        "ic_daemon_file_video" to R.drawable.ic_daemon_file_video,
        "ic_daemon_file_audio" to R.drawable.ic_daemon_file_audio,
        "ic_daemon_file_pdf" to R.drawable.ic_daemon_file_pdf,
        "ic_daemon_file_archive" to R.drawable.ic_daemon_file_archive,
        "ic_daemon_file_exec" to R.drawable.ic_daemon_file_exec,
        "ic_daemon_file_html" to R.drawable.ic_daemon_file_html,
        "ic_daemon_file_generic" to R.drawable.ic_daemon_file_generic,
        "ic_daemon_storage_phone" to R.drawable.ic_daemon_storage_phone,
        "ic_daemon_storage_sd" to R.drawable.ic_daemon_storage_sd,
        "ic_daemon_storage_usb" to R.drawable.ic_daemon_storage_usb,
        "ic_daemon_network" to R.drawable.ic_daemon_network,
        "ic_daemon_up" to R.drawable.ic_daemon_up,
        "ic_daemon_sort" to R.drawable.ic_daemon_sort,
        "ic_daemon_refresh" to R.drawable.ic_daemon_refresh,
        "ic_daemon_new_folder" to R.drawable.ic_daemon_new_folder,
        "ic_daemon_new_file" to R.drawable.ic_daemon_new_file,
        "ic_daemon_copy" to R.drawable.ic_daemon_copy,
        "ic_daemon_cut" to R.drawable.ic_daemon_cut,
        "ic_daemon_paste" to R.drawable.ic_daemon_paste,
        "ic_daemon_delete" to R.drawable.ic_daemon_delete,
        "ic_daemon_rename" to R.drawable.ic_daemon_rename,
        "ic_daemon_search" to R.drawable.ic_daemon_search,
        "ic_daemon_properties" to R.drawable.ic_daemon_properties,
        "ic_daemon_select_all" to R.drawable.ic_daemon_select_all,
        "ic_daemon_hidden" to R.drawable.ic_daemon_hidden,
        "ic_daemon_pane" to R.drawable.ic_daemon_pane,
        "ic_daemon_settings" to R.drawable.ic_daemon_settings,
        "ic_daemon_cancel" to R.drawable.ic_daemon_cancel,
        "ic_daemon_pause" to R.drawable.ic_daemon_pause,
        "ic_daemon_resume" to R.drawable.ic_daemon_resume,
        "ic_daemon_replace" to R.drawable.ic_daemon_replace,
        "ic_daemon_share" to R.drawable.ic_daemon_share,
        "ic_daemon_bookmark" to R.drawable.ic_daemon_bookmark,
        "ic_daemon_recent" to R.drawable.ic_daemon_recent,
        "ic_daemon_grid" to R.drawable.ic_daemon_grid,
        "ic_daemon_list" to R.drawable.ic_daemon_list,
    )

    /** Every drawable name this table can produce (used by the completeness test). */
    val drawableNames: List<String>
        get() = DRAWABLES.keys.toList()

    fun drawableOf(name: String): Int =
        DRAWABLES[name] ?: error("no drawable registered for $name")

    /** True when the action may destroy data (drives the red tint and dialogs). */
    fun isDestructive(action: Action): Boolean = action.kind == ActionKind.DESTRUCTIVE

    private val DESTRUCTIVE_ICONS = setOf("ic_daemon_delete", "ic_daemon_replace")
}
