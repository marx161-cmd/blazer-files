package dev.blazer.files.wire

import java.nio.ByteBuffer
import java.nio.ByteOrder

// ---------------------------------------------------------------------------
// 7.5.2 job snapshot

/** One 128-byte progress snapshot. */
class JobSnapshot private constructor(private val bytes: ByteArray) {
    private val b = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)

    val jobId: Long get() = b.getLong(0)
    val seq: Long get() = b.getLong(8)
    val kind: Int get() = bytes[16].toInt() and 0xFF
    val state: Int get() = bytes[17].toInt() and 0xFF
    val phase: Int get() = bytes[18].toInt() and 0xFF
    val flags: Int get() = bytes[19].toInt() and 0xFF
    val questionId: Int get() = b.getInt(20)
    val filesTotal: Long get() = b.getLong(24)
    val filesDone: Long get() = b.getLong(32)
    val bytesTotal: Long get() = b.getLong(40)
    val bytesDone: Long get() = b.getLong(48)
    val skipped: Long get() = b.getLong(56)
    val errors: Long get() = b.getLong(64)
    val startedMs: Long get() = b.getLong(72)
    val rateBps: Long get() = b.getLong(80)
    val currentNameOff: Int get() = b.getInt(88)
    val currentNameLen: Int get() = b.getInt(92)
    val lastErrorCode: Int get() = b.getInt(96)

    val isCancellable: Boolean get() = flags and FLAG_CANCELLABLE != 0
    val isPaused: Boolean get() = flags and FLAG_PAUSED != 0
    val hasQuestion: Boolean get() = flags and FLAG_HAS_QUESTION != 0
    val hasResults: Boolean get() = flags and FLAG_HAS_RESULTS != 0
    val isIndeterminate: Boolean get() = flags and FLAG_INDETERMINATE != 0
    val isFinished: Boolean get() = state == STATE_DONE || state == STATE_FAILED || state == STATE_CANCELLED

    companion object {
        const val LEN = 128
        const val SNAPSHOTS_MAGIC = 0x324A4C42 // 'BLJ2'
        const val SNAPSHOTS_HEADER = 16
        const val JOB_COPY = 1
        const val JOB_MOVE = 2
        const val JOB_DELETE = 3
        const val JOB_RENAME = 4
        const val JOB_MKDIR = 5
        const val JOB_CREATE_FILE = 6
        const val JOB_PACK = 7
        const val JOB_EXTRACT = 8
        const val JOB_RUN_PLAN = 9

        const val STATE_QUEUED = 0
        const val STATE_SCANNING = 1
        const val STATE_RUNNING = 2
        const val STATE_AWAITING_ANSWER = 3
        const val STATE_DONE = 4
        const val STATE_FAILED = 5
        const val STATE_CANCELLED = 6

        const val PHASE_NONE = 0
        const val PHASE_SCAN = 1
        const val PHASE_TRANSFER = 2
        const val PHASE_CLEANUP = 3

        const val FLAG_CANCELLABLE = 1
        const val FLAG_PAUSED = 1 shl 1
        const val FLAG_HAS_QUESTION = 1 shl 2
        const val FLAG_HAS_RESULTS = 1 shl 3
        const val FLAG_INDETERMINATE = 1 shl 4

        fun decode(bytes: ByteArray): JobSnapshot? =
            if (bytes.size < LEN) null else JobSnapshot(bytes)

        /**
         * All records of `nativeJobSnapshots()` plus each job's current name.
         *
         * The buffer is `'BLJ2'`, a u32 record count, the header length, then
         * the records, then the name arena (review C2).  Nothing after the
         * declared count is ever read as a record.
         */
        fun decodeAllWithNames(bytes: ByteArray): List<Pair<JobSnapshot, String>> {
            val split = split(bytes) ?: return emptyList()
            val out = ArrayList<Pair<JobSnapshot, String>>(split.records.size)
            for (snap in split.records) {
                out.add(snap to nameOf(snap, bytes, split.arenaStart))
            }
            return out
        }

        /** The records only; the name arena is ignored. */
        fun decodeAll(bytes: ByteArray): List<JobSnapshot> = split(bytes)?.records ?: emptyList()

        private class Split(val records: List<JobSnapshot>, val arenaStart: Int)

        private fun split(bytes: ByteArray): Split? {
            if (bytes.size < SNAPSHOTS_HEADER) return null
            val b = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)
            if (b.getInt(0) != SNAPSHOTS_MAGIC) return null
            val count = b.getInt(4)
            val header = b.getInt(8)
            if (count < 0 || header < SNAPSHOTS_HEADER) return null
            val recordsEnd = header.toLong() + count.toLong() * LEN
            if (recordsEnd > bytes.size) return null
            val out = ArrayList<JobSnapshot>(count)
            for (i in 0 until count) {
                val off = header + i * LEN
                val snap = JobSnapshot(bytes.copyOfRange(off, off + LEN))
                // Never trust a decoded id: a zero/negative id is not a job.
                if (snap.jobId <= 0) continue
                out.add(snap)
            }
            return Split(out, recordsEnd.toInt())
        }

        private fun nameOf(snap: JobSnapshot, bytes: ByteArray, arenaStart: Int): String {
            val start = snap.currentNameOff.toLong()
            val len = snap.currentNameLen.toLong()
            if (len <= 0) return ""
            if (start < arenaStart.toLong() || start + len > bytes.size) return ""
            return String(bytes, start.toInt(), len.toInt(), Charsets.UTF_8)
        }
    }
}

