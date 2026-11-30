package dev.blazer.files.ui

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/**
 * Notification actions: cancel, pause or resume a job without opening the app.
 * The receiver is not exported; the PendingIntents are explicit.
 */
class TransferCancelReceiver : BroadcastReceiver() {

    override fun onReceive(context: Context, intent: Intent) {
        val jobId = intent.getLongExtra(EXTRA_JOB, -1)
        if (jobId <= 0) return
        when (intent.action) {
            ACTION_CANCEL -> Transfers.cancel(jobId)
            ACTION_PAUSE -> Transfers.pause(jobId)
            ACTION_RESUME -> Transfers.resume(jobId)
        }
    }

    companion object {
        const val EXTRA_JOB = "dev.blazer.files.JOB"
        const val ACTION_CANCEL = "dev.blazer.files.CANCEL"
        const val ACTION_PAUSE = "dev.blazer.files.PAUSE"
        const val ACTION_RESUME = "dev.blazer.files.RESUME"
    }
}
