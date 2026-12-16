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
     *
     * [tapTicks] (Settings, round 5: "A tap on a file … ticks it") swaps the
     * row and the icon: the row ticks, the icon opens (and still ticks while
     * a selection is active).
     */
    fun tap(
        isDir: Boolean,
        isContainer: Boolean,
        onIcon: Boolean,
        selectionActive: Boolean,
        canOpen: Boolean,
        tapTicks: Boolean = false,
    ): Tap = when {
        isDir -> Tap.FOLDER
        isContainer -> Tap.ARCHIVE
        onIcon != tapTicks -> Tap.TOGGLE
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

    /** The installer's type: it only ever reads, so an APK never carries WRITE. */
    const val APK_MIME = "application/vnd.android.package-archive"

    /**
     * True when the grant of a plain Open / Open with may include WRITE.  The
     * app that receives it is whatever handles the type (a plain tap shows no
     * chooser), so WRITE goes only where the owner's own storage is the target:
     *
     * - [KIND_LOCAL] on the primary shared volume ([onPrimaryStorage] =
     *   `DocUri.isPrimary`, i.e. our `sd` / `dl` roots);
     * - a network place whose transport passed the write round-trip
     *   ([netWrites] = `NetworkGate.allows`), never an Immich place.
     *
     * Never for anything served by the uid-0 daemon ([KIND_ROOT], i.e. the
     * `root:`, `termux:`, `tmp:` and `apps:` roots — `root:` is `/`), never
     * for a SAF host tree or an archive member, and never for an APK.
     */
    fun grantsWrite(
        kind: Int,
        onPrimaryStorage: Boolean,
        netWrites: Boolean,
        immich: Boolean,
        mime: String,
    ): Boolean {
        if (mime.trim().equals(APK_MIME, ignoreCase = true)) return false
        return when (kind) {
            KIND_LOCAL -> onPrimaryStorage
            KIND_NET -> netWrites && !immich
            else -> false
        }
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
