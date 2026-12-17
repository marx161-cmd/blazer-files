package dev.blazer.files.ui

import android.app.AlarmManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.util.Log
import dev.blazer.files.Core
import dev.blazer.files.NativeBridge
import dev.blazer.files.R
import dev.blazer.files.logic.MiniJson
import dev.blazer.files.logic.SortRuleSpec
import dev.blazer.files.wire.JobSnapshot
import java.time.ZoneId

/**
 * Sort on arrival.  While at least one rule is on and set to "run on
 * arrival", this foreground service keeps one Rust watcher per such rule
 * (`fs_sort::watch_rule_trashes`: one inotify instance per rule on the source
 * folders and, with "include subfolders", every subfolder the rule's walk
 * enters — also folders made later — up to `fs_sort::WATCH_LIMIT` folders; an
 * untimed wait while idle, so no wake-ups when nothing arrives).  A file that
 * arrives and settles is planned and run exactly like a manual run — minimum
 * age respected, journal + History → Undo, Delete rules into the volume's
 * `.blazer-trash` (a rename).
 *
 * Catch-up: when a rule starts watching (service start, app update, boot, a
 * rule edited) and then every [CATCH_UP_MS], the rule runs once as a whole,
 * which picks up what arrived while nothing watched, files in folders past the
 * watch limit (the notification says so: "partial") and files that have only
 * now reached the rule's minimum age.  A catch-up with nothing to do starts no job.
 *
 * Minimum age: a file that arrives too young is kept by the Rust watcher and
 * run the moment it comes of age (one timed wake-up for the earliest such
 * file, no polling), so such a rule does not wait for the 6-hour catch-up.
 *
 * The journal is pruned (runs older than 90 days) when the service starts.
 *
 * Per-run notification: every background run (on arrival, catch-up) that did
 * something posts "<rule>: moved 12 files" on its own low-importance channel,
 * ONE notification per rule (the next run replaces it), opening the History at
 * that run ([SorterHistoryActivity]).  A thread waits in Rust for finished runs
 * (`nativeSortEventsWait`, no wake-ups while none finishes).
 *
 * Schedules ([SorterSchedules]): each tick (service start = boot / app
 * update / rule change, the 6-hour sweep) runs every scheduled rule whose
 * next slot has passed — once, however many slots were missed — as a
 * background run (plan + run in one go: Delete into the trash, journal +
 * Undo, files undone by hand left alone, a run with nothing to do starts no
 * job), and arms ONE inexact allow-while-idle RTC_WAKEUP alarm for the
 * earliest next slot.  The alarm ([SorterAlarmReceiver]) does NOT depend on
 * this service: on Android 12+ an inexact alarm may not start a foreground
 * service from the background, so the receiver re-arms first and hands the
 * due rules to a JobScheduler job ([SorterScheduleJob]); that job hands them
 * to this service when it runs or may be started, else runs them itself and
 * cancels them cleanly (rescheduled) when the system stops it.
 *
 * All watcher bookkeeping happens on `Core.background` (one thread).
 */
class SorterService : Service() {

    private val handler = Handler(Looper.getMainLooper())

    /** rule id -> (rule JSON it was started with, watch id).  Background thread only. */
    private val watches = HashMap<Long, Pair<String, Long>>()
    private val failures = HashMap<Long, String>()
    private var pruned = false

    /** Rules whose watcher hit the folder limit (background thread only). */
    private var partial = 0

    /** Rules on a schedule (background thread only). */
    private var scheduledCount = 0

    /** The thread that posts the per-run notifications; stops with the service. */
    @Volatile
    private var alive = true

    /** Re-reads the watchers' status once their start-up walks are done. */
    private val statusCheck = Runnable { Core.background { refreshStatus() } }

    private val periodic = object : Runnable {
        override fun run() {
            Core.background {
                expireTrash()
                catchUp(SorterStore.rules(this@SorterService).filter { it.watched })
                tickSchedules()
                // a source folder that went away makes its rule partial (S4b)
                refreshStatus()
            }
            handler.postDelayed(this, CATCH_UP_MS)
        }
    }

