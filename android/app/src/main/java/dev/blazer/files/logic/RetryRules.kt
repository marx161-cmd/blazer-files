package dev.blazer.files.logic

import dev.blazer.files.wire.JobSnapshot

/**
 * "Retry these" after a copy or move that left items out (round 3, made
 * exact in round 4).
 *
 * The core records a per-item outcome for every copy/move (`fs-jobs`
 * `outcome.rs`, read through `nativeJobOutcomes`, decoded by [decode]): for
 * every top-level source where it went (after a "Keep both" rename or a
 * merge), how it ended, and for a folder whether every child completed; for
 * every child that did not complete its own record with its own destination.
 * Nothing is guessed from names any more.
 *
 * A retry re-submits exactly the unfinished items, each to its recorded
 * destination ([RetryItem.target]), with the sticky "apply to all" answers
 * of the first run ([Outcome.Plan.policy]):
 *
 * - **Never started** (the job stopped before it): as originally asked.
 * - **A file that failed / was cancelled**: to the destination the first run
 *   used (`photo (1).jpg` after a "Keep both"); `replace` when the user had
 *   answered Replace for it or the first run's own copy is already there.
 * - **A move of a folder that did not complete**: the folder again, merged
 *   into its recorded destination.  Its finished children were already moved
 *   out of the source, so only what is left moves.
 * - **A copy of a folder that did not complete**: only its unfinished
 *   children, each to its recorded destination (a failed child of `dir (1)`
 *   goes into `dir (1)`, never into the user's own `dir`).  A folder whose
 *   children were never read is copied again, merged into the folder the
 *   first run made.
 * - Items skipped by the user's own answer (a conflict Skip, a copy into
 *   itself) are not retried; they are counted ([Outcome.Plan.yourSkips]).
 *   Items that already were in place are finished.
 *
 * Only what truly cannot be known is listed "copy it again by hand": a
 * folder whose child list hit the core's cap, a source the bridge cannot
 * re-address.  A job the core forgot cannot tell anything ([Outcome.CannotTell]).
 */
object RetryRules {

    /** [Outcome.CannotTell] reason: the core does not know the job (forgotten) or the record is unreadable. */
    const val LIST_UNKNOWN = -1

    // Wire values (`rust-jni/src/job_extras.rs`).
    const val MAGIC = 0x314F4C42 // "BLO1" little endian
    const val REPORT_RECORDED = 1
    const val REPORT_TRUNCATED = 2
    const val REPORT_FINISHED = 4
    const val ITEM_TOP_LEVEL = 1
    const val ITEM_KIND_KNOWN = 2
    const val ITEM_IS_DIR = 4
    const val ITEM_COMPLETE = 8
    const val ITEM_HAS_DST = 16
    const val ITEM_CHILDREN_WALKED = 32

    const val DONE = 0
    const val FAILED = 1
    const val SKIPPED = 2
    const val CANCELLED = 3
    const val NOT_STARTED = 4

    const val WHY_USER = 1
    const val WHY_CONFLICT = 2
    const val WHY_ALREADY_THERE = 3

    const val RES_PLANNED = 0
    const val RES_NEW = 1
    const val RES_EXISTING = 2
    const val RES_RENAMED = 3

    const val ABSENT = 1
    const val PRESENT = 2

    /** What a copy/move was submitted with, kept on the job for a retry. */
    class Spec(
        val move: Boolean,
        /** Bridge locations, in submission order. */
        val sources: List<ByteArray>,
        val isDir: List<Boolean>,
        /** The destination folder's bridge location and path. */
        val target: ByteArray,
        val targetPath: PathBytes,
        /** The clipboard generation of a paste (a retried cut clears it when done). */
        val clipGeneration: Long? = null,
    ) {
        init {
            require(sources.size == isDir.size) { "one isDir per source" }
        }
    }

    /** One record of the core's report. */
    class Item(
        val top: Int,
        val outcome: Int,
        val why: Int,
        val resolution: Int,
        val bits: Int,
        val srcState: Int,
        val dstState: Int,
        val errorCode: Int,
        val unfinished: Long,
        val src: ByteArray,
        val dst: ByteArray?,
        val message: String,
    ) {
        val topLevel: Boolean get() = bits and ITEM_TOP_LEVEL != 0
        /** null when the core never looked (a child the job did not reach). */
        val isDir: Boolean? get() = if (bits and ITEM_KIND_KNOWN != 0) bits and ITEM_IS_DIR != 0 else null
        val complete: Boolean get() = bits and ITEM_COMPLETE != 0
        val childrenWalked: Boolean get() = bits and ITEM_CHILDREN_WALKED != 0
    }

    class Report(
        val flags: Int,
        val policy: Int,
        val items: List<Item>,
        val descendants: List<Item>,
    ) {
        val recorded: Boolean get() = flags and REPORT_RECORDED != 0
        val truncated: Boolean get() = flags and REPORT_TRUNCATED != 0
        val finished: Boolean get() = flags and REPORT_FINISHED != 0
    }

