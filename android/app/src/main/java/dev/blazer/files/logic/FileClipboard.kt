package dev.blazer.files.logic

import dev.blazer.files.wire.JobSnapshot

/**
 * The pane's copy/cut memory.
 *
 * Process-wide and main-thread only; losing it on process death is accepted.
 * Entries keep raw name bytes, and `sources` are the job locations the cut was
 * taken from, so a paste never has to rebuild a path from a display string.
 *
 * A cut is remembered by `generation`: a paste job reports its own id and the
 * generation it was submitted for, so a job finishing late can only clear the
 * clipboard it actually came from — not a newer copy the user has made since.
 */
object FileClipboard {

    class Snapshot(
        val entries: List<SelectionEntry>,
        val sources: List<ByteArray>,
        val move: Boolean,
        val generation: Long,
    )

    private var current: Snapshot? = null
    private var generation: Long = 0
    private var pendingJobId: Long = 0
    private var pendingGeneration: Long = 0

    /** Replaces the clipboard (copy or cut) and returns its new generation. */
    @Synchronized
    fun put(entries: List<SelectionEntry>, sources: List<ByteArray>, move: Boolean): Long {
        generation++
        // Compact rows only: the clipboard never reads the listing model or
        // row index, and holding them would pin a whole listing buffer.
        val compact = entries.map { SelectionEntry(it.parent, it.nameBytes, it.isDir, null, -1, it.kind) }
        current = Snapshot(compact, sources.toList(), move, generation)
        return generation
    }

    @Synchronized
    fun snapshot(): Snapshot? = current

    @Synchronized
    fun isEmpty(): Boolean = current == null

    /** Forgets the clipboard and returns the new generation. */
    @Synchronized
    fun clear(): Long {
        generation++
        current = null
        // A pending paste marker for a clipboard nobody can see is stale: it
        // would otherwise block every later paste with "still running".
        pendingJobId = 0
        pendingGeneration = 0
        return generation
    }

    /** Clears only when the stored clipboard is still [generation]; true if it cleared. */
    @Synchronized
    fun clearIf(generation: Long): Boolean {
        if (current?.generation != generation) return false
        clear()
        return true
    }

    /** The paste job that carries this generation, so its finish can clean up. */
    @Synchronized
    fun markPasteSubmitted(jobId: Long, generation: Long) {
        pendingJobId = jobId
        pendingGeneration = generation
    }

    /** True when a paste job is still in flight. */
    @Synchronized
    fun hasPendingPaste(): Boolean = pendingJobId != 0L

    /**
     * Drops a pending paste whose job no longer exists or is no longer active.
     *
     * The finish is normally seen by walking `Transfers.allJobs()`, but a
     * terminal job is evicted shortly after it ends — including while this
     * activity was stopped and not listening — so a marker could otherwise
     * wedge Paste until the process dies.
     */
    @Synchronized
    fun releaseStalePaste(isLive: (Long) -> Boolean): Boolean = releaseStalePaste(isLive) { null }

    /**
     * [releaseStalePaste] that also honours how the job ended: [endedAs] is the
     * job's terminal state when it is still known (`Transfers` keeps the
     * outcome of the last evicted jobs).  A paste of a cut that ended `DONE`
     * while this screen was stopped clears the cut, exactly as if the finish
     * had been seen live — the sources are gone, a second paste could only
     * fail (MISSING §4).  An unknown end only drops the marker, as before.
     */
    @Synchronized
    fun releaseStalePaste(isLive: (Long) -> Boolean, endedAs: (Long) -> Int?): Boolean {
        val job = pendingJobId
        if (job == 0L || isLive(job)) return false
        val state = endedAs(job)
        if (state != null && onJobFinished(job, state)) return true
        pendingJobId = 0
        pendingGeneration = 0
        return true
    }

    /**
     * A job reached a terminal state.  Only the job a paste was submitted as
     * matters: `DONE` clears the *cut* it came from — a copy stays on the
     * clipboard so it can be pasted again — and a failure or cancellation
     * keeps it so the user can retry.  Returns true only when this call
     * cleared the clipboard.
     */
    @Synchronized
    fun onJobFinished(jobId: Long, state: Int): Boolean {
        // 0 is the idle sentinel: no paste is pending, so no job can match it.
        if (pendingJobId == 0L || jobId != pendingJobId) return false
        if (state != JobSnapshot.STATE_DONE &&
            state != JobSnapshot.STATE_FAILED &&
            state != JobSnapshot.STATE_CANCELLED
        ) return false
        val cut = pendingGeneration
        pendingJobId = 0
        if (state != JobSnapshot.STATE_DONE) return false
        // A move consumed its sources; a copy did not and stays usable.
        // Read the live snapshot: clearIf already checks the generation.
        if (current?.move != true) return false
        return clearIf(cut)
    }

    /** True when there is something on the clipboard and all of it lives in [folder]. */
    @Synchronized
    fun allLiveIn(folder: PathBytes): Boolean {
        val entries = current?.entries ?: return false
        return entries.isNotEmpty() && entries.all { it.parent == folder }
    }

    /** True when pasting into [folder] would put a copied folder inside itself. */
    @Synchronized
    fun wouldNestInto(folder: PathBytes): Boolean {
        val entries = current?.entries ?: return false
        return entries.any { it.isDir && folder.startsWith(it.pathBytes) }
    }
}