    override fun onCreate() {
        super.onCreate()
        instance = this
        createChannel()
        // Before anything can stop the service (a foreground-start rule).
        startForeground(NOTIFICATION_ID, notification(0, 0), ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        handler.postDelayed(periodic, CATCH_UP_MS)
        Thread({ runEvents() }, "blazer-sort-events").apply { isDaemon = true }.start()
    }

    /** Own thread: one notification per finished background run that did something. */
    private fun runEvents() {
        while (alive) {
            val bytes = runCatching { NativeBridge.nativeSortEventsWait(0) }.getOrNull()
            if (!alive) break
            val events = bytes?.let { runCatching { MiniJson.arr(MiniJson.parse(String(it, Charsets.UTF_8))) }.getOrNull() }
            if (events == null) {
                Thread.sleep(1000) // an error: do not spin
                continue
            }
            for (e in events) runCatching { postRun(MiniJson.obj(e)) }
                .onFailure { Log.w(TAG, "run notification: $it") }
        }
    }

    /** "<rule>: moved 12 files", replacing the rule's previous one; opens the History at the run. */
    private fun postRun(e: Map<String, Any?>) {
        val done = MiniJson.long(e["done"]).toInt()
        val failed = MiniJson.long(e["failed"]).toInt()
        val keptAside = MiniJson.long(e["kept_aside"]).toInt()
        val held = MiniJson.long(e["held"]).toInt()
        if (done == 0 && failed == 0 && keptAside == 0 && held == 0) return
        val ruleId = MiniJson.long(e["rule_id"])
        val runId = MiniJson.long(e["run_id"])
        val name = MiniJson.str(e["rule_name"])
        val files = resources.getQuantityString(R.plurals.sorter_run_files, done, done)
        val text = buildString {
            append(
                getString(
                    when (MiniJson.str(e["op"])) {
                        "copy" -> R.string.sorter_run_copied
                        "trash" -> R.string.sorter_run_trashed
                        "delete" -> R.string.sorter_run_deleted
                        else -> R.string.sorter_run_moved
                    },
                    name, files,
                )
            )
            if (failed > 0) append(" · ").append(getString(R.string.sorter_run_failed, failed))
            if (keptAside > 0) append(" · ").append(getString(R.string.sorter_run_kept_aside, keptAside))
            if (held > 0) append(" · ").append(getString(R.string.sorter_run_held, held))
        }
        val id = runNoteId(ruleId)
        val open = PendingIntent.getActivity(
            this,
            id,
            Intent(this, SorterHistoryActivity::class.java)
                .putExtra(SorterHistoryActivity.EXTRA_RUN, runId)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val n = Notification.Builder(this, RUN_CHANNEL)
            .setSmallIcon(R.drawable.ic_copy)
            .setContentTitle(text)
            .setContentText(getString(R.string.sorter_run_open_history))
            .setContentIntent(open)
            .setAutoCancel(true)
            .setOnlyAlertOnce(true)
            .setWhen(System.currentTimeMillis())
            .setShowWhen(true)
            .build()
        getSystemService(NotificationManager::class.java).notify(id, n)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (!pruned) {
            pruned = true
            Core.background {
                val n = SorterStore.prune(this)
                if (n > 0) Log.i(TAG, "journal: $n old runs pruned")
            }
        }
        Core.background { sync() }
        // Restarted (without an intent) if the process is killed.
        return START_STICKY
    }

    override fun onDestroy() {
        if (instance === this) instance = null
        alive = false
        runCatching { NativeBridge.nativeSortEventsInterrupt() }
        handler.removeCallbacks(periodic)
        handler.removeCallbacks(statusCheck)
        Core.background { stopAll() }
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    /**
     * Background thread: run each scheduled rule whose next slot has passed
     * (once) and arm the alarm for the earliest next slot (or cancel it).
     */
    private fun tickSchedules() {
        val due = SorterSchedules.tick(this, run = true)
        scheduledCount = SorterStore.rules(this).count { it.scheduled }
        for (rule in due) SorterSchedules.runNow(this, rule)
    }

    /** Background thread: match the running watchers to the stored rules. */
    private fun sync() {
        expireTrash()
        val all = SorterStore.rules(this)
        val wanted = all.filter { it.watched }.associateBy { it.id }
        val anyScheduled = all.any { it.scheduled }
        for ((id, entry) in watches.entries.toList()) {
            val rule = wanted[id]
            if (rule == null || rule.toJson() != entry.first) {
                NativeBridge.nativeSortWatchStop(entry.second)
                watches.remove(id)
            }
        }
        failures.keys.retainAll(wanted.keys)
        val started = ArrayList<SortRuleSpec>()
        for (rule in wanted.values) {
            if (watches.containsKey(rule.id)) continue
            val json = rule.toJson()
            val id = NativeBridge.nativeSortWatchStart(Core.ctx, json.toByteArray(Charsets.UTF_8), journal(), trash())
            if (id > 0) {
                watches[rule.id] = json to id
                failures.remove(rule.id)
                started.add(rule)
            } else {
                failures[rule.id] = rule.name + ": " + Core.lastError()
                Log.w(TAG, "watch ${rule.id} failed: ${Core.lastError()}")
            }
        }
        catchUp(started)
        tickSchedules()
        val running = watches.size
        val failed = failures.size
        Core.main {
            if (wanted.isEmpty() && !anyScheduled) {
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
            } else {
                getSystemService(NotificationManager::class.java)
                    .notify(NOTIFICATION_ID, notification(running, failed))
                handler.removeCallbacks(statusCheck)
                handler.postDelayed(statusCheck, STATUS_CHECK_MS)
            }
        }
    }

    /** Background thread: count the watchers that could not watch every folder. */
    private fun refreshStatus() {
        val ours = watches.values.map { it.second }.toSet()
        val status = NativeBridge.nativeSortWatchStatus()
            ?.let { runCatching { MiniJson.arr(MiniJson.parse(String(it, Charsets.UTF_8))) }.getOrNull() }
            .orEmpty().map { MiniJson.obj(it) }.filter { MiniJson.long(it["id"]) in ours }
        partial = status.count { it["partial"] == true }
        if (status.any { it["ready"] != true }) {
            handler.postDelayed(statusCheck, STATUS_CHECK_MS)
        }
        val running = watches.size
        val failed = failures.size
        if (running == 0 && scheduledCount == 0) return
        Core.main {
            getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, notification(running, failed))
        }
    }

    /** One whole run of each rule (nothing to do = no job, no journal run). */
    private fun catchUp(rules: List<SortRuleSpec>) {
        for (rule in rules) {
            if (!rule.watched) continue
            val job = NativeBridge.nativeSortRunBackground(
                Core.ctx, rule.toJson().toByteArray(Charsets.UTF_8), journal(), trash(), TRIGGER_CATCH_UP,
            )
            when {
                job > 0 -> Log.i(TAG, "catch-up of rule ${rule.id}: job $job")
                job < 0 -> Log.w(TAG, "catch-up of rule ${rule.id} failed: ${Core.lastError()}")
            }
        }
    }

    /** Trashed runs older than 30 days go for good (service start and each sweep). */
    private fun expireTrash() {
        val r = SorterStore.trash(this, 2)
        val removed = MiniJson.long(r?.get("removed"))
        if (removed > 0) Log.i(TAG, "trash expiry removed $removed runs")
    }

    private fun stopAll() {
        for ((_, entry) in watches) NativeBridge.nativeSortWatchStop(entry.second)
        watches.clear()
    }

    private fun journal(): ByteArray = SorterStore.journal(this).absolutePath.toByteArray(Charsets.UTF_8)

    /** Null: Rust puts a Delete rule's files in the source volume's `.blazer-trash`. */
    private fun trash(): ByteArray? = null

    private fun createChannel() {
        val manager = getSystemService(NotificationManager::class.java)
        if (manager.getNotificationChannel(CHANNEL) == null) {
            manager.createNotificationChannel(
                NotificationChannel(CHANNEL, getString(R.string.sorter_service_channel), NotificationManager.IMPORTANCE_MIN)
            )
        }
        if (manager.getNotificationChannel(RUN_CHANNEL) == null) {
            manager.createNotificationChannel(
                NotificationChannel(RUN_CHANNEL, getString(R.string.sorter_run_channel), NotificationManager.IMPORTANCE_LOW)
            )
        }
    }

    private fun notification(running: Int, failed: Int): Notification {
        val open = PendingIntent.getActivity(
            this,
            1,
            Intent(this, PaneActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val text = buildString {
            if (running > 0 || scheduledCount == 0) {
                append(resources.getQuantityString(R.plurals.sorter_service_watching, running, running))
            }
            if (scheduledCount > 0) {
                if (isNotEmpty()) append(" · ")
                append(getString(R.string.sorter_service_scheduled, scheduledCount))
            }
            if (failed > 0) append(" · ").append(getString(R.string.sorter_service_failed, failed))
            if (partial > 0) append(" · ").append(getString(R.string.sorter_service_partial, partial))
        }
        return Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_copy)
            .setContentTitle(getString(R.string.sorter_title))
            .setContentText(text)
            .setContentIntent(open)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .build()
    }

    companion object {
        private const val TAG = "blazer-sorter"
        private const val CHANNEL = "sorter"
        private const val NOTIFICATION_ID = 0x50f7
        private const val RUN_CHANNEL = "sorter_runs"

        /** `nativeSortRunBackground` triggers. */
        const val TRIGGER_CATCH_UP = 1
        const val TRIGGER_SCHEDULE = 2

        /** One notification id per rule (never the service's own). */
        fun runNoteId(ruleId: Long): Int = 0x5200 + (ruleId % 0x1000).toInt()

        /** Catch-up period (deferred while the phone sleeps; that is fine). */
        const val CATCH_UP_MS = 6L * 60 * 60 * 1000

        /** The running service (main thread writes). */
        @Volatile
        var instance: SorterService? = null
            private set

        /** When to look at the watchers' folder counts after a (re)start. */
        private const val STATUS_CHECK_MS = 20_000L

        /**
         * Start (or re-sync) the service when a rule should watch or has a
         * schedule, stop it when none does.  Safe to call often: after every
         * rule change, when the browser opens, at boot and after an app update.
         */
        fun sync(context: Context) {
            val intent = Intent(context, SorterService::class.java)
            if (SorterStore.rules(context).any { it.watched || it.scheduled }) {
                runCatching { context.startForegroundService(intent) }
                    .onFailure { Log.w(TAG, "cannot start the sorter service: $it") }
            } else {
                context.stopService(intent)
                // no rule left with a schedule: drop the armed alarm now, not at its next firing
                val app = context.applicationContext
                Core.background { SorterSchedules.tick(app, run = false) }
            }
        }
    }
}

/**
 * A scheduled rule's slot (the inexact alarm [SorterSchedules] arms).  It never
 * relies on starting the foreground service (not allowed from an inexact
 * alarm on Android 12+): the next alarm is armed FIRST, then the due rules go
 * to a JobScheduler job ([SorterScheduleJob]); a failure is logged and shows
 * in the History ("scheduled run could not start").
 */
class SorterAlarmReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val app = context.applicationContext
        val pending = goAsync()
        Thread({
            try {
                val due = SorterSchedules.tick(app, run = true)
                if (due.isNotEmpty()) SorterSchedules.enqueue(app, due)
            } catch (e: Throwable) {
                Log.w("blazer-sorter", "schedule alarm: $e")
                SorterSchedules.recordFailure(app, null, e.toString())
            } finally {
                pending.finish()
            }
        }, "blazer-sort-alarm").start()
    }
}

/**
 * Boot, app update, clock or time zone change: re-arm the schedule alarm
 * first (a changed clock moves every slot; alarms do not survive a reboot),
 * then bring the on-arrival and scheduled rules back.
 */
class SorterBootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        when (intent.action) {
            Intent.ACTION_BOOT_COMPLETED, Intent.ACTION_MY_PACKAGE_REPLACED,
            Intent.ACTION_TIME_CHANGED, Intent.ACTION_TIMEZONE_CHANGED -> {
                val app = context.applicationContext
                val pending = goAsync()
                Thread({
                    try {
                        runCatching { SorterSchedules.tick(app, run = false) }
                            .onFailure { Log.w("blazer-sorter", "re-arm: $it") }
                        // these broadcasts may start a foreground service
                        SorterService.sync(app)
                    } finally {
                        pending.finish()
                    }
                }, "blazer-sort-boot").start()
            }
        }
    }
}

