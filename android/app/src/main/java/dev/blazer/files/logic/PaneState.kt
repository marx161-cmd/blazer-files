package dev.blazer.files.logic

/**
 * How a pane's current folder survives a recreate.
 *
 * Bytes, never the display string (review F5): a folder named `d\xff` must come
 * back as `d\xff`, not as the U+FFFD look-alike next to it.
 */
object PaneState {

    /**
     * First byte is the location kind (0 local, 2 root, 3 network place), then
     * the path bytes.
     */
    fun saveCurrent(kind: Int, path: PathBytes): ByteArray {
        val out = ByteArray(path.bytes.size + 1)
        out[0] = kind.toByte()
        System.arraycopy(path.bytes, 0, out, 1, path.bytes.size)
        return out
    }

    fun restoreCurrent(saved: ByteArray?): Pair<Int, PathBytes>? {
        if (saved == null || saved.size < 2) return null
        val kind = saved[0].toInt()
        // 0 local, 2 root, 3 a network place.  A NET folder restores as NET: the
        // pane re-derives its place from the path (`placeContaining`), so a
        // folder inside a place is read through that place and never as a local
        // path that merely looks the same.
        if (kind != 0 && kind != 2 && kind != 3) return null
        val path = saved.copyOfRange(1, saved.size)
        if (path[0] != '/'.code.toByte()) return null
        return kind to PathBytes.of(path)
    }
}
