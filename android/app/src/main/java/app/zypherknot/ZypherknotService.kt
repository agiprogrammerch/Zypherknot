package app.zypherknot

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.wifi.WifiManager
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import androidx.lifecycle.LifecycleService
import app.zypherknot.core.ControlClient
import app.zypherknot.core.LinkBus
import app.zypherknot.core.LinkController
import app.zypherknot.pairing.PairingLink
import app.zypherknot.ui.HostLink
import app.zypherknot.ui.LinkState

/**
 * Always-on client connection service.
 *
 * The client used to live inside MainActivity, which meant the link died with
 * the screen: rotation closed it, and Doze / screen-off / a background kill
 * dropped it silently. The connection now lives here, in a foreground service
 * with the `connectedDevice` FGS type, so the daemon's socket — and the Wi-Fi
 * radio behind it — stay up while the app is in the background.
 *
 * What this service owns:
 *  - the [ControlClient] (through [LinkController], one per process);
 *  - a WifiLock, so the radio does not power down while a link is up;
 *  - the foreground notification that says what the link is doing.
 *
 * It does not own the pairing link itself: that is remembered on disk, so
 * START_STICKY can bring the link back after the process is killed.
 */
class ZypherknotService : LifecycleService() {

    /** Wi-Fi radio held while a link is up (see [acquireWifiLock]). */
    private var wifiLock: WifiManager.WifiLock? = null

    private var detach: (() -> Unit)? = null

    override fun onCreate() {
        super.onCreate()
        createChannel()
        startForegroundCompat(buildNotification("Disconnected"))
        // Publish link state into the notification without ever holding the
        // Activity: the service subscribes, the Activity subscribes, both read
        // the same bus.
        detach = LinkBus.observe { link -> update(link) }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        super.onStartCommand(intent, flags, startId)
        val host = intent?.getStringExtra(EXTRA_HOST)
        if (host.isNullOrEmpty()) {
            // No explicit link: come back to the host we last paired with, so a
            // process restart (START_STICKY) is not the end of the link.
            reconnectRemembered()
            return START_STICKY
        }
        val port = intent.getIntExtra(EXTRA_PORT, 0)
        val fingerprint = intent.getStringExtra(EXTRA_FINGERPRINT).orEmpty()
        val code = intent.getStringExtra(EXTRA_CODE).orEmpty()
        val deviceName = intent.getStringExtra(EXTRA_DEVICE_NAME).orEmpty()
        val deviceLabel = intent.getStringExtra(EXTRA_DEVICE_LABEL).orEmpty()
        if (port !in 1..65535 || fingerprint.isEmpty()) {
            stopSelf()
            return START_NOT_STICKY
        }
        // Remember the link and hand it to the process-scoped client. Going
        // through LinkController.connect here would start *this* service again
        // and loop, so the service talks to the client directly.
        val link = PairingLink(host = host, port = port, fingerprint = fingerprint, code = code)
        LinkController.rememberLink(this, link, deviceLabel.ifEmpty { "Android device" })
        LinkController.client(this)
            .connect(link, deviceName.ifEmpty { "Android device" }, deviceLabel.ifEmpty { "Android device" })
        return START_STICKY
    }

    override fun onDestroy() {
        detach?.invoke()
        detach = null
        releaseWifiLock()
        // Only stop a connection that actually exists: creating one here just
        // to stop it was the leak that dropped the link on every rotation.
        LinkController.stopIfRunning()
        super.onDestroy()
    }

    /** Repaint the notification from the latest link state. */
    private fun update(link: HostLink) {
        notificationManager().notify(NOTIFICATION_ID, buildNotification(notificationText(link)))
        if (link.connected) acquireWifiLock() else releaseWifiLock()
    }

    /** The one line the notification carries. */
    private fun notificationText(link: HostLink): String = when {
        link.connected && link.host != null -> "Connected to ${link.host}"
        link.state == LinkState.AWAITING_APPROVAL ->
            "Waiting for approval on ${link.host ?: "the host"}"

        link.state == LinkState.CONNECTING -> "Connecting to ${link.host ?: "the host"}…"
        link.state == LinkState.FAILED -> "Not connected"
        else -> "Disconnected"
    }

    /**
     * Hold the Wi-Fi radio while a link is up.
     *
     * Without it the radio powers down between keepalives and the socket goes
     * with it — the silent drop this service exists to prevent. The lock is
     * released the moment the link is not connected, so it costs nothing while
     * idle.
     */
    private fun acquireWifiLock() {
        if (wifiLock != null) return
        val manager = applicationContext.getSystemService(WifiManager::class.java) ?: return
        val lock = manager.createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, WIFI_LOCK_TAG)
        lock.setReferenceCounted(false)
        lock.acquire()
        wifiLock = lock
    }

    private fun releaseWifiLock() {
        val lock = wifiLock ?: return
        if (lock.isHeld) lock.release()
        wifiLock = null
    }

    /** Reconnect the host we last paired with, if we know one. */
    private fun reconnectRemembered() {
        val link = LinkController.rememberedLink(this) ?: return
        LinkController.client(this)
            .connect(
                link = link,
                deviceName = LinkController.rememberedLabel(this),
                deviceLabel = LinkController.rememberedLabel(this),
            )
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
            notificationManager().createNotificationChannel(channel)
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

    /**
     * `startForeground` with the FGS type on API 29+ (the manifest declares
     * `connectedDevice`); the 2-argument form is the API 24 floor.
     */
    private fun startForegroundCompat(notification: Notification) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(
                NOTIFICATION_ID,
                notification,
                android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE,
            )
        } else {
            startForeground(NOTIFICATION_ID, notification)
        }
    }

    private fun notificationManager(): NotificationManager =
        getSystemService(NotificationManager::class.java)

    companion object {
        const val CHANNEL_ID = "zypherknot.connection"
        const val NOTIFICATION_ID = 1001

        private const val WIFI_LOCK_TAG = "zypherknot:control"

        const val EXTRA_HOST = "host"
        const val EXTRA_PORT = "port"
        const val EXTRA_FINGERPRINT = "fingerprint"
        const val EXTRA_CODE = "code"
        const val EXTRA_DEVICE_NAME = "device_name"
        const val EXTRA_DEVICE_LABEL = "device_label"

        /**
         * Ask the service to connect to a host.
         *
         * `startForegroundService` (not `startService`) is mandatory from API 26
         * up for a service that calls `startForeground`, and
         * [ContextCompat.startForegroundService] picks the right one.
         */
        fun connect(
            context: Context,
            host: String,
            port: Int,
            fingerprint: String,
            code: String,
            deviceName: String,
            deviceLabel: String,
        ) {
            val intent = Intent(context, ZypherknotService::class.java)
                .putExtra(EXTRA_HOST, host)
                .putExtra(EXTRA_PORT, port)
                .putExtra(EXTRA_FINGERPRINT, fingerprint)
                .putExtra(EXTRA_CODE, code)
                .putExtra(EXTRA_DEVICE_NAME, deviceName)
                .putExtra(EXTRA_DEVICE_LABEL, deviceLabel)
            ContextCompat.startForegroundService(context, intent)
        }

        /** Start the service without a link (restores the last known host). */
        fun start(context: Context) {
            ContextCompat.startForegroundService(context, Intent(context, ZypherknotService::class.java))
        }
    }
}