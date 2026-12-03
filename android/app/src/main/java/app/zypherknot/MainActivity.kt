package app.zypherknot

import android.content.ActivityNotFoundException
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.runtime.mutableStateOf
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import app.zypherknot.core.ControlClient
import app.zypherknot.core.PairingIdentity
import app.zypherknot.core.Protocol
import app.zypherknot.pairing.LinkParseResult
import app.zypherknot.pairing.PairingLinkParser
import app.zypherknot.ui.HostLink
import app.zypherknot.ui.LinkState
import app.zypherknot.ui.ZypherknotApp
import app.zypherknot.ui.localDevice
import app.zypherknot.ui.theme.ZypherknotTheme

/**
 * The Zypherknot client shell.
 *
 * Everything visual lives in [app.zypherknot.ui] (theme, components, pages);
 * this activity only reads platform state, owns the control-plane client and
 * hands the results over, so the UI stays a function of facts it is given.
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

    /** The live link state, as reported by the control client. */
    private val hostLink = mutableStateOf(HostLink())

    /** The phone's stable identity on the control plane. */
    private val identity by lazy { PairingIdentity(this) }

    /** Talks to the host over TLS: pairing, approval, keepalive. */
    private val client by lazy { ControlClient(identity) { state -> hostLink.value = state } }

    /** QR scan: the library's activity answers with the decoded link. */
    private val scanner = registerForActivityResult(ScanContract()) { result ->
        val scanned = result.contents?.trim().orEmpty()
        if (scanned.isEmpty()) {
            toast("No code scanned")
        } else {
            pairUri.value = scanned
            connect(scanned)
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
                ZypherknotApp(
                    device = device,
                    link = hostLink.value,
                    listenerEnabled = listenerOn.value,
                    pairUri = pairUri.value,
                    pairResult = pairResult.value,
                    onPairUriChange = {
                        pairUri.value = it
                        pairResult.value = null
                    },
                    onValidatePairing = { connect(pairUri.value) },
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

    override fun onDestroy() {
        super.onDestroy()
        client.stop()
    }

    /** Parse a link and connect to the host it names. */
    private fun connect(uri: String) {
        val trimmed = uri.trim()
        if (trimmed.isEmpty()) {
            pairResult.value = "Paste or scan a pairing link first"
            return
        }
        pairResult.value = when (val parsed = PairingLinkParser.parse(trimmed)) {
            is LinkParseResult.Failure -> "Rejected: ${parsed.error}"
            is LinkParseResult.Success -> {
                hostLink.value = HostLink(
                    host = parsed.link.host,
                    state = LinkState.CONNECTING,
                    detail = "contacting ${parsed.link.host}:${parsed.link.port}",
                )
                val label = "${Build.MANUFACTURER} ${Build.MODEL}".trim()
                client.connect(
                    link = parsed.link,
                    deviceName = label.ifEmpty { "Android device" },
                    deviceLabel = label,
                )
                "Connecting to ${parsed.link.host}…"
            }
        }
    }

    /** Open the camera scanner; fall back to advice when none is installed. */
    private fun scanQr() {
        val options = ScanOptions().apply {
            setDesiredBarcodeFormats(ScanOptions.QR_CODE)
            setPrompt("Scan the pairing QR shown by your PC")
            setBeepEnabled(false)
            setCameraId(0)
            setOrientationLocked(false)
        }
        try {
            scanner.launch(options)
        } catch (_: ActivityNotFoundException) {
            toast("Install a camera scanner (ZXing) to pair by QR")
        }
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