/**
 * Runs the scheduled rules an alarm found due (review 5 item 3).
 *
 * What the Android documentation allows (targetSdk 36, checked 2026-12-16,
 * developer.android.com "Restrictions on starting a foreground service from
 * the background" and "User-initiated data transfer"): a JobService's
 * `onStartJob` is NOT an exemption for starting a foreground service from
 * the background (the list names visible activities, notifications /
 * widgets, exact alarms for a user-requested action, boot / package
 * replaced / time broadcasts, battery optimisation turned off, ...), and a
 * user-initiated data transfer job can only be SCHEDULED while the app is
 * visible or may start activities from the background — never from our
 * inexact alarm.  So neither is a general answer.  What this job does:
 *
 * 1. If the sorter's foreground service already runs in this process, or
 *    starting it is allowed right now (the app is exempt, e.g. battery
 *    optimisation off — the start is TRIED, a refusal is caught), the runs
 *    are started and the foreground service keeps the process alive: the
 *    job ends at once, nothing waits for a job time limit.
 * 2. Otherwise the runs go on inside this (regular / expedited) job, with no
 *    own time cap.  When the system stops the job ([onStopJob]: its time
 *    limit, a constraint, system health), the runs are cancelled through
 *    their cancel tokens (the engine removes its temps, the sorter writes
 *    the journal and puts kept files back), [onStopJob] waits up to
 *    [STOP_WAIT_MS] for that, re-arms the next alarm and returns true: the
 *    system reschedules the job, and the rules not finished stay pending
 *    ([ScheduleQueue], persisted) for it.
 *
 * The rule ids live in [ScheduleQueue], not in the job's extras: an alarm
 * while the job runs only adds ids there; the same JOB_ID is never
 * re-scheduled while it runs (that would stop the running job).
 */
