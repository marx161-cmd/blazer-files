package dev.blazer.files.wire

import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * One standalone 96-byte entry record (properties record, watch diff) with its
 * name carried alongside, since those records have no arena.
 */
class EntryView(private val bytes: ByteArray, val name: String) {
    private val b = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)

    val kind: Int get() = if (bytes.size > 16) bytes[16].toInt() and 0xFF else 0
    val targetKind: Int get() = if (bytes.size > 17) bytes[17].toInt() and 0xFF else 0
    val flags: Int get() = if (bytes.size >= 20) b.getShort(18).toInt() and 0xFFFF else 0
    val mode: Int? get() = if (bytes.size >= 24) b.getInt(20).takeIf { it != -1 } else null
    val uid: Int? get() = if (bytes.size >= 28) b.getInt(24).takeIf { it != -1 } else null
    val gid: Int? get() = if (bytes.size >= 32) b.getInt(28).takeIf { it != -1 } else null
    val size: Long get() = if (bytes.size >= 40) b.getLong(32) else 0
    val mtimeNs: Long? get() = if (bytes.size >= 48) b.getLong(40).takeIf { it != Long.MIN_VALUE } else null
    val atimeNs: Long? get() = if (bytes.size >= 56) b.getLong(48).takeIf { it != Long.MIN_VALUE } else null
    val btimeNs: Long? get() = if (bytes.size >= 64) b.getLong(56).takeIf { it != Long.MIN_VALUE } else null
    /** The file's identity (device, inode); both 0 when the backend has none. */
    val keyA: Long get() = if (bytes.size >= 72) b.getLong(64) else 0
    val keyB: Long get() = if (bytes.size >= 80) b.getLong(72) else 0
    val mimeId: Int get() = if (bytes.size >= 84) b.getInt(80) else 0
    val extOff: Int get() = if (bytes.size >= 88) b.getInt(84) else 0

    val isSymlink: Boolean get() = kind == ListingModel.KIND_SYMLINK
    val effectiveKind: Int get() =
        if (isSymlink) targetKind.takeIf { it != 0 } ?: ListingModel.KIND_SYMLINK else kind
    val isDir: Boolean get() = effectiveKind == ListingModel.KIND_DIR
    val isHidden: Boolean get() = flags and ListingModel.ENTRY_HIDDEN != 0
}

/** A byte string with content equality (names, for sets and maps). */
class BytesKey(val bytes: ByteArray) {
    override fun equals(other: Any?): Boolean =
        other is BytesKey && bytes.contentEquals(other.bytes)

    override fun hashCode(): Int = bytes.contentHashCode()
}

/**
 * The 7.5.1 listing buffer, decoded in place.
 *
 * The adapter binds a row by entry index through this class: absolute
 * `ByteBuffer` reads, no per-entry objects, names decoded only when a row is
 * actually bound.  Offsets follow `fs-types/src/wire.rs` exactly.
 *
 * Every accessor is bounds-checked (review C4: a stale order array must not be
 * able to crash the process), returning a neutral value outside the record.
 */
class ListingModel(val bytes: ByteArray) {

