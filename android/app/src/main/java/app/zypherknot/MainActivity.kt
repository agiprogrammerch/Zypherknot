package app.zypherknot

import android.Manifest
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.runtime.mutableStateOf
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.lifecycle.ViewModelProvider
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import app.zypherknot.core.LinkBus
import app.zypherknot.core.LinkController
import app.zypherknot.core.Protocol
import app.zypherknot.pairing.LinkError
import app.zypherknot.pairing.LinkParseResult
import app.zypherknot.pairing.PairingLinkParser
import app.zypherknot.ui.LinkState
import app.zypherknot.ui.PairingNotice
import app.zypherknot.ui.ZkPage
import app.zypherknot.ui.ZkSession
import app.zypherknot.ui.ZypherknotApp
import app.zypherknot.ui.localDevice
import app.zypherknot.ui.pairingNotice
import app.zypherknot.ui.theme.ZypherknotTheme

/**
 * The Zypherknot client shell.
 *
 * Everything visual lives in [app.zypherknot.ui] (theme, components, pages);
 * this activity only reads platform state, asks the foreground service to
 * connect, and shows what the service reports. The connection itself is owned
 * by [ZypherknotService] — an always-on client cannot live inside an Activity
 * — so there is nothing to tear down on rotation, and the link survives the
 * screen going off.
 */
class MainActivity : ComponentActivity() {

    /** Whether our notification listener is enabled (re-read on resume). */
    private val listenerOn = mutableStateOf(false)

    /**
     * Pairing + link state that survives rotation (see [ZkSession]).
     *
     * The identity and the control client are deliberately *not* created here:
     * they belong to the process-scoped [LinkController], and constructing them
     * in onDestroy just to stop them was exactly the leak we removed.
     */
    private val session: ZkSession by lazy {
        ViewModelProvider(this)[ZkSession::class.java].also { it.attach() }
    }