class SorterScheduleJob : JobService() {
    @Volatile
    private var stopped = false

    /** Engine job -> rule id of the runs this job waits for. */
    private val running = java.util.concurrent.ConcurrentHashMap<Long, Long>()

    override fun onStartJob(params: JobParameters): Boolean {
        val q = SorterSchedules.queue(this)
        q.start()
        // ids an older build put in the extras
        params.extras.getLongArray(EXTRA_RULES)?.let { q.offer(it.toList()) }
        Thread({ work(params, q) }, "blazer-sort-schedule").start()
        return true
    }

    private fun work(params: JobParameters, q: ScheduleQueue) {
        try {
            while (!stopped) {
                val batch = q.next() ?: break
                val rules = SorterStore.rules(this).filter { it.id in batch && it.scheduled }
                q.done(batch - rules.map { it.id }.toSet()) // deleted or no longer scheduled
                if (foregroundHolds()) {
                    // the foreground service keeps the process: the runs go on there
                    for (rule in rules) SorterSchedules.runNow(this, rule)
                    q.done(rules.map { it.id })
                    continue
                }
                for (rule in rules) {
                    val job = SorterSchedules.runNow(this, rule)
                    if (job > 0) running[job] = rule.id else q.done(listOf(rule.id))
                }
                while (!stopped && running.keys.any { isRunning(it) }) Thread.sleep(500)
                if (stopped) return // onStopJob cancelled them; their ids stay pending
                q.done(running.values.toList())
                running.clear()
            }
        } catch (e: Throwable) {
            Log.w("blazer-sorter", "schedule job: $e")
            SorterSchedules.recordFailure(this, null, e.toString())
            q.stopped()
        } finally {
            if (!stopped) jobFinished(params, false)
        }
    }

