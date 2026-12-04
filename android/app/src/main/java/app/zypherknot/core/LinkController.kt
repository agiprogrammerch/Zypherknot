package app.zypherknot.core

import android.content.Context
import android.content.SharedPreferences
import app.zypherknot.ZypherknotService
import app.zypherknot.pairing.PairingLink

/**
 * The process-scoped owner of the client's link to a host.
 *
 * An always-on client cannot live inside an Activity: the connection has to
 * survive rotation, the screen going off and the Activity being finished. So
 * the [ZypherknotService] owns the socket and this object is the single handle
 * both the service and the UI use, which also means there is exactly one
 * [ControlClient] per process — a second one would interleave writes on the
 * same socket and race on the same state.
 *
 * Nothing here holds an Activity (only the application context), so nothing
 * here can leak one.
 */
object LinkController {
    private const val PREFS = "zypherknot.link"
    private const val KEY_HOST = "host"
    private const val KEY_PORT = "port"
    private const val KEY_FINGERPRINT = "fingerprint"
    private const val KEY_CODE = "code"
    private const val KEY_DEVICE_LABEL = "device_label"

    @Volatile
    private var identityRef: PairingIdentity? = null

    @Volatile
    private var clientRef: ControlClient? = null

    /** The phone's stable identity (created once per process). */
    fun identity(context: Context): PairingIdentity =
        identityRef ?: synchronized(this) {
            identityRef ?: PairingIdentity(context.applicationContext).also { identityRef = it }
        }

    /**
     * The one connection in this process.
     *
     * Posts to [LinkBus] rather than to a callback the caller owns: the service
     * and the UI both read the bus, and the background thread never holds a
     * reference to either.
     */
    fun client(context: Context): ControlClient =
        clientRef ?: synchronized(this) {
            clientRef ?: ControlClient(identity(context)) { link -> LinkBus.publish(link) }
                .also { clientRef = it }
        }

    /** Connect (or re-connect) to a host. Idempotent per host. */
    fun connect(context: Context, link: PairingLink, deviceName: String, deviceLabel: String) {
        rememberLink(context.applicationContext, link, deviceLabel)
        ZypherknotService.connect(
            context = context.applicationContext,
            host = link.host,
            port = link.port,
            fingerprint = link.fingerprint,
            code = link.code,
            deviceName = deviceName,
            deviceLabel = deviceLabel,
        )
    }

    /** Ask the running connection to stop, leaving the service alive. */
    fun stop() {
        clientRef?.stop()
    }

    /**
     * Stop the connection only if one was ever created.
     *
     * The Activity's onDestroy used to construct the identity and the client
     * just to call stop() on them, which is how a torn-down Activity left a
     * live socket behind.
     */
    fun stopIfRunning() {
        clientRef?.stop()
    }

    /** True while this process already owns a connection attempt to [host]. */
    fun isBusy(host: String?): Boolean {
        val current = LinkBus.current
        return host != null && current.host == host && current.busy
    }

    /**
     * The last host we paired with, so the service can come back after a
     * process restart without the user re-scanning the QR.
     */
    fun rememberedLink(context: Context): PairingLink? {
        val prefs = prefs(context)
        val host = prefs.getString(KEY_HOST, null) ?: return null
        val port = prefs.getInt(KEY_PORT, 0)
        val fingerprint = prefs.getString(KEY_FINGERPRINT, null) ?: return null
        val code = prefs.getString(KEY_CODE, null) ?: return null
        if (host.isEmpty() || port !in 1..65535 || fingerprint.isEmpty()) return null
        return PairingLink(host = host, port = port, fingerprint = fingerprint, code = code)
    }

    /** The device label we paired with (shown in the notification). */
    fun rememberedLabel(context: Context): String =
        prefs(context).getString(KEY_DEVICE_LABEL, "Android device").orEmpty()

    /**
     * Persist the link synchronously.
     *
     * A process death between "paired" and the async write landing would
     * otherwise make the service reconnect as an unknown device.
     */
    fun rememberLink(context: Context, link: PairingLink, deviceLabel: String) {
        prefs(context)
            .edit()
            .putString(KEY_HOST, link.host)
            .putInt(KEY_PORT, link.port)
            .putString(KEY_FINGERPRINT, link.fingerprint)
            .putString(KEY_CODE, link.code)
            .putString(KEY_DEVICE_LABEL, deviceLabel)
            .commit()
    }

    private fun prefs(context: Context): SharedPreferences =
        context.applicationContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
}