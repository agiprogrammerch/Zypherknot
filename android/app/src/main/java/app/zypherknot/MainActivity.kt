package app.zypherknot

import android.content.ActivityNotFoundException
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.mutableStateOf
import app.zypherknot.core.Protocol
import app.zypherknot.ui.HostLink
import app.zypherknot.ui.ZypherknotApp
import app.zypherknot.ui.localDevice
import app.zypherknot.ui.validatePairingLink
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

    /**
     * Pairing state, owned by the activity so the deep link, the paste field
     * and a scanned QR all land in the same place.
     */
    private val pairUri = mutableStateOf("")
    private val pairResult = mutableStateOf<String?>(null)

    /** QR scan: any installed scanner answers with the URI it decoded. */
    private val scanner = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        val scanned = result.data?.getStringExtra("SCAN_RESULT")?.trim().orEmpty()
        if (scanned.isEmpty()) {
            toast("No code scanned")
        } else {
            pairUri.value = scanned
            pairResult.value = validatePairingLink(scanned)
        }
    }

    /** Launch a QR scanner; fall back to advice when none is installed. */
    private fun scanQr() {
        val intent = Intent("com.google.zxing.client.android.SCAN").apply {
            putExtra("SCAN_MODE", "QR_CODE_MODE")
            putExtra("SCAN_FORMATS", "QR_CODE")
        }
        try {
            scanner.launch(intent)
        } catch (_: ActivityNotFoundException) {
            toast("Install a QR scanner (e.g. ZXing) to pair by QR")
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        listenerOn.value = notificationListenerEnabled()
        pairUri.value = intent?.data?.toString().orEmpty()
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
                    link = HostLink(connected = false),
                    listenerEnabled = listenerOn.value,
                    pairUri = pairUri.value,
                    pairResult = pairResult.value,
                    onPairUriChange = {
                        pairUri.value = it
                        pairResult.value = null
                    },
                    onValidatePairing = { pairResult.value = validatePairingLink(pairUri.value) },
                    onScanQr = { scanQr() },
                    onOpenNotificationAccess = { openNotificationAccess() },
                    onOpenAccessibilitySettings = { openAccessibilitySettings() },
                    onTile = { tile -> toastTile(tile) },
                    onHostAction = { action -> toastTile(action) },
                )
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        // A pairing link arriving while the app is already open.
        pairUri.value = intent.data?.toString().orEmpty()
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

    /** A short message for the user. */
    private fun toast(message: String) {
        android.widget.Toast.makeText(this, message, android.widget.Toast.LENGTH_SHORT).show()
    }

    /** Tiles tell the user where they lead until the control client lands. */
    private fun toastTile(tile: String) {
        toast("$tile — available once a host is paired")
    }
}