    /** True when the sorter's foreground service runs, or may be started now. */
    private fun foregroundHolds(): Boolean {
        if (SorterService.instance != null) return true
        return try {
            startForegroundService(Intent(this, SorterService::class.java))
            true
        } catch (e: Exception) {
            // ForegroundServiceStartNotAllowedException: not exempt right now
            Log.i("blazer-sorter", "schedule job runs the rules itself: $e")
            false
        }
    }

    /**
     * The system stops the job: cancel the runs cleanly, wait briefly for the
     * engine to remove its temps and the sorter to write its journal, arm the
     * next alarm, and ask to be rescheduled (the unfinished rules stay pending).
     */
    override fun onStopJob(params: JobParameters): Boolean {
        stopped = true
        val jobs = running.keys.toList()
        for (job in jobs) runCatching { NativeBridge.nativeJobCancel(Core.ctx, job) }
        val t0 = System.currentTimeMillis()
        while (jobs.any { isRunning(it) } && System.currentTimeMillis() - t0 < STOP_WAIT_MS) Thread.sleep(50)
        runCatching { SorterSchedules.tick(this, run = false) }.onFailure { Log.w("blazer-sorter", "re-arm: $it") }
        SorterSchedules.queue(this).stopped()
        return true
    }

    private fun isRunning(job: Long): Boolean =
        NativeBridge.nativeJobSnapshot(Core.ctx, job)?.let { JobSnapshot.decode(it) }?.isFinished == false

