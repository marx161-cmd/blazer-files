package dev.blazer.files.ui

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.util.Log
import dev.blazer.files.Core
import dev.blazer.files.NativeBridge
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.wire.ChangedPaths
import dev.blazer.files.wire.JobSnapshot
import dev.blazer.files.wire.QuestionRecord
import java.util.concurrent.CopyOnWriteArrayList

/**
 * One observer for every job the core runs.
 *
 * Polling happens on [Core.jobIo], never on the main thread (review P4); the
 * decoded state is applied on main.  A question is **state, not an event**
 * (review R1): it stays in [pendingQuestions] until it is answered or the job
 * ends, so an activity that was stopped, recreated or never started can pick it
 * up later, and the notification can always cancel it.
 */
object Transfers {

    private const val TAG = "blazer-transfers"
    private const val POLL_MS = 300L
    private const val LINGER_MS = 2_500L

    class Job {
        var id: Long = 0
        var kind: Int = 0
        var state: Int = 0
        var phase: Int = 0
        var flags: Int = 0
        var questionId: Int = 0
        var filesTotal: Long = 0
        var filesDone: Long = 0
        var bytesTotal: Long = 0
        var bytesDone: Long = 0
        var rate: Long = 0
        var name: String = ""
        var destination: PathBytes? = null
        var lastErrorCode: Int = 0
        var errorText: String? = null

        /** The snapshot's error count (items that failed and were skipped). */
        var errors: Long = 0

        /**
         * The core's per-item outcomes of a copy/move, read once when it
         * finished; null = not read or the core no longer knows the job
         * (a retry then cannot tell anything).
         */
        var outcomes: dev.blazer.files.logic.RetryRules.Report? = null

        /** What a copy/move was submitted with, for "Retry these" ([noteRetry]). */
        var retry: dev.blazer.files.logic.RetryRules.Spec? = null
        var finishedAt: Long = 0
        var finalCollected: Boolean = false

        /**
         * For a job that reads from an archive: a tag-4 location inside it, so
         * a password-required question can hand the archive its password.
         */
        var archiveLocation: ByteArray? = null

        /** An extract that failed for want of a password re-runs through this. */
        var retryWithPassword: ((String) -> Long)? = null

        val isActive: Boolean
            get() = state != JobSnapshot.STATE_DONE &&
                state != JobSnapshot.STATE_FAILED &&
                state != JobSnapshot.STATE_CANCELLED

        val isPaused: Boolean get() = flags and JobSnapshot.FLAG_PAUSED != 0
        val hasQuestion: Boolean get() = flags and JobSnapshot.FLAG_HAS_QUESTION != 0

        fun title(): String = when (kind) {
            JobSnapshot.JOB_COPY -> "Copy"
            JobSnapshot.JOB_MOVE -> "Move"
            JobSnapshot.JOB_DELETE -> "Delete"
            JobSnapshot.JOB_RENAME -> "Rename"
            JobSnapshot.JOB_MKDIR -> "New folder"
            JobSnapshot.JOB_CREATE_FILE -> "New file"
            JobSnapshot.JOB_PACK -> "Compress"
            JobSnapshot.JOB_EXTRACT -> "Extract"
            JobSnapshot.JOB_RUN_PLAN -> "Sort"
            else -> "Operation"
        }
    }

    class PendingQuestion(val jobId: Long, val question: QuestionRecord)

    interface Listener {
        fun onJobsChanged() {}
        fun onQuestion(job: Job, question: QuestionRecord) {}
        fun onAllDone() {}
    }

    private val jobs = LinkedHashMap<Long, Job>()
    private val questions = LinkedHashMap<Long, PendingQuestion>()
    private val forgotten = HashSet<Long>()
    private val listeners = CopyOnWriteArrayList<Listener>()
    private val main = Handler(Looper.getMainLooper())

    @Volatile
    private var polling = false
    @Volatile
    private var pollInFlight = false

