package dev.blazer.files.logic

import dev.blazer.files.wire.BytesKey
import dev.blazer.files.wire.ListingModel

/**
 * Identity of one selected item: its parent bytes and its raw name bytes.
 *
 * Keying by (parent, name) means the selection never has to build a full path,
 * so a tick or a prune is O(selected) and not O(rows) (review F12).
 */
class PathKey(val parent: PathBytes, val name: ByteArray) {
    override fun equals(other: Any?): Boolean =
        other is PathKey && parent == other.parent && name.contentEquals(other.name)

    override fun hashCode(): Int = 31 * parent.hashCode() + name.contentHashCode()
}

/**
 * One checked row.
 *
 * Identity is (parent bytes + name bytes) — never a row index — and the raw
 * bytes are what a job receives.
 */
class SelectionEntry @JvmOverloads constructor(
    val parent: PathBytes,
    val nameBytes: ByteArray,
    val isDir: Boolean,
    val model: ListingModel? = null,
    val entry: Int = -1,
    /** 0 = local, 2 = root; host rows are refused by the job guard. */
    val kind: Int = 0,
) {
    val key: PathKey = PathKey(parent, nameBytes)
    val pathBytes: PathBytes = parent.child(nameBytes)
    val displayPath: String get() = pathBytes.display
    val name: String get() = String(nameBytes, Charsets.UTF_8)

    override fun equals(other: Any?): Boolean =
        other is SelectionEntry && key == other.key

    override fun hashCode(): Int = key.hashCode()

    /** The listing entry at the stored index still has these exact bytes. */
    fun stillValid(): Boolean {
        val m = model ?: return true
        if (entry < 0 || entry >= m.entryCount) return false
        return m.nameBytes(entry).contentEquals(nameBytes)
    }
}

/**
 * Checked rows, keyed by (parent, name).  Insertion-ordered so a confirm dialog
 * is stable.
 */
class Selection {

    private val entries = LinkedHashMap<PathKey, SelectionEntry>()

    val size: Int get() = entries.size
    val isEmpty: Boolean get() = entries.isEmpty()
    val paths: List<PathBytes> get() = entries.values.map { it.pathBytes }
    val all: List<SelectionEntry> get() = entries.values.toList()

    operator fun get(path: PathBytes): SelectionEntry? =
        entries[PathKey(path.parent ?: PathBytes.ROOT, path.nameBytes)]

    fun contains(parent: PathBytes, name: ByteArray): Boolean =
        entries.containsKey(PathKey(parent, name))

    fun contains(entry: SelectionEntry): Boolean = entries.containsKey(entry.key)

    fun containsPathBytes(bytes: ByteArray): Boolean =
        entries.values.any { it.pathBytes.bytes.contentEquals(bytes) }

    fun toggle(entry: SelectionEntry) {
        if (entries.remove(entry.key) == null) entries[entry.key] = entry
    }

    fun add(entry: SelectionEntry) {
        entries[entry.key] = entry
    }

    fun clear() {
        entries.clear()
    }

    /** Drop entries that no longer exist in their own listing. */
    fun prune() {
        entries.entries.removeAll { !it.value.stillValid() }
    }

    /**
     * Keep only entries whose row is currently visible: the parent folder must
     * be on screen (expanded) and the name must be in that listing's visible
     * order (hidden filter applied).  O(selected) lookups (review F4/F12).
     */
    fun retainVisible(visible: Map<PathBytes, Set<BytesKey>>): Int {
        val before = entries.size
        entries.entries.removeAll { (key, _) ->
            val set = visible[key.parent] ?: return@removeAll true
            !set.contains(BytesKey(key.name))
        }
        return before - entries.size
    }

    /**
     * Select every direct child of `dir` in the rows given.  Only rows whose
     * parent is exactly `dir` and which are in the visible order.
     */
    @JvmOverloads
    fun selectAllIn(
        dir: PathBytes,
        rows: List<RowSelection>,
        visible: Set<BytesKey>? = null,
        kind: Int = 0,
        allowed: (RowSelection) -> Boolean = { true },
    ) {
        for (row in rows) {
            if (row.parentPath != dir) continue
            if (visible != null && !visible.contains(BytesKey(row.rawName))) continue
            if (!allowed(row)) continue
            add(SelectionEntry(row.parentPath, row.rawName, row.isDir(), row.listingModel, row.entryIndex, kind))
        }
    }

    /**
     * Tick every visible direct child of [dir] whose name [matches] (select by
     * pattern, [NamePattern]); existing ticks stay.  Returns how many rows
     * matched.
     */
    fun selectMatchingIn(
        dir: PathBytes,
        rows: List<RowSelection>,
        visible: Set<BytesKey>?,
        kind: Int,
        matches: (String) -> Boolean,
        allowed: (RowSelection) -> Boolean = { true },
    ): Int {
        var n = 0
        for (row in rows) {
            if (row.parentPath != dir) continue
            if (visible != null && !visible.contains(BytesKey(row.rawName))) continue
            if (!allowed(row)) continue
            if (!matches(String(row.rawName, Charsets.UTF_8))) continue
            add(SelectionEntry(row.parentPath, row.rawName, row.isDir(), row.listingModel, row.entryIndex, kind))
            n++
        }
        return n
    }

    /**
     * Invert the ticks among the visible direct children of [dir]; ticks in
     * other folders are left alone.  A row [allowed] refuses is never ticked
     * (and an existing tick on it stays as it is).
     */
    fun invertIn(
        dir: PathBytes,
        rows: List<RowSelection>,
        visible: Set<BytesKey>?,
        kind: Int,
        allowed: (RowSelection) -> Boolean = { true },
    ) {
        for (row in rows) {
            if (row.parentPath != dir) continue
            if (visible != null && !visible.contains(BytesKey(row.rawName))) continue
            if (!allowed(row)) continue
            toggle(SelectionEntry(row.parentPath, row.rawName, row.isDir(), row.listingModel, row.entryIndex, kind))
        }
    }

    fun snapshot(): Set<PathBytes> = entries.values.map { it.pathBytes }.toSet()

    fun keys(): Set<PathKey> = entries.keys.toSet()
}

/** The minimum a row must expose for selection (keeps this file Android-free). */
interface RowSelection {
    val parentPath: PathBytes
    val rawName: ByteArray
    fun isDir(): Boolean
    val listingModel: ListingModel?
    val entryIndex: Int
}

fun RowSelection.toEntry(): SelectionEntry =
    SelectionEntry(parentPath, rawName, isDir(), listingModel, entryIndex)