    companion object {
        /** Older builds passed the rule ids here; read once, then [ScheduleQueue]. */
        const val EXTRA_RULES = "rules"
        const val JOB_ID = 0x50f8

        /** How long [onStopJob] waits for cancelled runs to clean up (it runs on the main thread). */
        private const val STOP_WAIT_MS = 3_000L
    }
}

/**
 * The scheduled rules waiting for [SorterScheduleJob] (pure, tested): ids are
 * persisted through [load] / [save], removed only once their run finished
 * (or cannot run), and [offer] says whether the job must be scheduled — never
 * while one runs (re-scheduling the same job id would stop it).
 */
class ScheduleQueue(private val load: () -> Set<Long>, private val save: (Set<Long>) -> Unit) {
    private val lock = Any()

    @Volatile
    var active = false
        private set

    /** Adds [ids]; true when the caller must schedule the job (none runs). */
    fun offer(ids: Collection<Long>): Boolean = synchronized(lock) {
        save(load() + ids)
        !active
    }

    /** The job started. */
    fun start() = synchronized(lock) { active = true }

    /** The rules to run now, or null: nothing left, the job ends. */
    fun next(): Set<Long>? = synchronized(lock) {
        val p = load()
        if (p.isEmpty()) {
            active = false
            null
        } else {
            p
        }
    }

    /** These rules' runs finished (or cannot run): no longer pending. */
    fun done(ids: Collection<Long>) = synchronized(lock) {
        if (ids.isNotEmpty()) save(load() - ids.toSet())
    }

    /** The system stopped the job: the ids stay pending for its reschedule. */
    fun stopped() = synchronized(lock) { active = false }

    fun pending(): Set<Long> = synchronized(lock) { load() }
}