    fun addListener(listener: Listener) {
        listeners.addIfAbsent(listener)
        listener.onJobsChanged()
        for (q in pendingQuestions()) {
            jobs[q.jobId]?.let { listener.onQuestion(it, q.question) }
        }
        if (jobs.values.any { it.isActive } || questions.isNotEmpty()) startPolling()
    }

    fun removeListener(listener: Listener) {
        listeners.remove(listener)
    }

    fun activeJobs(): List<Job> = jobs.values.filter { it.isActive }

    fun allJobs(): List<Job> = jobs.values.toList()

    fun hasActive(): Boolean = jobs.values.any { it.isActive }

    fun find(id: Long): Job? = jobs[id]

    /** How a finished job ended: kept after the job leaves [jobs]. */
    class Outcome(val state: Int, val lastErrorCode: Int)

    /** The last [OUTCOMES_KEPT] evicted jobs' outcomes, oldest first (main thread). */
    private val outcomes = object : LinkedHashMap<Long, Outcome>() {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<Long, Outcome>?): Boolean =
            size > OUTCOMES_KEPT
    }

    /**
     * The outcome of a job that has already been evicted from [jobs], or null
     * when it was never seen ending (a name dialog then reports "unknown",
     * never success).
     */
    fun outcome(id: Long): Outcome? = synchronized(outcomes) { outcomes[id] }

    private fun keepOutcome(job: Job) {
        synchronized(outcomes) { outcomes[job.id] = Outcome(job.state, job.lastErrorCode) }
    }

    private const val OUTCOMES_KEPT = 64

    fun pendingQuestions(): List<PendingQuestion> = synchronized(questions) { questions.values.toList() }

    fun pendingFor(jobId: Long): PendingQuestion? = synchronized(questions) { questions[jobId] }

    // -- starting jobs -----------------------------------------------------

    fun copy(
        context: Context,
        sources: List<ByteArray>,
        target: ByteArray,
        targetPath: PathBytes,
        move: Boolean,
    ): Long = submit(
        context,
        if (move) JobSnapshot.JOB_MOVE else JobSnapshot.JOB_COPY,
        target,
        sources,
        null,
        targetPath,
    )

    /**
     * A retry of a copy/move: [targets] one exact destination path per source
     * (empty = folder + name) with its [replace] flag, started with [policy]
     * ([dev.blazer.files.logic.RetryRules]); [prune]: a move retry's source
     * folders to rmdir if empty afterwards.
     */
    fun copyExact(
        context: Context,
        sources: List<ByteArray>,
        targets: List<ByteArray>,
        replace: List<Boolean>,
        policy: Int,
        target: ByteArray,
        targetPath: PathBytes,
        move: Boolean,
        prune: List<ByteArray> = emptyList(),
    ): Long {
        val kind = if (move) JobSnapshot.JOB_MOVE else JobSnapshot.JOB_COPY
        val id = NativeBridge.nativeJobSubmitEx(
            Core.ctx,
            kind,
            target,
            sources.toTypedArray(),
            targets.toTypedArray(),
            replace.toBooleanArray(),
            policy,
            if (prune.isEmpty()) null else prune.toTypedArray(),
            null,
        )
        if (id <= 0) {
            Log.w(TAG, "retry submit failed: ${Core.lastError()}")
            return id
        }
        adopt(context, id, kind, targetPath)
        return id
    }

    fun delete(context: Context, sources: List<ByteArray>, first: PathBytes): Long =
        submit(context, JobSnapshot.JOB_DELETE, sources.first(), sources, null, first)

    fun rename(context: Context, path: ByteArray, pathText: PathBytes, newName: ByteArray): Long =
        submit(
            context,
            JobSnapshot.JOB_RENAME,
            path,
            emptyList(),
            newName,
            pathText,
        )

    /** Packs [sources] into the new archive file [output] (see ArchiveFormats). */
    fun pack(
        context: Context,
        sources: List<ByteArray>,
        output: ByteArray,
        outputPath: PathBytes,
        extra: ByteArray,
    ): Long = submit(context, JobSnapshot.JOB_PACK, output, sources, extra, outputPath)

    /** Extracts [archives] into [target]; [password] null or empty = none. */
    fun extract(
        context: Context,
        archives: List<ByteArray>,
        target: ByteArray,
        targetPath: PathBytes,
        password: String?,
    ): Long = submit(
        context,
        JobSnapshot.JOB_EXTRACT,
        target,
        archives,
        password?.takeIf { it.isNotEmpty() }?.toByteArray(Charsets.UTF_8),
        targetPath,
    )

    /**
     * Tracks a job the core started itself (a sorter run is submitted by
     * `fs_sort::execute` inside the bridge), exactly like one started here.
     */
    fun adopt(context: Context, id: Long, kind: Int, destination: PathBytes?) {
        if (id <= 0) return
        synchronized(jobs) {
            val job = jobs.getOrPut(id) { Job() }
            job.id = id
            job.kind = kind
            if (job.state == 0) job.state = JobSnapshot.STATE_QUEUED
            job.destination = destination
        }
        TransferService.ensureRunning(context)
        startPolling()
        notifyChanged()
    }

    /** Keeps what copy/move [id] was submitted with, so its unfinished items can be retried. */
    fun noteRetry(id: Long, spec: dev.blazer.files.logic.RetryRules.Spec) {
        val job = synchronized(jobs) { jobs[id] } ?: return
        job.retry = spec
    }

    /** Marks [id] as reading from the archive at [location] (see [Job.archiveLocation]). */
    fun noteArchive(id: Long, location: ByteArray?, retry: ((String) -> Long)? = null) {
        val job = synchronized(jobs) { jobs[id] } ?: return
        job.archiveLocation = location
        job.retryWithPassword = retry
    }

    fun mkdir(context: Context, path: ByteArray, pathText: PathBytes): Long =
        submit(context, JobSnapshot.JOB_MKDIR, path, emptyList(), null, pathText)

    fun createFile(context: Context, path: ByteArray, pathText: PathBytes): Long =
        submit(context, JobSnapshot.JOB_CREATE_FILE, path, emptyList(), null, pathText)

    private fun submit(
        context: Context,
        kind: Int,
        target: ByteArray,
        sources: List<ByteArray>,
        extra: ByteArray?,
        destination: PathBytes?,
    ): Long {
        val id = NativeBridge.nativeJobSubmit(
            Core.ctx,
            kind,
            target,
            sources.toTypedArray(),
            extra,
        )
        if (id <= 0) {
            Log.w(TAG, "submit failed: ${Core.lastError()}")
            return id
        }
        synchronized(jobs) {
            val job = Job()
            job.id = id
            job.kind = kind
            job.state = JobSnapshot.STATE_QUEUED
            job.destination = destination
            jobs[id] = job
        }
        TransferService.ensureRunning(context)
        startPolling()
        notifyChanged()
        return id
    }

    // -- control (cheap, called on the caller's thread) ---------------------

    fun cancel(id: Long) {
        Core.jobIo { NativeBridge.nativeJobCancel(Core.ctx, id) }
        notifyChanged()
    }

    fun pause(id: Long) {
        Core.jobIo { NativeBridge.nativeJobPause(Core.ctx, id) }
        notifyChanged()
    }

    fun resume(id: Long) {
        Core.jobIo { NativeBridge.nativeJobResume(Core.ctx, id) }
        notifyChanged()
    }

    /**
     * Send one answer.  On success the pending question is dropped; on refusal
     * (the core rejected the bit) it stays pending, so the dialog can offer the
     * allowed ones again instead of parking the job forever (review R1).
     *
     * @return 0 on success, a negative core error code otherwise
     */
    fun answer(id: Long, qid: Int, bit: Int, all: Boolean, rename: String? = null): Int {
        if (bit == 0) return -1
        val rc = NativeBridge.nativeJobAnswer(
            Core.ctx,
            id,
            qid,
            bit,
            all,
            rename?.toByteArray(Charsets.UTF_8),
        )
        if (rc == 0) {
            synchronized(questions) { questions.remove(id) }
            startPolling()
            notifyChanged()
        } else {
            Log.w(TAG, "answer 0x${Integer.toHexString(bit)} rejected for job $id: ${Core.lastError()}")
            // Re-fetch so the dialog offers exactly what the core accepts.
            questions[id]?.let { pending ->
                if (pending.question.questionId == qid) {
                    Core.jobIo {
                        val bytes = NativeBridge.nativeJobQuestion(Core.ctx, id)
                        if (bytes != null && bytes.isNotEmpty()) {
                            QuestionRecord.decode(bytes)?.let { fresh ->
                                main.post {
                                    synchronized(questions) { questions[id] = PendingQuestion(id, fresh) }
                                    notifyChanged()
                                }
                            }
                        }
                    }
                }
            }
        }
        return rc
    }

    fun dismissFinished(id: Long) {
        val job = jobs[id] ?: return
        if (!job.isActive) {
            keepOutcome(job)
            synchronized(jobs) { jobs.remove(id) }
            Core.jobIo { NativeBridge.nativeJobForget(Core.ctx, id) }
            notifyChanged()
        }
    }

    // -- polling -----------------------------------------------------------

    private fun startPolling() {
        if (polling) return
        polling = true
        main.post(ticker)
    }

    private val ticker = object : Runnable {
        override fun run() {
            if (!polling) return
            submitPoll()
            main.postDelayed(this, POLL_MS)
        }
    }

    private fun submitPoll() {
        if (pollInFlight) return
        pollInFlight = true
        Core.jobIo {
            val result = runCatching { pollBlocking() }
            main.post {
                pollInFlight = false
                result.onSuccess { apply(it) }
                result.onFailure { Log.e(TAG, "poll failed", it) }
            }
        }
    }

    private class PollResult(
        val snapshots: List<Pair<JobSnapshot, String>>,
        val questions: Map<Long, QuestionRecord>,
        val finals: Map<Long, Pair<String?, Long>>,
        val outcomes: Map<Long, dev.blazer.files.logic.RetryRules.Report?> = emptyMap(),
    )

    private fun pollBlocking(): PollResult {
        val bytes = NativeBridge.nativeJobSnapshots(Core.ctx) ?: return PollResult(emptyList(), emptyMap(), emptyMap())
        val snapshots = JobSnapshot.decodeAllWithNames(bytes)
        val pending = LinkedHashMap<Long, QuestionRecord>()
        val finals = LinkedHashMap<Long, Pair<String?, Long>>()
        val outcomes = LinkedHashMap<Long, dev.blazer.files.logic.RetryRules.Report?>()
        for ((snap, _) in snapshots) {
            if (snap.jobId <= 0) continue
            if (snap.hasQuestion && snap.questionId != 0) {
                val qb = NativeBridge.nativeJobQuestion(Core.ctx, snap.jobId)
                if (qb != null && qb.isNotEmpty()) {
                    QuestionRecord.decode(qb)?.let { pending[snap.jobId] = it }
                }
            }
            if (snap.isFinished) {
                val known = synchronized(jobs) { jobs[snap.jobId]?.finalCollected } ?: false
                if (!known) {
                    val err = NativeBridge.nativeJobError(Core.ctx, snap.jobId)
                        ?.let { String(it, Charsets.UTF_8) }
                        ?.ifEmpty { null }
                    val res = NativeBridge.nativeJobResults(Core.ctx, snap.jobId)
                    val list = if (res != null && res.isNotEmpty()) ChangedPaths.decode(res) else emptyList()
                    finals[snap.jobId] = err to list.size.toLong()
                    // Kept for "Retry these" (copy/move only; read once).
                    if (snap.kind == JobSnapshot.JOB_COPY || snap.kind == JobSnapshot.JOB_MOVE) {
                        outcomes[snap.jobId] = dev.blazer.files.logic.RetryRules.decode(
                            NativeBridge.nativeJobOutcomes(Core.ctx, snap.jobId),
                        )
                    }
                }
            }
        }
        return PollResult(snapshots, pending, finals, outcomes)
    }

    private fun apply(result: PollResult) {
        var changed = false
        val now = System.currentTimeMillis()
        for ((snap, currentName) in result.snapshots) {
            if (snap.jobId <= 0) continue
            if (synchronized(forgotten) { snap.jobId in forgotten }) continue
            val job = synchronized(jobs) {
                jobs.getOrPut(snap.jobId) { Job().also { it.id = snap.jobId } }
            }
            if (job.state != snap.state || job.flags != snap.flags || job.filesDone != snap.filesDone ||
                job.bytesDone != snap.bytesDone
            ) {
                changed = true
            }
            val wasActive = job.isActive
            job.kind = snap.kind
            job.state = snap.state
            job.phase = snap.phase
            job.flags = snap.flags
            job.questionId = snap.questionId
            job.filesTotal = snap.filesTotal
            job.filesDone = snap.filesDone
            job.bytesTotal = snap.bytesTotal
            job.bytesDone = snap.bytesDone
            job.rate = snap.rateBps
            job.lastErrorCode = snap.lastErrorCode
            job.errors = snap.errors
            job.name = currentName.ifEmpty { job.name }
            if (!wasActive && job.isActive) job.finishedAt = 0
            if (wasActive && !job.isActive) job.finishedAt = now
            result.finals[job.id]?.let { (err, changedCount) ->
                job.errorText = err
                job.finalCollected = true
                if (job.id in result.outcomes) job.outcomes = result.outcomes[job.id]
                if (changedCount > 0) Log.i(TAG, "job ${job.id} changed $changedCount paths")
            }
        }
        // Pending questions are state: add the live ones, drop everything else.
        val newlyAsked = ArrayList<PendingQuestion>(1)
        synchronized(questions) {
            for ((jobId, q) in result.questions) {
                val previous = questions[jobId]
                if (previous == null || previous.question.questionId != q.questionId) {
                    val pending = PendingQuestion(jobId, q)
                    questions[jobId] = pending
                    newlyAsked.add(pending)
                    changed = true
                }
            }
            val ended = questions.keys.filter { key ->
                val job = jobs[key]
                job == null || !job.hasQuestion || job.questionId == 0
            }
            for (key in ended) questions.remove(key)
        }
        if (changed) notifyChanged()
        for (pending in newlyAsked) {
            jobs[pending.jobId]?.let { job ->
                for (l in listeners) l.onQuestion(job, pending.question)
            }
        }

        // Forget finished jobs in the engine too (review R3): the snapshot name
        // arena and the engine map must not grow forever.
        val finished = synchronized(jobs) {
            jobs.values.filter { !it.isActive && now - it.finishedAt > LINGER_MS }.map { it.id }
        }
        if (finished.isNotEmpty()) {
            synchronized(forgotten) { forgotten.addAll(finished) }
            for (id in finished) {
                Core.jobIo { NativeBridge.nativeJobForget(Core.ctx, id) }
            }
            synchronized(jobs) {
                for (id in finished) jobs[id]?.let { keepOutcome(it) }
                jobs.keys.removeAll(finished.toSet())
            }
            notifyChanged()
        }

        if (jobs.values.none { it.isActive } && questions.isEmpty()) {
            // Nothing left: forget the finished jobs in the engine right away
            // so the snapshot arena cannot grow between runs (R3 residual).
            val done = synchronized(jobs) { jobs.values.filter { !it.isActive }.map { it.id } }
            if (done.isNotEmpty()) {
                synchronized(forgotten) { forgotten.addAll(done) }
                for (id in done) Core.jobIo { NativeBridge.nativeJobForget(Core.ctx, id) }
            }
            polling = false
            notifyAllDone()
        } else {
            startPolling()
        }
    }

    private fun notifyChanged() {
        for (l in listeners) l.onJobsChanged()
    }

    private fun notifyAllDone() {
        for (l in listeners) l.onAllDone()
    }
}
