package dev.blazer.files.ui

import android.app.AlarmManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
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
 * Schedules: a rule with a schedule keeps this service up too.  Each tick
 * (service start = boot / app update / rule change, the alarm, the 6-hour
 * sweep) runs every scheduled rule whose next slot has passed — once, however
 * many slots were missed — as a background run (plan + run in one go: Delete
 * into the trash, journal + Undo, files undone by hand left alone, a run with
 * nothing to do starts no job), then arms ONE inexact allow-while-idle
 * RTC_WAKEUP alarm ([SorterAlarmReceiver]) for the earliest next slot.  The
 * slot base (last run, or when the schedule was set or turned on) lives in
 * [SCHED_PREFS]; changing the schedule or turning the rule off resets it, so
 * an edit never runs at once.  Alarms do not survive a reboot: the boot
 * receiver starts the service, whose first tick runs missed slots and re-arms.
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

    /** The alarm went off: run the due scheduled rules, then [done]. */
    fun alarm(done: () -> Unit) {
        Core.background {
            try {
                tickSchedules()
            } finally {
                done()
            }
        }
    }

    /**
     * Background thread: run each scheduled rule whose next slot has passed
     * (once), then arm the alarm for the earliest next slot (or cancel it).
     */
    private fun tickSchedules() {
        val prefs = getSharedPreferences(SCHED_PREFS, MODE_PRIVATE)
        val now = System.currentTimeMillis()
        val rules = SorterStore.rules(this).filter { it.scheduled }
        val edit = prefs.edit()
        // a rule off, deleted or without a schedule starts afresh when it comes back
        val keep = rules.map { it.id.toString() }.toSet()
        for (k in prefs.all.keys) if (k.substringAfter('_') !in keep) edit.remove(k)
        var next: Long? = null
        for (rule in rules) {
            val s = rule.schedule ?: continue
            val sig = s.encode()
            var base = prefs.getLong("base_${rule.id}", -1L)
            // new, changed, or the clock went back past it: from now on
            if (prefs.getString("sig_${rule.id}", null) != sig || base < 0 || base > now) {
                base = now
                edit.putString("sig_${rule.id}", sig).putLong("base_${rule.id}", base)
            }
            if (now >= s.nextAfter(base)) {
                val job = NativeBridge.nativeSortRunBackground(
                    Core.ctx, rule.toJson().toByteArray(Charsets.UTF_8), journal(), trash(), TRIGGER_SCHEDULE,
                )
                when {
                    job > 0 -> Log.i(TAG, "scheduled run of rule ${rule.id}: job $job")
                    job < 0 -> Log.w(TAG, "scheduled run of rule ${rule.id} failed: ${Core.lastError()}")
                }
                base = now
                edit.putLong("base_${rule.id}", base)
            }
            val at = s.nextAfter(base)
            next = if (next == null) at else minOf(next, at)
        }
        edit.apply()
        scheduledCount = rules.size
        val alarms = getSystemService(AlarmManager::class.java)
        val pi = PendingIntent.getBroadcast(
            this, 0, Intent(this, SorterAlarmReceiver::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        if (next == null) alarms.cancel(pi) else alarms.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, next, pi)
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

        /** Slot bases of scheduled rules: `sig_<id>` (the schedule) and `base_<id>` (ms). */
        const val SCHED_PREFS = "sorter_schedule"

        /** The running service, for the alarm (main thread writes). */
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
            }
        }
    }
}

/**
 * A scheduled rule's slot (the inexact alarm [SorterService] arms).  The
 * running service runs the due rules; if it is not running (killed), it is
 * started and its first tick does the same.
 */
class SorterAlarmReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val service = SorterService.instance
        if (service == null) {
            SorterService.sync(context)
            return
        }
        val pending = goAsync()
        service.alarm { pending.finish() }
    }
}

/** Boot and app update: bring the on-arrival and scheduled rules back. */
class SorterBootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        when (intent.action) {
            Intent.ACTION_BOOT_COMPLETED, Intent.ACTION_MY_PACKAGE_REPLACED -> SorterService.sync(context)
        }
    }
}