/**
 * The schedule clock, pure (tested): per scheduled rule a slot base and the
 * schedule it was set for.  A rule new, changed, turned on or imported starts
 * from now (never runs at once); a clock set back past the base starts from
 * now too; a slot that has passed runs ONCE, however many were missed (also
 * after a clock jump forward), and the base becomes now.
 */
object ScheduleClock {
    data class Slot(val sig: String, val base: Long)

    /** [due] to run now, the new [slots] (rules no longer scheduled dropped), the [next] alarm. */
    data class Tick(val due: List<SortRuleSpec>, val slots: Map<Long, Slot>, val next: Long?)

    fun tick(rules: List<SortRuleSpec>, slots: Map<Long, Slot>, now: Long, run: Boolean, zone: ZoneId = ZoneId.systemDefault()): Tick {
        val out = HashMap<Long, Slot>()
        val due = ArrayList<SortRuleSpec>()
        var next: Long? = null
        for (rule in rules) {
            if (!rule.scheduled) continue
            val s = rule.schedule ?: continue
            val sig = s.encode()
            var base = slots[rule.id]?.takeIf { it.sig == sig && it.base <= now }?.base ?: now
            if (run && now >= s.nextAfter(base, zone)) {
                due.add(rule)
                base = now
            }
            out[rule.id] = Slot(sig, base)
            val at = s.nextAfter(base, zone)
            next = if (next == null) at else minOf(next, at)
        }
        return Tick(due, out, next)
    }
}

/** The schedule's state ([ScheduleClock] slots in [PREFS]), alarm and failures. */
object SorterSchedules {
    private const val TAG = "blazer-sorter"

    /** Slot bases: `sig_<id>` (the schedule) and `base_<id>` (ms). */
    const val PREFS = "sorter_schedule"

    /** "scheduled run could not start" records for the History. */
    private const val FAIL_PREFS = "sorter_schedule_failures"
    private const val FAILS_KEPT = 20
    private val LOCK = Any()

    /**
     * Takes the due rules (with [run]; their base becomes now) and ARMS the
     * next alarm before anything runs.  Serialized: an alarm and the service
     * never both take the same slot.
     */
    fun tick(context: Context, run: Boolean): List<SortRuleSpec> = synchronized(LOCK) {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val slots = HashMap<Long, ScheduleClock.Slot>()
        for (k in prefs.all.keys) {
            val id = k.substringAfter('_').toLongOrNull() ?: continue
            if (!k.startsWith("base_")) continue
            val sig = prefs.getString("sig_$id", null) ?: continue
            slots[id] = ScheduleClock.Slot(sig, prefs.getLong(k, -1L))
        }
        val t = ScheduleClock.tick(SorterStore.rules(context), slots, System.currentTimeMillis(), run)
        val edit = prefs.edit().clear()
        for ((id, slot) in t.slots) edit.putString("sig_$id", slot.sig).putLong("base_$id", slot.base)
        edit.commit()
        arm(context, t.next)
        t.due
    }

