package dev.blazer.files.ui

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.IBinder
import dev.blazer.files.Format
import dev.blazer.files.R
import dev.blazer.files.wire.JobSnapshot

/**
 * Foreground service that keeps a transfer alive and visible after the
 * progress dialog is dismissed ("run in background").
 *
 * `startForeground` is called in `onCreate`, before any path can reach
 * `stopSelf` (review C3: a fast job used to stop the service before its
 * foreground start, which the framework treats as a crash).  The notification
 * always carries a Cancel action while a job waits for an answer, so a
 * question can be ended without the app in front (review R1).
 */
class TransferService : Service(), Transfers.Listener {

    private var lastStartId = 0

    override fun onCreate() {
        super.onCreate()
        createChannel()
        // Must happen before anything can stop the service.
        startForegroundCompat(idleNotification())
        Transfers.addListener(this)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        lastStartId = startId
        val active = Transfers.activeJobs()
        if (active.isEmpty() && Transfers.pendingQuestions().isEmpty()) {
            stopSelfResult(startId)
        } else {
            getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, buildNotification(active))
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        Transfers.removeListener(this)
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    /**
     * Android 15+ limits `dataSync` foreground services (about 6 h per 24 h)
     * and calls this.  Without it the process is crashed (review F16).
     */
    override fun onTimeout(startId: Int) {
        for (job in Transfers.activeJobs()) Transfers.cancel(job.id)
        getSystemService(NotificationManager::class.java).cancel(NOTIFICATION_ID)
        stopSelfResult(startId)
    }

    override fun onJobsChanged() {
        val active = Transfers.activeJobs()
        val questions = Transfers.pendingQuestions()
        if (active.isEmpty() && questions.isEmpty()) {
            getSystemService(NotificationManager::class.java).cancel(NOTIFICATION_ID)
            stopSelfResult(lastStartId)
            return
        }
        getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, buildNotification(active))
    }

    override fun onAllDone() {
        getSystemService(NotificationManager::class.java).cancel(NOTIFICATION_ID)
        stopSelfResult(lastStartId)
    }

    private fun createChannel() {
        val manager = getSystemService(NotificationManager::class.java)
        if (manager.getNotificationChannel(CHANNEL) == null) {
            manager.createNotificationChannel(
                NotificationChannel(
                    CHANNEL,
                    getString(R.string.transfer_service_channel),
                    NotificationManager.IMPORTANCE_LOW,
                )
            )
        }
    }

    private fun startForegroundCompat(notification: Notification) {
        startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
    }

    private fun idleNotification(): Notification = Notification.Builder(this, CHANNEL)
        .setSmallIcon(R.drawable.ic_copy)
        .setContentTitle(getString(R.string.transfer_service_title))
        .setContentIntent(openIntent())
        .setOngoing(true)
        .setOnlyAlertOnce(true)
        .build()

    private fun openIntent(): PendingIntent {
        val intent = Intent(this, PaneActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP)
        return PendingIntent.getActivity(
            this,
            0,
            intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
    }

    private fun buildNotification(active: List<Transfers.Job>): Notification {
        val primary = active.firstOrNull() ?: Transfers.allJobs().lastOrNull()
        val builder = Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_copy)
            .setContentTitle(primary?.title() ?: getString(R.string.transfer_service_title))
            .setContentIntent(openIntent())
            .setOngoing(true)
            .setOnlyAlertOnce(true)

        if (primary != null) {
            val total = primary.bytesTotal
            val done = primary.bytesDone
            if (total > 0) {
                builder.setProgress(1000, ((done * 1000) / total).toInt(), false)
            } else {
                builder.setProgress(0, 0, true)
            }
            val counts = getString(
                R.string.transfer_files,
                primary.filesDone.toString(),
                primary.filesTotal.toString(),
            )
            val speed = if (primary.rate > 0) "  ·  " + getString(R.string.transfer_speed, Format.size(primary.rate)) else ""
            builder.setContentText(primary.name.ifEmpty { counts + speed })
            if (active.size > 1) builder.setSubText("${active.size} operations")
        }

        // One action that always ends a parked question.
        val pending = Transfers.pendingQuestions().firstOrNull()
        if (pending != null) {
            val job = Transfers.find(pending.jobId)
            builder.setContentText(getString(R.string.transfer_question_conflict, pending.question.dstName.ifEmpty { pending.question.srcName }))
            builder.addAction(
                Notification.Action.Builder(
                    null,
                    getString(R.string.action_cancel),
                    cancelIntent(pending.jobId),
                ).build()
            )
        } else if (primary != null && primary.isActive) {
            builder.addAction(
                Notification.Action.Builder(
                    null,
                    getString(R.string.action_cancel),
                    cancelIntent(primary.id),
                ).build()
            )
            if (jobStatePaused(primary)) {
                builder.addAction(
                    Notification.Action.Builder(
                        null,
                        getString(R.string.action_resume),
                        controlIntent(TransferCancelReceiver.ACTION_RESUME, primary.id),
                    ).build()
                )
            } else {
                builder.addAction(
                    Notification.Action.Builder(
                        null,
                        getString(R.string.action_pause),
                        controlIntent(TransferCancelReceiver.ACTION_PAUSE, primary.id),
                    ).build()
                )
            }
        }
        return builder.build()
    }

    private fun jobStatePaused(job: Transfers.Job): Boolean = job.isPaused

    private fun cancelIntent(jobId: Long): PendingIntent =
        controlIntent(TransferCancelReceiver.ACTION_CANCEL, jobId)

    private fun controlIntent(action: String, jobId: Long): PendingIntent {
        val intent = Intent(this, TransferCancelReceiver::class.java)
            .setAction(action)
            .putExtra(TransferCancelReceiver.EXTRA_JOB, jobId)
        return PendingIntent.getBroadcast(
            this,
            (jobId * 10 + action.hashCode() % 10).toInt(),
            intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
    }

    companion object {
        private const val CHANNEL = "transfers"
        private const val NOTIFICATION_ID = 41

        fun ensureRunning(context: Context) {
            context.startForegroundService(Intent(context, TransferService::class.java))
        }
    }
}
