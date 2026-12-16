package dev.blazer.files.logic

/**
 * An absolute path as raw bytes.
 *
 * File names are bytes end to end in the core; the UI must never round-trip a
 * name through a `String` on its way to a job (review D2: `a\xff.txt` became
 * `a\uFFFD.txt` and the operation hit a different, real file).  `display` is
 * for the screen only.
 *
 * Equality and hashing are by content, so this can key maps and sets.
 */
class PathBytes(val bytes: ByteArray) {

    val display: String get() = String(bytes, Charsets.UTF_8)

    /** Last segment (raw), empty for `/`. */
    val nameBytes: ByteArray
        get() {
            val b = bytes
            if (b.size <= 1) return ByteArray(0)
            var end = b.size
            while (end > 1 && b[end - 1] == SLASH) end--
            var start = end
            while (start > 0 && b[start - 1] != SLASH) start--
            return b.copyOfRange(start, end)
        }

    val name: String get() = String(nameBytes, Charsets.UTF_8)

    val parent: PathBytes?
        get() {
            val b = bytes
            if (b.size <= 1) return null
            var end = b.size
            while (end > 1 && b[end - 1] == SLASH) end--
            var start = end
            while (start > 0 && b[start - 1] != SLASH) start--
            if (start <= 1) return ROOT
            return PathBytes(b.copyOfRange(0, start - 1))
        }

    fun child(name: ByteArray): PathBytes {
        require(name.isNotEmpty()) { "empty name" }
        require(!name.contains(SLASH) && !name.contains(0)) { "name contains a separator or NUL" }
        val base = if (isRoot) bytes else bytes + SLASH
        val out = ByteArray(base.size + name.size)
        System.arraycopy(base, 0, out, 0, base.size)
        System.arraycopy(name, 0, out, base.size, name.size)
        return PathBytes(out)
    }

    fun child(name: String): PathBytes = child(name.toByteArray(Charsets.UTF_8))

    val isRoot: Boolean get() = bytes.size == 1 && bytes[0] == SLASH

    /**
     * True when this path is `other` or below it, segment-wise.  `/` is `/`
     * too: the root used to be the one path that was not "itself", so every
     * rule built on this (the root row of a saved `/`, the kind opened at `/`)
     * missed the file system root (round 4, Recent -> Device root did nothing).
     */
    fun startsWith(other: PathBytes): Boolean {
        if (bytes.size == other.bytes.size && bytes.contentEquals(other.bytes)) return true
        if (bytes.size <= other.bytes.size) return false
        if (!bytes.copyOfRange(0, other.bytes.size).contentEquals(other.bytes)) return false
        return other.isRoot || bytes[other.bytes.size] == SLASH
    }

    override fun equals(other: Any?): Boolean = other is PathBytes && bytes.contentEquals(other.bytes)

    override fun hashCode(): Int = bytes.contentHashCode()

    override fun toString(): String = display

    companion object {
        private const val SLASH: Byte = '/'.code.toByte()
        val ROOT = PathBytes(byteArrayOf(SLASH))

        fun of(path: String): PathBytes = PathBytes(path.toByteArray(Charsets.UTF_8))

        fun of(bytes: ByteArray): PathBytes = PathBytes(bytes)

        /**
         * A location for the bridge: `tag 0` (local) followed by the path bytes.
         * The only place the tag is added.
         */
        fun localLocationOf(path: PathBytes): ByteArray = tagged(0, path)

        /** Tag 2: the same path, served by `blazer-rootd` as uid 0. */
        fun rootLocationOf(path: PathBytes): ByteArray = tagged(2, path)

        /**
         * Tag 3: a network place.  `spec_len u16 LE`, the SFTP spec, the path.
         * The spec travels with the location so a decoded location is
         * self-describing (see `rust-jni/src/net.rs`).
         */
        fun netLocationOf(spec: String, path: PathBytes): ByteArray {
            val s = spec.toByteArray(Charsets.UTF_8)
            require(s.size <= 0xFFFF) { "place spec too long" }
            val out = ByteArray(3 + s.size + path.bytes.size)
            out[0] = 3
            out[1] = (s.size and 0xFF).toByte()
            out[2] = ((s.size shr 8) and 0xFF).toByte()
            System.arraycopy(s, 0, out, 3, s.size)
            System.arraycopy(path.bytes, 0, out, 3 + s.size, path.bytes.size)
            return out
        }

        /**
         * Tag 4: a path inside an archive.  `outer_len u16 LE`, the archive
         * file's own location (any other tag), then the absolute path inside
         * it (see `rust-jni/src/archive.rs`).
         */
        fun archiveLocationOf(outer: ByteArray, inner: PathBytes): ByteArray {
            require(outer.isNotEmpty() && outer.size <= 0xFFFF) { "bad archive location" }
            require(outer[0].toInt() != 4) { "an archive inside an archive is not browsable" }
            val out = ByteArray(3 + outer.size + inner.bytes.size)
            out[0] = 4
            out[1] = (outer.size and 0xFF).toByte()
            out[2] = ((outer.size shr 8) and 0xFF).toByte()
            System.arraycopy(outer, 0, out, 3, outer.size)
            System.arraycopy(inner.bytes, 0, out, 3 + outer.size, inner.bytes.size)
            return out
        }

        /**
         * The path inside an archive mounted at [mount] for the pane path
         * [path] (`/sd/a.zip/x/y` under `/sd/a.zip` -> `/x/y`; the mount itself
         * -> `/`).  Null when [path] is not [mount] or below it.
         */
        fun innerPath(mount: PathBytes, path: PathBytes): PathBytes? {
            if (path == mount) return ROOT
            if (!path.startsWith(mount)) return null
            val rest = path.bytes.copyOfRange(mount.bytes.size, path.bytes.size)
            return PathBytes(rest)
        }

        fun tagged(tag: Int, path: PathBytes): ByteArray {
            val out = ByteArray(path.bytes.size + 1)
            out[0] = tag.toByte()
            System.arraycopy(path.bytes, 0, out, 1, path.bytes.size)
            return out
        }
    }
}