    private fun arm(context: Context, at: Long?) {
        val alarms = context.getSystemService(AlarmManager::class.java)
        val pi = PendingIntent.getBroadcast(
            context, 0, Intent(context, SorterAlarmReceiver::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        if (at == null) alarms.cancel(pi) else alarms.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, at, pi)
    }

    /** Starts [rule]'s background run here and now; its job (0 nothing to do / queued, -1 failed and recorded). */
    fun runNow(context: Context, rule: SortRuleSpec): Long {
        val job = runCatching {
            NativeBridge.nativeSortRunBackground(
                Core.ctx,
                rule.toJson().toByteArray(Charsets.UTF_8),
                SorterStore.journal(context).absolutePath.toByteArray(Charsets.UTF_8),
                null,
                SorterService.TRIGGER_SCHEDULE,
            )
        }.getOrElse {
            recordFailure(context, rule, it.toString())
            return -1
        }
        when {
            job > 0 -> Log.i(TAG, "scheduled run of rule ${rule.id}: job $job")
            job < 0 -> recordFailure(context, rule, Core.lastError())
        }
        return job
    }

    /** Rule ids waiting for [SorterScheduleJob]; survives the process. */
    private const val PENDING_PREFS = "sorter_schedule_pending"

    @Volatile
    private var queueInstance: ScheduleQueue? = null

    /** The one [ScheduleQueue] of the process. */
    fun queue(context: Context): ScheduleQueue = queueInstance ?: synchronized(LOCK) {
        queueInstance ?: run {
            val prefs = context.applicationContext.getSharedPreferences(PENDING_PREFS, Context.MODE_PRIVATE)
            ScheduleQueue(
                load = { prefs.getString("ids", "").orEmpty().split(',').mapNotNull { it.toLongOrNull() }.toSet() },
                save = { ids -> prefs.edit().putString("ids", ids.joinToString(",")).commit() },
            ).also { queueInstance = it }
        }
    }

    /**
     * Hands [due] to the JobScheduler job: the ids join the pending queue;
     * the job is scheduled only when none runs (a running job picks them up
     * itself — re-scheduling its id would stop it).
     */
    fun enqueue(context: Context, due: List<SortRuleSpec>) {
        if (!queue(context).offer(due.map { it.id })) {
            Log.i(TAG, "scheduled rules queued for the running job: ${due.map { it.id }}")
            return
        }
        val js = context.getSystemService(JobScheduler::class.java)
        val component = ComponentName(context, SorterScheduleJob::class.java)
        // expedited first (runs at once); without quota a plain job with a deadline
        val expedited = JobInfo.Builder(SorterScheduleJob.JOB_ID, component).setExpedited(true).build()
        var result = runCatching { js.schedule(expedited) }.getOrDefault(JobScheduler.RESULT_FAILURE)
        if (result != JobScheduler.RESULT_SUCCESS) {
            val plain = JobInfo.Builder(SorterScheduleJob.JOB_ID, component)
                .setOverrideDeadline(10L * 60 * 1000).build()
            result = runCatching { js.schedule(plain) }
                .onFailure { Log.w(TAG, "schedule job: $it") }
                .getOrDefault(JobScheduler.RESULT_FAILURE)
        }
        if (result != JobScheduler.RESULT_SUCCESS) {
            queue(context).done(due.map { it.id })
            for (rule in due) recordFailure(context, rule, "the system refused the job")
        }
    }

    /** Logs and keeps "scheduled run could not start" for the History (the last [FAILS_KEPT]). */
    fun recordFailure(context: Context, rule: SortRuleSpec?, why: String) {
        Log.w(TAG, "scheduled run of ${rule?.name ?: "the schedule"} could not start: $why")
        synchronized(LOCK) {
            val prefs = context.getSharedPreferences(FAIL_PREFS, Context.MODE_PRIVATE)
            val line = listOf(System.currentTimeMillis().toString(), rule?.name.orEmpty(), why.replace('\n', ' '))
                .joinToString("\t")
            val all = (prefs.getString("list", "").orEmpty().lines().filter { it.isNotBlank() } + line).takeLast(FAILS_KEPT)
            prefs.edit().putString("list", all.joinToString("\n")).commit()
        }
    }

    /** The recorded failures, newest first: (time ms, rule name, why). */
    fun failures(context: Context): List<Triple<Long, String, String>> =
        context.getSharedPreferences(FAIL_PREFS, Context.MODE_PRIVATE).getString("list", "").orEmpty()
            .lines().filter { it.isNotBlank() }.mapNotNull {
                val f = it.split('\t', limit = 3)
                val t = f.getOrNull(0)?.toLongOrNull() ?: return@mapNotNull null
                Triple(t, f.getOrNull(1).orEmpty(), f.getOrNull(2).orEmpty())
            }.reversed()

    fun clearFailures(context: Context) {
        context.getSharedPreferences(FAIL_PREFS, Context.MODE_PRIVATE).edit().clear().apply()
    }
}
