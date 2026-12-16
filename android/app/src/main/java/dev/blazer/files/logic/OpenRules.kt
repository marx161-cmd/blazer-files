package dev.blazer.files.logic

import java.util.Locale

/**
 * Open / Open with / Share in the browser: what a tap does, which MIME type an
 * intent carries, which grants it may carry.  Android-free so the host tests
 * pin every rule.
 *
 * Location kinds are `Core`'s numbers (0 local, 1 SAF host tree, 2 uid 0,
 * 3 network place, 4 inside an archive), duplicated here as constants because
 * `Core` cannot be loaded on the host; `OpenRulesTest` pins them.
 */
object OpenRules {

    const val KIND_LOCAL = 0
    const val KIND_HOST = 1
    const val KIND_ROOT = 2
    const val KIND_NET = 3
    const val KIND_ARCHIVE = 4

    const val OCTET_STREAM = "application/octet-stream"

    /** What one tap on a browser row does (the picker has its own rules). */
    enum class Tap {
        /** Expand / collapse a folder (unchanged). */
        FOLDER,

        /** Open / close an archive as a folder (unchanged). */
        ARCHIVE,

        /** Tick or untick the row. */
        TOGGLE,

        /** Hand the file to another app (ACTION_VIEW). */
        OPEN,
    }

    /**
     * The browser's tap rule (round 1, 2026-12-16):
     *
     * - folders and archives keep their tap (expand / open as folder), on the
     *   icon too;
     * - a tap on a file's **icon** ticks it;
     * - a tap elsewhere on a file opens it while nothing is ticked, and ticks
     *   it while a selection is active (twig's "tap rows to select");
     * - a file that cannot be opened (inside an archive) is ticked instead.
     */
    fun tap(
        isDir: Boolean,
        isContainer: Boolean,
        onIcon: Boolean,
        selectionActive: Boolean,
        canOpen: Boolean,
    ): Tap = when {
        isDir -> Tap.FOLDER
        isContainer -> Tap.ARCHIVE
        onIcon -> Tap.TOGGLE
        selectionActive -> Tap.TOGGLE
        !canOpen -> Tap.TOGGLE
        else -> Tap.OPEN
    }

    /** True when a file of [kind] can be handed to another app at all. */
    fun canOpenKind(kind: Int): Boolean = kind != KIND_ARCHIVE

    /**
     * The MIME type of [name] by its extension, exactly as our provider reports
     * it (`BlazerDocumentsProvider.mimeOfName`): no extension, a leading dot
     * only or a trailing dot is octet-stream, otherwise [byExtension] (the
     * platform's `MimeTypeMap`) on the lower-cased extension, else
     * octet-stream.
     */
    fun mimeOf(name: String, byExtension: (String) -> String?): String {
        val dot = name.lastIndexOf('.')
        if (dot <= 0 || dot == name.length - 1) return OCTET_STREAM
        val ext = name.substring(dot + 1).lowercase(Locale.ROOT)
        return byExtension(ext) ?: OCTET_STREAM
    }

    /**
     * True when the grant may include WRITE: only where our provider's row for
     * the file advertises `FLAG_SUPPORTS_WRITE` — local storage and the root
     * daemon always, a network place only once its transport passed the write
     * round-trip ([netWrites] = `NetworkGate.allows`), an Immich file never.
     * Another provider's document (a SAF host tree) is never granted WRITE.
     */
    fun grantsWrite(kind: Int, netWrites: Boolean, immich: Boolean): Boolean = when (kind) {
        KIND_LOCAL, KIND_ROOT -> true
        KIND_NET -> netWrites && !immich
        else -> false
    }

    /**
     * Why the ticked entries cannot be shared, or null.  Files only: a folder
     * has no single stream to send; files inside an archive have no document.
     */
    fun shareProblem(isDir: List<Boolean>, kinds: List<Int>): String? = when {
        isDir.isEmpty() -> "Nothing selected"
        isDir.any { it } -> "Folders cannot be shared"
        kinds.any { !canOpenKind(it) } -> "Files inside an archive cannot be shared"
        else -> null
    }

    /**
     * The one type an ACTION_SEND(_MULTIPLE) carries: the common type when all
     * agree, the family with a `*` subtype when only the family agrees
     * (`image/` + `*`), anything (`*` + `/` + `*`) otherwise.
     */
    fun commonMime(mimes: List<String>): String {
        if (mimes.isEmpty()) return "*/*"
        val first = mimes[0].lowercase(Locale.ROOT)
        if (mimes.all { it.lowercase(Locale.ROOT) == first }) return first
        val family = first.substringBefore('/')
        if (family.isNotEmpty() && mimes.all { it.lowercase(Locale.ROOT).substringBefore('/') == family }) {
            return "$family/*"
        }
        return "*/*"
    }
}