// ---------------------------------------------------------------------------
// 7.5.3 question

class QuestionRecord(
    val questionId: Int,
    val kind: Int,
    val allowedAnswers: Int,
    val srcName: String,
    val dstName: String,
    val suggestedName: String,
    val errorCode: Int,
    val errorMessage: String,
    val hasDst: Boolean,
    val srcKind: Int,
    val srcSize: Long,
    val dstKind: Int,
    val dstSize: Long,
    val srcMtimeNs: Long? = null,
    val dstMtimeNs: Long? = null,
) {
    fun allows(bit: Int): Boolean = allowedAnswers and bit != 0

    companion object {
        const val Q_CONFLICT = 1
        const val Q_INTO_ITSELF = 2
        const val Q_OVER_ITSELF = 3
        const val Q_ERROR = 4
        const val Q_USER_ACTION = 5

        const val A_REPLACE = 1
        const val A_MERGE = 1 shl 1
        const val A_SKIP = 1 shl 2
        const val A_RENAME = 1 shl 3
        const val A_KEEP_BOTH = 1 shl 4
        const val A_RETRY = 1 shl 5
        const val A_CANCEL = 1 shl 6
        const val A_USER_ACTION_DONE = 1 shl 7
        const val A_REMOUNT = 1 shl 8

        const val A_CONFLICT_ALL =
            A_REPLACE or A_MERGE or A_SKIP or A_RENAME or A_KEEP_BOTH or A_CANCEL
        const val A_ERROR_ALL = A_RETRY or A_SKIP or A_CANCEL or A_REMOUNT

        fun decode(bytes: ByteArray): QuestionRecord? {
            if (bytes.size < 204) return null
            val b = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)
            var p = 0
            val id = b.getInt(p); p += 4
            val kind = bytes[p].toInt() and 0xFF; p += 1
            val allowed = b.getShort(p).toInt() and 0xFFFF; p += 2
            val hasDst = bytes[p].toInt() != 0; p += 1
            val errorCode = b.getInt(p); p += 4
            val src = p to (p + 96); p += 96
            val dst = p to (p + 96); p += 96

            fun blob(): String {
                if (p + 4 > bytes.size) return ""
                val len = b.getInt(p); p += 4
                if (len < 0 || p + len > bytes.size) return ""
                val s = String(bytes, p, len, Charsets.UTF_8)
                p += len
                return s
            }

            val errorMessage = blob()
            val suggested = blob()
            blob() // action payload: unused until archives/passwords arrive
            val srcName = blob()
            val dstName = blob()

            fun kindAt(range: Pair<Int, Int>): Int = bytes[range.first + 16].toInt() and 0xFF
            fun sizeAt(range: Pair<Int, Int>): Long = b.getLong(range.first + 32)
            fun mtimeAt(range: Pair<Int, Int>): Long? =
                b.getLong(range.first + 40).takeIf { it != Long.MIN_VALUE }

            return QuestionRecord(
                questionId = id,
                kind = kind,
                allowedAnswers = allowed,
                srcName = srcName,
                dstName = dstName,
                suggestedName = suggested,
                errorCode = errorCode,
                errorMessage = errorMessage,
                hasDst = hasDst,
                srcKind = kindAt(src),
                srcSize = sizeAt(src),
                dstKind = if (hasDst) kindAt(dst) else 0,
                dstSize = if (hasDst) sizeAt(dst) else 0,
                srcMtimeNs = mtimeAt(src),
                dstMtimeNs = if (hasDst) mtimeAt(dst) else null,
            )
        }
    }
}

