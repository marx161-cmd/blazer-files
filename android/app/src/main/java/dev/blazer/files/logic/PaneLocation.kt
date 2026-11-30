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
) {

    val isRoot: Boolean get() = kind == KIND_ROOT
    val isNet: Boolean get() = kind == KIND_NET

    /** Display form; root locations are marked so a dialog can never hide it. */
    fun label(): String = when {
        isRoot -> "root:${path.display}"
        isNet -> (netSpec ?: "sftp").removePrefix("sftp://") + path.display
        else -> path.display
    }

    fun child(name: ByteArray): PaneLocation = PaneLocation(kind, path.child(name), netSpec)

    /** The bytes the bridge expects for this exact location. */
    fun toBridge(): ByteArray = when (kind) {
        KIND_ROOT -> PathBytes.rootLocationOf(path)
        KIND_NET -> PathBytes.netLocationOf(
            netSpec ?: error("a network location needs its place spec"),
            path,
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

        fun local(path: PathBytes): PaneLocation = PaneLocation(KIND_LOCAL, path)

        fun root(path: PathBytes): PaneLocation = PaneLocation(KIND_ROOT, path)

        fun net(spec: String, path: PathBytes): PaneLocation = PaneLocation(KIND_NET, path, spec)
    }
}