    private val buf: ByteBuffer = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)

    val entryCount: Int
    val flags: Int
    val arenaOff: Int
    val arenaEnd: Int
    val orderOff: Int

    /** Sort order as entry indices.  Replaced by [reOrder] after a re-sort. */
    var order: IntArray
        private set

    init {
        require(bytes.size >= HEADER_LEN) { "listing too short" }
        require(buf.getInt(0) == MAGIC) { "bad listing magic" }
        entryCount = buf.getInt(8).coerceAtLeast(0)
        flags = buf.getShort(6).toInt() and 0xFFFF
        arenaOff = buf.getInt(16)
        val arenaLen = buf.getInt(20).coerceAtLeast(0)
        arenaEnd = (arenaOff.toLong() + arenaLen).coerceAtMost(bytes.size.toLong()).toInt()
        orderOff = buf.getInt(24)
        val orderCount = buf.getInt(28).coerceIn(0, (bytes.size - orderOff).coerceAtLeast(0) / 4)
        order = IntArray(orderCount) { i ->
            val v = buf.getInt(orderOff + i * 4)
            if (v in 0 until entryCount) v else -1
        }
    }

    @Volatile
    private var visibleCache: Set<BytesKey>? = null

    @Volatile
    private var nameIndex: HashMap<BytesKey, Int>? = null

    /**
     * Name -> entry index, built once per listing.  `JobSources.build` looks up
     * every selected row here instead of scanning the entry table, which made
     * a 19,000-file select-all take 1.9 s on the main thread (review R16).
     */
    fun nameIndex(): Map<BytesKey, Int> {
        nameIndex?.let { return it }
        val map = HashMap<BytesKey, Int>(entryCount * 2)
        for (i in 0 until entryCount) {
            val key = BytesKey(nameBytes(i))
            if (!map.containsKey(key)) map[key] = i
        }
        nameIndex = map
        return map
    }

    /** Replace the order after `nativeResort`; out-of-range indices are dropped. */
    fun reOrder(newOrder: IntArray) {
        order = IntArray(newOrder.size) { i -> newOrder[i].takeIf { it in 0 until entryCount } ?: -1 }
        visibleCache = null
    }

    /**
     * The names of the entries the current order shows (hidden filter applied).
     * Built once per order; used to prune the selection to visible rows without
     * scanning the whole entry table for each selected item (review F12).
     */
    fun visibleNameSet(): Set<BytesKey> {
        visibleCache?.let { return it }
        val out = visibleNameSetFor(order)
        visibleCache = out
        return out
    }

    /** Visible names for an order that is not installed yet (built off main). */
    fun visibleNameSetFor(newOrder: IntArray): Set<BytesKey> {
        val out = HashSet<BytesKey>(newOrder.size * 2)
        for (entry in newOrder) {
            if (entry >= 0 && entry < entryCount) out.add(BytesKey(nameBytes(entry)))
        }
        return out
    }

    val positions: Int get() = order.size

    fun entryIndexAt(position: Int): Int = if (position in order.indices) order[position] else -1

    private fun valid(entry: Int): Boolean = entry >= 0 && entry < entryCount

    private fun at(entry: Int, field: Int): Int = HEADER_LEN + entry * ENTRY_STRIDE + field

    fun nameLen(entry: Int): Int = if (valid(entry)) buf.getInt(at(entry, 4)).coerceAtLeast(0) else 0

    fun nameBytes(entry: Int): ByteArray {
        if (!valid(entry)) return ByteArray(0)
        val off = buf.getInt(at(entry, 0)).toLong()
        val len = nameLen(entry).toLong()
        val start = arenaOff + off
        if (off < 0 || start < arenaOff || start + len > arenaEnd) return ByteArray(0)
        return bytes.copyOfRange(start.toInt(), (start + len).toInt())
    }

    fun name(entry: Int): String = String(nameBytes(entry), Charsets.UTF_8)

    fun nameIsUtf8(entry: Int): Boolean = entryFlags(entry) and ENTRY_NAME_NOT_UTF8 == 0

    fun kind(entry: Int): Int = if (valid(entry)) bytes[at(entry, 16)].toInt() and 0xFF else KIND_UNKNOWN

    fun targetKind(entry: Int): Int = if (valid(entry)) bytes[at(entry, 17)].toInt() and 0xFF else 0

    fun entryFlags(entry: Int): Int = if (valid(entry)) buf.getShort(at(entry, 18)).toInt() and 0xFFFF else 0

    fun isHidden(entry: Int): Boolean = entryFlags(entry) and ENTRY_HIDDEN != 0

    fun isError(entry: Int): Boolean = entryFlags(entry) and ENTRY_ERR != 0

    fun isSymlink(entry: Int): Boolean = kind(entry) == KIND_SYMLINK

    /** Effective kind: the target's for a healthy link. */
    fun effectiveKind(entry: Int): Int =
        if (isSymlink(entry)) targetKind(entry).takeIf { it != 0 } ?: KIND_SYMLINK else kind(entry)

    fun isDir(entry: Int): Boolean = effectiveKind(entry) == KIND_DIR

    /** Mode bits, or null when unknown. */
    fun mode(entry: Int): Int? = if (valid(entry)) buf.getInt(at(entry, 20)).takeIf { it != -1 } else null

    fun uid(entry: Int): Int? = if (valid(entry)) buf.getInt(at(entry, 24)).takeIf { it != -1 } else null

    fun gid(entry: Int): Int? = if (valid(entry)) buf.getInt(at(entry, 28)).takeIf { it != -1 } else null

    fun size(entry: Int): Long = if (valid(entry)) buf.getLong(at(entry, 32)) else 0

    fun mtimeNs(entry: Int): Long? =
        if (valid(entry)) buf.getLong(at(entry, 40)).takeIf { it != Long.MIN_VALUE } else null

    fun atimeNs(entry: Int): Long? =
        if (valid(entry)) buf.getLong(at(entry, 48)).takeIf { it != Long.MIN_VALUE } else null

    fun btimeNs(entry: Int): Long? =
        if (valid(entry)) buf.getLong(at(entry, 56)).takeIf { it != Long.MIN_VALUE } else null

    fun mimeId(entry: Int): Int = if (valid(entry)) buf.getInt(at(entry, 80)) else 0

    fun extOff(entry: Int): Int = if (valid(entry)) buf.getInt(at(entry, 84)) else 0

    fun blocks(entry: Int): Long? = if (valid(entry)) buf.getLong(at(entry, 88)).takeIf { it != -1L } else null

    fun linkTarget(entry: Int): ByteArray? {
        if (!valid(entry)) return null
        val lo = buf.getInt(at(entry, 8))
        if (lo == -1) return null
        val len = buf.getInt(at(entry, 12)).coerceAtLeast(0)
        val start = arenaOff.toLong() + lo
        if (lo < 0 || start + len > arenaEnd) return null
        return bytes.copyOfRange(start.toInt(), (start + len).toInt())
    }

    /** Extension of the entry's own name ("txt" for a.txt), by bytes. */
    fun extension(entry: Int): String {
        if (!valid(entry)) return ""
        val name = nameBytes(entry)
        val ext = extOff(entry)
        if (ext < 0 || ext >= name.size) return ""
        return String(name, ext, name.size - ext, Charsets.UTF_8)
    }

    /** Index of the entry with exactly these name bytes, or -1 (indexed). */
    fun findEntry(nameBytes: ByteArray): Int =
        nameIndex()[BytesKey(nameBytes)] ?: -1

    val isPartial: Boolean get() = flags and LIST_FLAG_PARTIAL != 0

    companion object {
        const val MAGIC = 0x31534C42 // 'BLS1' little-endian
        const val HEADER_LEN = 32
        const val ENTRY_STRIDE = 96

        const val LIST_FLAG_PARTIAL = 1
        const val LIST_FLAG_FROM_CACHE = 2
        const val LIST_FLAG_CASE_INSENSITIVE_DIR = 4

        const val ENTRY_HIDDEN = 1
        const val ENTRY_UNIMPORTANT_PREFIX = 1 shl 1
        const val ENTRY_ENCRYPTED = 1 shl 2
        const val ENTRY_HAS_THUMBNAIL = 1 shl 3
        const val ENTRY_NAME_NOT_UTF8 = 1 shl 4
        const val ENTRY_ERR = 1 shl 5
        const val ENTRY_IS_MOUNTPOINT = 1 shl 6
        const val ENTRY_APP_DATA_DIR = 1 shl 7

        const val KIND_UNKNOWN = 0
        const val KIND_DIR = 1
        const val KIND_FILE = 2
        const val KIND_SYMLINK = 3
        const val KIND_FIFO = 4
        const val KIND_SOCKET = 5
        const val KIND_CHR = 6
        const val KIND_BLK = 7

        fun isListing(bytes: ByteArray): Boolean {
            if (bytes.size < HEADER_LEN) return false
            val b = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)
            return b.getInt(0) == MAGIC
        }
    }
}