// ---------------------------------------------------------------------------
// Properties record (BLP1)

class PropertiesRecord private constructor(val bytes: ByteArray) {
    private val b = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)

    /** The same 96-byte entry record the listing uses, plus the name blob. */
    val name: String = run {
        if (bytes.size < 164) return@run ""
        val len = b.getInt(160)
        if (len < 0 || 164 + len > bytes.size) "" else String(bytes, 164, len, Charsets.UTF_8)
    }
    val entry: EntryView = EntryView(bytes.copyOfRange(8, 104), name)

    val isDir: Boolean get() = b.getShort(6).toInt() and FLAG_DIR != 0
    val isRecursive: Boolean get() = b.getShort(6).toInt() and FLAG_RECURSIVE != 0
    val ctimeNs: Long? get() = b.getLong(104).takeIf { it != Long.MIN_VALUE }
    val nlink: Int? get() = b.getInt(112).takeIf { it != -1 }
    val files: Long get() = b.getLong(120)
    val dirs: Long get() = b.getLong(128)
    val apparent: Long get() = b.getLong(136)
    val allocated: Long get() = b.getLong(144)
    val errors: Long get() = b.getLong(152)

    companion object {
        const val LEN = 160
        const val FLAG_DIR = 1
        const val FLAG_RECURSIVE = 1 shl 1
        const val MAGIC = 0x31504C42 // 'BLP1'

        fun decode(bytes: ByteArray): PropertiesRecord? =
            if (bytes.size < LEN || ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN).getInt(0) != MAGIC) null
            else PropertiesRecord(bytes)
    }
}

// ---------------------------------------------------------------------------
// Watch diff batch (BLD1)

class WatchDiff(val kind: Int, val name: String, val entry: EntryView?)

class WatchDiffBatch private constructor(val diffs: List<WatchDiff>, val overflow: Boolean, val ended: Boolean) {
    companion object {
        const val MAGIC = 0x31444C42 // 'BLD1'
        const val ADDED = 1
        const val REMOVED = 2
        const val CHANGED = 3

        fun decode(bytes: ByteArray): WatchDiffBatch? {
            if (bytes.size < 12) return null
            val b = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)
            if (b.getInt(0) != MAGIC) return null
            val flags = b.getShort(6).toInt() and 0xFFFF
            val count = b.getInt(8)
            var p = 12
            val out = ArrayList<WatchDiff>(count)
            for (i in 0 until count) {
                if (p + 108 > bytes.size) break
                val kind = bytes[p].toInt() and 0xFF
                val nameLen = b.getInt(p + 4)
                if (nameLen < 0) break
                val linkLen = b.getInt(p + 104)
                val nameStart = p + 108
                val nameEnd = nameStart + nameLen
                if (nameEnd > bytes.size) break
                val name = String(bytes, nameStart, nameLen, Charsets.UTF_8)
                val entry = if (kind == REMOVED) null else EntryView(bytes.copyOfRange(p + 8, p + 104), name)
                p = nameEnd + linkLen
                out.add(WatchDiff(kind, name, entry))
            }
            return WatchDiffBatch(out, flags and 1 != 0, flags and 2 != 0)
        }
    }
}

