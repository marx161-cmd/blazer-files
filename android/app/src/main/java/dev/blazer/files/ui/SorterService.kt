package dev.blazer.files.ui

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

    /** Re-reads the watchers' status once their start-up walks are done. */
    private val statusCheck = Runnable { Core.background { refreshStatus() } }

    private val periodic = object : Runnable {
        override fun run() {
            Core.background {
                expireTrash()
                catchUp(SorterStore.rules(this@SorterService).filter { it.watched })
            }
            handler.postDelayed(this, CATCH_UP_MS)
        }
    }

    override fun onCreate() {
        super.onCreate()
        createChannel()
        // Before anything can stop the service (a foreground-start rule).
        startForeground(NOTIFICATION_ID, notification(0, 0), ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        handler.postDelayed(periodic, CATCH_UP_MS)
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
        handler.removeCallbacks(periodic)
        handler.removeCallbacks(statusCheck)
        Core.background { stopAll() }
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    /** Background thread: match the running watchers to the stored rules. */
    private fun sync() {
        expireTrash()
        val wanted = SorterStore.rules(this).filter { it.watched }.associateBy { it.id }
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
        val running = watches.size
        val failed = failures.size
        Core.main {
            if (wanted.isEmpty()) {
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
        if (running == 0) return
        Core.main {
            getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, notification(running, failed))
        }
    }

    /** One whole run of each rule (nothing to do = no job, no journal run). */
    private fun catchUp(rules: List<SortRuleSpec>) {
        for (rule in rules) {
            if (!rule.watched) continue
            val job = NativeBridge.nativeSortRun(
                Core.ctx, rule.toJson().toByteArray(Charsets.UTF_8), journal(), trash(),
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
    }

    private fun notification(running: Int, failed: Int): Notification {
        val open = PendingIntent.getActivity(
            this,
            1,
            Intent(this, PaneActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val text = buildString {
            append(resources.getQuantityString(R.plurals.sorter_service_watching, running, running))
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

        /** Catch-up period (deferred while the phone sleeps; that is fine). */
        const val CATCH_UP_MS = 6L * 60 * 60 * 1000

        /** When to look at the watchers' folder counts after a (re)start. */
        private const val STATUS_CHECK_MS = 20_000L

        /**
         * Start (or re-sync) the service when a rule should watch, stop it when
         * none should.  Safe to call often: after every rule change, when the
         * browser opens, at boot and after an app update.
         */
        fun sync(context: Context) {
            val intent = Intent(context, SorterService::class.java)
            if (SorterStore.rules(context).any { it.watched }) {
                runCatching { context.startForegroundService(intent) }
                    .onFailure { Log.w(TAG, "cannot start the sorter service: $it") }
            } else {
                context.stopService(intent)
            }
        }
    }
}

/** Boot and app update: bring the on-arrival rules back. */
class SorterBootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        when (intent.action) {
            Intent.ACTION_BOOT_COMPLETED, Intent.ACTION_MY_PACKAGE_REPLACED -> SorterService.sync(context)
        }
    }
}
