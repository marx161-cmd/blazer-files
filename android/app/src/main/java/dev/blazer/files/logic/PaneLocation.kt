package dev.blazer.files.logic

/**
 * A location as ONE value: which backend serves it and the path bytes.
 *
 * Review R3: a path must never be combined with a kind taken from somewhere
 * else (the single-pane copy used the destination path with the *source*
 * pane's kind).
 *
 * For a network place the SFTP spec belongs to the location too: it is what the
 * bridge puts into tag 3, and two panes on different places must not share it.
 */
class PaneLocation(
    val kind: Int,
    val path: PathBytes,
    /** Only for [KIND_NET]: `sftp://user@host:port`. */
    val netSpec: String? = null,
    /**
     * Only for [KIND_ARCHIVE]: the archive file's own bridge location and the
     * pane path it is mounted at (the archive file's path).
     */
    val archiveOuter: ByteArray? = null,
    val archiveMount: PathBytes? = null,
) {

    val isRoot: Boolean get() = kind == KIND_ROOT
    val isNet: Boolean get() = kind == KIND_NET
    val isArchive: Boolean get() = kind == KIND_ARCHIVE

    /** An Immich place (`immich://` spec). */
    val isImmich: Boolean get() = isNet && netSpec?.startsWith("immich://") == true

    /**
     * Archives are read-only: nothing may be created, moved or pasted into one.
     * An Immich place takes copies only where they become uploads or albums
     * ([ImmichRules.acceptsPaste]).
     */
    val isReadOnly: Boolean get() = isArchive || (isImmich && !ImmichRules.acceptsPaste(path.display))

    /** Display form; root locations are marked so a dialog can never hide it. */
    fun label(): String = when {
        isRoot -> "root:${path.display}"
        isNet -> (netSpec ?: "sftp").removePrefix("sftp://").removePrefix("immich://api@") + path.display
        else -> path.display
    }

    fun child(name: ByteArray): PaneLocation =
        PaneLocation(kind, path.child(name), netSpec, archiveOuter, archiveMount)

    /** The bytes the bridge expects for this exact location. */
    fun toBridge(): ByteArray = when (kind) {
        KIND_ROOT -> PathBytes.rootLocationOf(path)
        KIND_NET -> PathBytes.netLocationOf(
            netSpec ?: error("a network location needs its place spec"),
            path,
        )
        KIND_ARCHIVE -> PathBytes.archiveLocationOf(
            archiveOuter ?: error("an archive location needs its archive file"),
            PathBytes.innerPath(archiveMount ?: error("an archive location needs its mount"), path)
                ?: error("${path.display} is not inside its archive"),
        )
        else -> PathBytes.localLocationOf(path)
    }

    override fun equals(other: Any?): Boolean =
        other is PaneLocation && kind == other.kind && path == other.path && netSpec == other.netSpec

    override fun hashCode(): Int = 31 * (31 * kind + path.hashCode()) + (netSpec?.hashCode() ?: 0)

    override fun toString(): String = label()

    companion object {
        const val KIND_LOCAL = 0
        const val KIND_ROOT = 2
        const val KIND_NET = 3
        const val KIND_ARCHIVE = 4

        fun local(path: PathBytes): PaneLocation = PaneLocation(KIND_LOCAL, path)

        fun root(path: PathBytes): PaneLocation = PaneLocation(KIND_ROOT, path)

        fun net(spec: String, path: PathBytes): PaneLocation = PaneLocation(KIND_NET, path, spec)

        fun archive(outer: ByteArray, mount: PathBytes, path: PathBytes): PaneLocation =
            PaneLocation(KIND_ARCHIVE, path, null, outer, mount)

        /**
         * Which backend serves [path] in a pane: inside an open archive, the
         * archive; on a network place, the place; else the kind of the opened
         * root row whose path is the longest prefix of [path] (`/` opened as
         * Root (uid 0) is root, `/` opened as Device root is local); local
         * when no opened root covers it.
         */
        fun kindAt(path: PathBytes, inArchive: Boolean, onNetPlace: Boolean, openedRoots: Map<PathBytes, Int>): Int {
            if (inArchive) return KIND_ARCHIVE
            if (onNetPlace) return KIND_NET
            var best: PathBytes? = null
            for (key in openedRoots.keys) {
                if (!path.startsWith(key)) continue
                if (best == null || key.bytes.size > best.bytes.size) best = key
            }
            return best?.let { openedRoots[it] } ?: KIND_LOCAL
        }
    }
}
