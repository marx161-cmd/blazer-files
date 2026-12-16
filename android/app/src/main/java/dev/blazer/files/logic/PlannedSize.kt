package dev.blazer.files.logic

/**
 * The planned size of a copy/move (round 4): one poll of the core's
 * pre-scan (`rust-jni/src/job_extras.rs` `prescan_poll`):
 * `state u8 | complete u8 | files u64 | dirs u64 | bytes u64 | unreadable u64`
 * (little endian).  The count is bounded in the core (50,000 entries / 2 s);
 * [complete] false after DONE means it stopped there ("more than").
 */
class PlannedSize(
    val state: Int,
    val complete: Boolean,
    val files: Long,
    val dirs: Long,
    val bytes: Long,
    val unreadable: Long,
) {
    val running: Boolean get() = state == RUNNING

    companion object {
        const val RUNNING = 0
        const val DONE = 1
        const val FAILED = 2
        const val CANCELLED = 3
        const val RECORD_LEN = 34

        /** Null for an unknown session (null bytes) or a short record. */
        fun decode(bytes: ByteArray?): PlannedSize? {
            if (bytes == null || bytes.size < RECORD_LEN) return null
            fun u64(at: Int): Long {
                var v = 0L
                for (i in 7 downTo 0) v = (v shl 8) or (bytes[at + i].toLong() and 0xFF)
                return v
            }
            return PlannedSize(
                bytes[0].toInt() and 0xFF,
                bytes[1].toInt() != 0,
                u64(2),
                u64(10),
                u64(18),
                u64(26),
            )
        }
    }
}