// ---------------------------------------------------------------------------
// Changed-path batch (fs-jobs handle::take_results)

class PathChange(val kind: Int, val path: String, val other: String?)

object ChangedPaths {
    const val CREATED = 1
    const val REMOVED = 2
    const val RENAMED = 3

    fun decode(bytes: ByteArray): List<PathChange> {
        if (bytes.size < 4) return emptyList()
        val b = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)
        val count = b.getInt(0)
        var p = 4
        val out = ArrayList<PathChange>(count)
        for (i in 0 until count) {
            if (p + 1 > bytes.size) break
            val kind = bytes[p].toInt() and 0xFF
            p += 1
            fun take(): String {
                if (p + 4 > bytes.size) return ""
                val len = b.getInt(p)
                p += 4
                if (len < 0 || p + len > bytes.size) return ""
                val s = String(bytes, p, len, Charsets.UTF_8)
                p += len
                return s
            }
            val path = take()
            val other = take()
            out.add(PathChange(kind, path, other.ifEmpty { null }))
        }
        return out
    }
}

// ---------------------------------------------------------------------------
// MIME table

/** Extension → MIME, for rows built outside the core (SAF trees, picker checks). */
object MimeGuess {
    fun of(name: String): String {
        val ext = name.substringAfterLast('.', "").lowercase()
        return when (ext) {
            "jpg", "jpeg" -> "image/jpeg"
            "png" -> "image/png"
            "gif" -> "image/gif"
            "webp" -> "image/webp"
            "heic" -> "image/heic"
            "avif" -> "image/avif"
            "bmp" -> "image/bmp"
            "svg" -> "image/svg+xml"
            "mp4" -> "video/mp4"
            "mkv" -> "video/x-matroska"
            "webm" -> "video/webm"
            "avi" -> "video/x-msvideo"
            "mov" -> "video/quicktime"
            "3gp" -> "video/3gpp"
            "mp3" -> "audio/mpeg"
            "flac" -> "audio/flac"
            "wav" -> "audio/x-wav"
            "ogg", "opus" -> "audio/ogg"
            "m4a" -> "audio/mp4"
            "aac" -> "audio/aac"
            "pdf" -> "application/pdf"
            "txt", "md", "log" -> "text/plain"
            "json" -> "application/json"
            "xml" -> "text/xml"
            "csv" -> "text/csv"
            "html", "htm" -> "text/html"
            "zip" -> "application/zip"
            "gz", "tgz" -> "application/gzip"
            "tar" -> "application/x-tar"
            "7z" -> "application/x-7z-compressed"
            "apk" -> "application/vnd.android.package-archive"
            "doc", "docx" -> "application/msword"
            "xls", "xlsx" -> "application/vnd.ms-excel"
            "ppt", "pptx" -> "application/vnd.ms-powerpoint"
            "epub" -> "application/epub+zip"
            else -> "application/octet-stream"
        }
    }
}

class MimeTable(private val mimes: List<String>) {
    val size: Int get() = mimes.size

    fun string(id: Int): String? = mimes.getOrNull(id)

    fun contains(mime: String): Boolean = mimes.contains(mime)

    fun endsWithAll(mimes: List<String>): List<String> = this.mimes.filter { m -> mimes.any { it == m } }

    companion object {
        val EMPTY = MimeTable(emptyList())

        fun decode(bytes: ByteArray?): MimeTable {
            if (bytes == null || bytes.size < 4) return EMPTY
            val b = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)
            val count = b.getInt(0)
            if (count < 0 || count > 10_000) return EMPTY
            var p = 4
            val out = ArrayList<String>(count)
            for (i in 0 until count) {
                if (p + 4 > bytes.size) break
                val len = b.getInt(p)
                p += 4
                if (len < 0 || p + len > bytes.size) break
                out.add(String(bytes, p, len, Charsets.UTF_8))
                p += len
            }
            return MimeTable(out)
        }
    }
}