    /** One item of a retry job: [target] is a path on the destination's backend, empty = folder + name. */
    class RetryItem(
        val source: ByteArray,
        val target: ByteArray,
        val replace: Boolean,
        val isDir: Boolean,
        val label: String,
    )

    sealed class Outcome {
        /** The core cannot tell anything ([reason] = [LIST_UNKNOWN]). */
        data class CannotTell(val reason: Int) : Outcome()

        /**
         * [retry]: one retry job, submitted with [policy]; [byHand]: labels of
         * unfinished items that cannot be redone exactly; [gone]: unfinished
         * items no longer in the source; [yourSkips]: items the user skipped
         * on purpose (not retried).
         */
        class Plan(
            val retry: List<RetryItem>,
            val byHand: List<String>,
            val gone: List<String>,
            val yourSkips: Int,
            val policy: Int,
        ) : Outcome() {
            val isEmpty: Boolean get() = retry.isEmpty() && byHand.isEmpty() && gone.isEmpty()
        }
    }

    /**
     * True when a finished copy/move should offer "Retry these": it failed,
     * or it finished with errors (items the user had to skip).  A cancel is
     * the user's own decision and a clean finish has nothing to retry.
     */
    fun worthOffering(state: Int, errors: Long): Boolean =
        state == JobSnapshot.STATE_FAILED || (state == JobSnapshot.STATE_DONE && errors > 0)

    /** Decodes the core's outcome record; null for null / malformed bytes. */
    fun decode(bytes: ByteArray?): Report? {
        if (bytes == null) return null
        return runCatching {
            val r = Reader(bytes)
            if (r.u32() != MAGIC) return null
            val flags = r.u8()
            val policy = r.u32()
            val nTop = r.u32()
            val nDesc = r.u32()
            if (nTop < 0 || nDesc < 0) return null
            val all = ArrayList<Item>(minOf(nTop + nDesc, 20_000))
            repeat(nTop + nDesc) {
                val top = r.u32()
                val outcome = r.u8()
                val why = r.u8()
                val res = r.u8()
                val bits = r.u8()
                val srcState = r.u8()
                val dstState = r.u8()
                val code = r.u32()
                val unfinished = r.u64()
                val src = r.blob()
                val dst = r.blob()
                val msg = String(r.blob(), Charsets.UTF_8)
                all.add(
                    Item(top, outcome, why, res, bits, srcState, dstState, code, unfinished, src,
                        if (bits and ITEM_HAS_DST != 0) dst else null, msg),
                )
            }
            if (!r.atEnd()) return null
            Report(flags, policy, all.subList(0, nTop).toList(), all.subList(nTop, all.size).toList())
        }.getOrNull()
    }

    /**
     * The unfinished items of [spec] by the core's [report]: what one retry
     * job redoes exactly, and what it must leave to the user.  Null report
     * (forgotten job) or a report that does not match the spec = cannot tell.
     */
    fun plan(spec: Spec, report: Report?): Outcome {
        if (report == null || !report.recorded || report.items.size != spec.sources.size) {
            return Outcome.CannotTell(LIST_UNKNOWN)
        }
        val byTop = HashMap<Int, MutableList<Item>>()
        for (d in report.descendants) byTop.getOrPut(d.top) { ArrayList() }.add(d)
        val retry = ArrayList<RetryItem>()
        val byHand = ArrayList<String>()
        val gone = ArrayList<String>()
        var yourSkips = 0
        for ((i, item) in report.items.withIndex()) {
            val location = spec.sources[i]
            val dir = item.isDir ?: spec.isDir[i]
            val label = labelOf(item.src, null, dir)
            when (item.outcome) {
                DONE -> if (item.complete) continue
                SKIPPED -> {
                    if (item.why != WHY_ALREADY_THERE) yourSkips++
                    continue
                }
                NOT_STARTED -> {
                    retry.add(RetryItem(location, ByteArray(0), false, dir, label))
                    continue
                }
            }
            // Failed, cancelled, or a folder that arrived incomplete.
            if (item.srcState == ABSENT) {
                // Nothing left to copy or move (a move's source folder that
                // is gone has nothing left in it either).
                if (!(spec.move && dir)) gone.add(label)
                continue
            }
            if (!dir) {
                retry.add(RetryItem(location, targetOf(item), replaceFor(item), false, label))
                continue
            }
            if (spec.move) {
                // Finished children already left the source: moving the
                // folder again into its recorded destination moves the rest.
                retry.add(RetryItem(location, targetOf(item), replaceFor(item), true, label))
                continue
            }
            if (!item.childrenWalked) {
                // Its children were never read: the whole folder again.
                retry.add(RetryItem(location, targetOf(item), replaceFor(item), true, label))
                continue
            }
            val children = byTop[i].orEmpty()
            if (children.size.toLong() != item.unfinished) {
                // The core's list was cut at its cap: not every child is known.
                byHand.add(label)
                continue
            }
            val topParent = PathBytes.of(item.src).parent
            for (c in children) {
                val cDir = c.isDir ?: false
                val cLabel = labelOf(c.src, topParent, cDir)
                when (c.outcome) {
                    DONE -> continue
                    SKIPPED -> {
                        if (c.why != WHY_ALREADY_THERE) yourSkips++
                        continue
                    }
                }
                if (c.srcState == ABSENT) {
                    gone.add(cLabel)
                    continue
                }
                val source = withPath(location, c.src)
                val dst = c.dst
                if (source == null || dst == null) {
                    byHand.add(cLabel)
                    continue
                }
                retry.add(RetryItem(source, dst, replaceFor(c), cDir, cLabel))
            }
        }
        return Outcome.Plan(retry, byHand, gone, yourSkips, report.policy)
    }

