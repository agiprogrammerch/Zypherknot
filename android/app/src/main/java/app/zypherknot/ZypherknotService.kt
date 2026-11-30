package app.zypherknot

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.lifecycle.LifecycleService

/**
 * Always-on client connection service (skeleton for M0.8).
 *
 * The foreground notification exists so the service lifecycle, channel, and
 * FGS type (`connectedDevice`) are correct before M1 wires the control
 * client. M4 adds `mediaProjection` and M1 adds `microphone` types, both
 * gated by the features that need them.
 */
class ZypherknotService : LifecycleService() {

    override fun onCreate() {
        super.onCreate()
        createChannel()
        startForeground(NOTIFICATION_ID, buildNotification("Disconnected"))
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        super.onStartCommand(intent, flags, startId)
        // M1: the control client starts here (discovery -> pairing -> keepalive).
        return START_STICKY
    }

    private fun createChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val channel = NotificationChannel(
                CHANNEL_ID,
                "Host connection",
                NotificationManager.IMPORTANCE_LOW,
            ).apply {
                description = "Shows whether this device is connected to a host"
                setShowBadge(false)
            }
            val manager = getSystemService(NotificationManager::class.java)
            manager.createNotificationChannel(channel)
        }
    }

    private fun buildNotification(state: String): Notification {
        val pending = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setContentTitle("Zypherknot")
            .setContentText(state)
            .setSmallIcon(R.drawable.ic_launcher)
            .setContentIntent(pending)
            .setOngoing(true)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .build()
    }

    companion object {
        const val CHANNEL_ID = "zypherknot.connection"
        const val NOTIFICATION_ID = 1001

        /** Start the service (idempotent). */
        fun start(context: Context) {
            context.startService(Intent(context, ZypherknotService::class.java))
        }
    }
}