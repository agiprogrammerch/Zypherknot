package app.zypherknot

import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.runtime.mutableStateOf
import app.zypherknot.core.Protocol
import app.zypherknot.ui.HostLink
import app.zypherknot.ui.ZypherknotApp
import app.zypherknot.ui.localDevice
import app.zypherknot.ui.theme.ZypherknotTheme

/**
 * The Zypherknot client shell.
 *
 * Everything visual lives in [app.zypherknot.ui] (theme, components, pages);
 * this activity only reads platform state and hands it over, so the UI stays
 * a pure function of the facts it is given.
 */
class MainActivity : ComponentActivity() {

    /** Whether our notification listener is enabled (re-read on resume). */
    private val listenerOn = mutableStateOf(false)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        listenerOn.value = notificationListenerEnabled()
        setContent {
            ZypherknotTheme {
                val device = localDevice(
                    manufacturer = Build.MANUFACTURER,
                    model = Build.MODEL,
                    release = Build.VERSION.RELEASE,
                    sdkInt = Build.VERSION.SDK_INT,
                    protocolVersion = Protocol.PROTOCOL_VERSION,
                )
                // The control client lands with M1; until then the link is
                // honestly "no host", never a fake connection.
                ZypherknotApp(
                    device = device,
                    initialPairUri = intent?.data?.toString().orEmpty(),
                    link = HostLink(connected = false),
                    listenerEnabled = listenerOn.value,
                    onOpenNotificationAccess = { openNotificationAccess() },
                    onOpenAccessibilitySettings = { openAccessibilitySettings() },
                    onTile = { tile -> toastTile(tile) },
                    onHostAction = { action -> toastTile(action) },
                )
            }
        }
    }

    override fun onNewIntent(intent: Intent?) {
        super.onNewIntent(intent)
        setIntent(intent)
    }

    /** Re-read the listener state when we come back from Settings. */
    override fun onResume() {
        super.onResume()
        listenerOn.value = notificationListenerEnabled()
    }

    /** Is our notification listener actually enabled? (API 24-safe.) */
    private fun notificationListenerEnabled(): Boolean =
        androidx.core.app.NotificationManagerCompat.getEnabledListenerPackages(this)
            .contains(packageName)

    private fun openAccessibilitySettings() {
        startActivity(
            Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        )
    }

    private fun openNotificationAccess() {
        startActivity(
            Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        )
    }

    /** Tiles tell the user where they lead until the control client lands. */
    private fun toastTile(tile: String) {
        android.widget.Toast.makeText(
            this,
            "$tile — available once a host is paired",
            android.widget.Toast.LENGTH_SHORT,
        ).show()
    }
}