    /** QR scan: the library's activity answers with the decoded link. */
    private val scanner = registerForActivityResult(ScanContract()) { result ->
        val scanned = result.contents?.trim().orEmpty()
        if (scanned.isEmpty()) {
            toast("No code scanned")
        } else {
            connect(scanned)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        listenerOn.value = notificationListenerEnabled()
        // The link belongs to the service, not to this Activity: opening the UI
        // asks the service to bring back the host we last paired with instead
        // of demanding a fresh QR.
        restoreRememberedLink()
        handleIntent(intent)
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
                    link = session.hostLink,
                    listenerEnabled = listenerOn.value,
                    pairUri = session.pairUri,
                    pairResult = session.pairResult,
                    onPairUriChange = {
                        session.pairUri = it
                        session.pairResult = null
                    },
                    onValidatePairing = { connect(session.pairUri) },
                    onScanQr = { scanQr() },
                    onOpenNotificationAccess = { openNotificationAccess() },
                    onOpenAccessibilitySettings = { openAccessibilitySettings() },
                    onTile = { tile -> toastTile(tile) },
                    onHostAction = { action -> toastTile(action) },
                    page = session.page,
                    onPageChange = { session.page = it },
                )
            }
        }
    }

    /**
     * A pairing link (or a page link) arriving while the app is already open.
     *
     * Reachable only because the manifest declares `launchMode="singleTop"`:
     * without it every `zypherknot://pair?...` tap started a *second*
     * MainActivity, so the link landed in the new instance's `getIntent()` and
     * this callback never ran (leaving a duplicate entry in the back stack).
     */
    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleIntent(intent)
    }

    /** Re-read the listener state when we come back from Settings. */
    override fun onResume() {
        super.onResume()
        listenerOn.value = notificationListenerEnabled()
    }

    /**
     * Nothing to tear down: the connection belongs to the foreground service
     * and outlives this Activity by design, and the session state belongs to
     * the ViewModel, which clears itself when the Activity is finished for
     * good. Stopping the link here is what used to drop it on every rotation.
     */
    override fun onDestroy() {
        super.onDestroy()
    }

    /**
     * Handle an incoming link: `zypherknot://pair?...` connects to the host it
     * names, `zypherknot://ui/<page>` opens that page.
     */
    /**
     * Bring back the host we last paired with.
     *
     * Only when nothing is already happening: a live (or in-flight) link must
     * not be interrupted by opening the app.
     */
    private fun restoreRememberedLink() {
        if (LinkController.rememberedLink(this) == null) return
        if (LinkBus.current.state != LinkState.IDLE) return
        ZypherknotService.start(this)
    }

    private fun handleIntent(intent: Intent?) {
        val data = intent?.data ?: return
        if (data.scheme != "zypherknot") return
        when (data.host) {
            "pair" -> {
                val uri = data.toString()
                session.pairUri = uri
                connect(uri)
            }

            // A deep link can ask for a page: zypherknot://ui/media.
            else -> session.page = ZkPage.named(data.host)
        }
    }

    /** Parse a link and connect to the host it names. */
    private fun connect(uri: String) {
        val trimmed = uri.trim()
        if (trimmed.isEmpty()) {
            session.pairResult = "Paste or scan a pairing link first"
            return
        }
        when (val notice = pairingNotice(trimmed)) {
            is PairingNotice.Empty -> session.pairResult = "Paste or scan a pairing link first"

            is PairingNotice.Rejected ->
                session.pairResult = "Rejected: ${linkErrorCopy(notice.error)}"

            is PairingNotice.Ready -> {
                val parsed = PairingLinkParser.parse(trimmed)
                if (parsed !is LinkParseResult.Success) {
                    session.pairResult = "Rejected: the link disappeared"
                    return
                }
                val link = parsed.link
                // One connection per process: a second "Connect" while a link
                // is already coming up would start a second writer on the same
                // socket (interleaved frames) and a second reader racing on the
                // same state.
                if (LinkController.isBusy(link.host)) {
                    session.pairResult = "Already connecting to ${link.host}"
                    return
                }
                session.pairResult = "Connecting to ${link.host}…"
                val label = "${Build.MANUFACTURER} ${Build.MODEL}".trim()
                LinkController.connect(
                    context = this,
                    link = link,
                    deviceName = label.ifEmpty { "Android device" },
                    deviceLabel = label.ifEmpty { "Android device" },
                )
            }
        }
    }

    /** Human copy for a parse failure (stable, so it can be translated). */
    private fun linkErrorCopy(error: LinkError): String = when (error) {
        LinkError.BAD_SCHEME -> "not a zypherknot:// link"
        LinkError.BAD_ACTION -> "not a pairing link"
        LinkError.MISSING_FIELD -> "the link is missing a field"
        LinkError.BAD_ESCAPE -> "the link has a broken escape"
        LinkError.BAD_PORT -> "the port is not a number in range"
        LinkError.BAD_FINGERPRINT -> "the host fingerprint is not a SHA-256"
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

    /**
     * Send the user to the notification-access screen — and ask for the runtime
     * notification permission at the same moment.
     *
     * `POST_NOTIFICATIONS` is declared in the manifest, but from targetSdk 33 up
     * a declared permission is not a granted one: without this call every
     * notification from the app (the always-on foreground service's included)
     * stays invisible until the user grants it, and nothing prompts them.
     */
    private fun openNotificationAccess() {
        requestNotificationPermission()
        startActivity(
            Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        )
    }

    /**
     * Ask for the runtime notification permission (API 33+ only — below that a
     * permission declared in the manifest is a granted one).
     */
    private fun requestNotificationPermission() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        val granted = ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) ==
            PackageManager.PERMISSION_GRANTED
        if (granted) return
        ActivityCompat.requestPermissions(
            this,
            arrayOf(Manifest.permission.POST_NOTIFICATIONS),
            REQUEST_NOTIFICATIONS,
        )
    }

    /** A short message for the user. */
    private fun toast(message: String) {
        Toast.makeText(this, message, Toast.LENGTH_SHORT).show()
    }

    /**
     * Tiles tell the user where they lead, honestly: a tile enabled because a
     * host is linked must not claim the host is not linked yet, so the copy
     * follows the link state.
     */
    private fun toastTile(tile: String) {
        val link = session.hostLink
        val message = if (link.connected) {
            "$tile: not in this build yet — it arrives with the M1 control client"
        } else {
            "$tile — available once a host is paired"
        }
        toast(message)
    }

    private companion object {
        const val REQUEST_NOTIFICATIONS = 4101
    }
}