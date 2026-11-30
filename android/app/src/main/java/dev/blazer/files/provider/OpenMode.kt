package dev.blazer.files.provider

/**
 * One `openDocument` mode and the pure rules a writable proxy fd needs
 * (task 3b).  No Android import: the host tests pin the whole table without
 * Robolectric, and `ProviderIo` is the only place that turns these rules into
 * an fd.
 *
 * The six modes are Android's `ContentResolver` mode strings.  Their meanings,
 * and the bridge code each maps to (`nativeDocOpen`'s `mode` argument; see
 * `rust-jni/src/abi.rs`):
 *
 * | mode  | read | write | truncate | append | bridge |
 * |-------|------|-------|----------|--------|--------|
 * | `r`   | yes  | no    | no       | no     | 0      |
 * | `w`   | no   | yes   | yes      | no     | 1      |
 * | `wt`  | no   | yes   | yes      | no     | 1      |
 * | `rw`  | yes  | yes   | no       | no     | 2      |
 * | `wa`  | no   | yes   | no       | yes    | 3      |
 * | `rwt` | yes  | yes   | yes      | no     | 4      |
 *
 * Code 4 exists because `rwt` is read+write *and* truncating, and codes 0-3
 * cannot express that combination.
 *
 * `truncate` is the mode's *intent*, served by a separate `nativeDocTruncate`
 * call the provider makes only after the fd exists (fix round 1 of task 3c: a
 * truncating open that could still fail emptied a file it reported an error
 * for).  The core open never truncates, and a `w` fd's reported size is 0 from
 * the handoff.
 */
internal class OpenMode private constructor(
    val text: String,
    /** The `nativeDocOpen` code. */
    val native: Int,
    val read: Boolean,
    val write: Boolean,
    /**
     * This mode asks for a **truncated** file.  The open does not do it: the
     * provider truncates last, through `nativeDocTruncate` (see [ProviderIo]).
     */
    val truncate: Boolean,
    /** Every write lands at the end; the caller's offset is ignored. */
    val append: Boolean,
) {
    override fun toString(): String = text

    companion object {
        // The bridge contract (blazer_doc_open's `mode` argument).
        const val NATIVE_READ = 0
        const val NATIVE_WRITE = 1
        const val NATIVE_READ_WRITE = 2
        const val NATIVE_APPEND = 3
        const val NATIVE_READ_WRITE_TRUNCATE = 4

        val READ = OpenMode("r", NATIVE_READ, read = true, write = false, truncate = false, append = false)
        val WRITE = OpenMode("w", NATIVE_WRITE, read = false, write = true, truncate = true, append = false)
        val READ_WRITE =
            OpenMode("rw", NATIVE_READ_WRITE, read = true, write = true, truncate = false, append = false)
        val APPEND = OpenMode("wa", NATIVE_APPEND, read = false, write = true, truncate = false, append = true)
        val READ_WRITE_TRUNCATE =
            OpenMode("rwt", NATIVE_READ_WRITE_TRUNCATE, read = true, write = true, truncate = true, append = false)

        /**
         * The six modes this provider serves, or `null` for anything else.  A
         * caller that invents a mode gets a refusal, never the nearest one.
         */
        fun parse(mode: String): OpenMode? = when (mode) {
            "r" -> READ
            "w", "wt" -> WRITE
            "rw" -> READ_WRITE
            "wa" -> APPEND
            "rwt" -> READ_WRITE_TRUNCATE
            else -> null
        }
    }
}

// The mode table, the high-water size and the errno map of a proxy fd live
// here; the row's capability flags (including `FLAG_SUPPORTS_WRITE`) are
// `DocumentOps.documentFlags`, beside the operations they advertise.

/**
 * The size a writable proxy fd reports after `written` bytes were written at
 * `offset`.
 *
 * This is the high-water mark, not a stat: [size] is the size at open, so
 *
 * - a write that ends inside the old size (an interior overwrite, or a partial
 *   one) leaves it unchanged;
 * - a write past it raises it to the end of the write;
 * - an append write grows it by the bytes written, because every append lands
 *   at the end whatever offset the caller passed.
 *
 * A *shrink* is not visible through `onGetSize` until the fd is reopened.
 * Saturating arithmetic: an offset near `Long.MAX_VALUE` must not wrap the
 * reported size negative.
 */
internal fun grownSize(size: Long, offset: Long, written: Int, append: Boolean): Long {
    if (written <= 0) return size
    if (append) {
        return if (size > Long.MAX_VALUE - written) Long.MAX_VALUE else size + written
    }
    val end = if (offset > Long.MAX_VALUE - written) Long.MAX_VALUE else offset + written
    return maxOf(size, end)
}

/**
 * The errno a proxy-fd caller should see for one core error code (the positive
 * `FsErrorKind` numbers; a native call returns them negated).
 *
 * Only the cases where a different errno genuinely helps are mapped; everything
 * else is `EIO` (5), which is what the read path already used.  The numbers are
 * Linux's, stable on Android.
 */
internal fun errnoForCoreCode(code: Int): Int = when (code) {
    1 -> 2 // NotFound -> ENOENT
    6 -> 13 // AccessDenied -> EACCES
    7 -> 30 // ReadOnly -> EROFS
    11 -> 28 // NoSpace -> ENOSPC
    16 -> 110 // Timeout -> ETIMEDOUT
    17 -> 4 // Interrupted -> EINTR
    18 -> 5 // Disconnected -> EIO
    23 -> 16 // Busy -> EBUSY
    else -> 5 // NotSupported, Internal, Io, ... -> EIO
}