    /** The exact destination of a record, or empty (= folder + name) when it was never decided. */
    private fun targetOf(item: Item): ByteArray =
        if (item.resolution == RES_PLANNED || item.dst == null) ByteArray(0) else item.dst

    /**
     * True when a conflict at the recorded destination is already answered:
     * the user said Replace / Merge for this item, or what is there is the
     * first run's own (a folder it made, a copy it published).
     */
    fun replaceFor(item: Item): Boolean {
        if (item.resolution == RES_PLANNED || item.dst == null) return false
        return item.resolution == RES_EXISTING || item.outcome == DONE || item.dstState == PRESENT
    }

    /** `dir/sub/b.txt` for a child (relative to its top source's folder), the name for a top item. */
    private fun labelOf(src: ByteArray, topParent: PathBytes?, dir: Boolean): String {
        val path = PathBytes.of(src)
        val text = if (topParent == null) {
            path.name
        } else {
            val base = topParent.display.trimEnd('/')
            path.display.removePrefix("$base/")
        }
        return if (dir) "$text/" else text
    }

    /**
     * True when two bridge locations live in the same backend and place: the
     * same tag, and for a network place (3) / an archive (4) the same spec /
     * archive file.  A root (2) and a device (0) path are different places.
     */
    fun sameBackend(a: ByteArray, b: ByteArray): Boolean {
        if (a.isEmpty() || b.isEmpty() || a[0] != b[0]) return false
        return when (a[0].toInt()) {
            3, 4 -> {
                val pa = prefixLen(a) ?: return false
                val pb = prefixLen(b) ?: return false
                pa == pb && a.copyOfRange(0, pa).contentEquals(b.copyOfRange(0, pb))
            }
            else -> true
        }
    }

    /** Length of everything before the path: 1 for tags 0 / 2, tag + length + spec for 3 / 4; null otherwise. */
    private fun pathStart(location: ByteArray): Int? {
        if (location.isEmpty()) return null
        return when (location[0].toInt()) {
            0, 2 -> 1
            3, 4 -> prefixLen(location)
            else -> null
        }
    }

    /** Tag + length + spec bytes of a tag 3 / 4 location, or null when malformed. */
    private fun prefixLen(location: ByteArray): Int? {
        if (location.size < 3) return null
        val len = (location[1].toInt() and 0xFF) or ((location[2].toInt() and 0xFF) shl 8)
        return (3 + len).takeIf { it <= location.size }
    }

    /**
     * The backend path of a bridge location: tags 0 / 2 carry the path, tag 3
     * puts the place spec in front, tag 4 the archive file (its inner path is
     * the path).  Null for anything else.
     */
    fun pathOf(location: ByteArray): PathBytes? {
        val start = pathStart(location) ?: return null
        return PathBytes.of(location.copyOfRange(start, location.size)).takeIf { it.bytes.isNotEmpty() }
    }

    /** [location] with its path replaced by [path] (same backend and place); null for a tag it cannot address. */
    fun withPath(location: ByteArray, path: ByteArray): ByteArray? {
        val start = pathStart(location) ?: return null
        if (path.isEmpty() || path[0] != '/'.code.toByte()) return null
        return location.copyOfRange(0, start) + path
    }

    private class Reader(val b: ByteArray) {
        var o = 0
        fun u8(): Int = b[o++].toInt() and 0xFF
        fun u32(): Int {
            require(o + 4 <= b.size)
            val v = (b[o].toInt() and 0xFF) or ((b[o + 1].toInt() and 0xFF) shl 8) or
                ((b[o + 2].toInt() and 0xFF) shl 16) or ((b[o + 3].toInt() and 0xFF) shl 24)
            o += 4
            return v
        }
        fun u64(): Long {
            val lo = u32().toLong() and 0xFFFFFFFFL
            val hi = u32().toLong() and 0xFFFFFFFFL
            return lo or (hi shl 32)
        }
        fun blob(): ByteArray {
            val n = u32()
            require(n >= 0 && o + n <= b.size)
            return b.copyOfRange(o, o + n).also { o += n }
        }
        fun atEnd(): Boolean = o == b.size
    }
}
