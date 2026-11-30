package app.zypherknot

import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import android.util.Log

/**
 * F2 notification mirroring (skeleton for M0.8).
 *
 * The listener exists so the permission grant surface and the
 * `StatusBarNotification` mapping are real code; M1 forwards the mapped
 * notifications to the host and proxies reply actions (RemoteInput) back
 * over the control plane.
 *
 * Privacy: notifications flagged SECRET / "hidden contents" are never
 * forwarded; per-package allow/deny lists live in the M1 settings screen.
 */
class ZypherknotNotificationListener : NotificationListenerService() {

    override fun onNotificationPosted(sbn: StatusBarNotification?) {
        val n = sbn ?: return
        Log.d(TAG, "posted: ${n.packageName} (M1 will mirror this)")
    }

    override fun onNotificationRemoved(sbn: StatusBarNotification?) {
        val n = sbn ?: return
        Log.d(TAG, "removed: ${n.packageName}")
    }

    companion object {
        private const val TAG = "ZypherknotNotif"
    }
}