package app.zypherknot.core

import android.content.Context
import android.os.Looper
import java.security.SecureRandom
import java.util.concurrent.Executors

/**
 * The phone's stable identity on the control plane.
 *
 * The host stores the *fingerprint* it sees in `PairRequest.client_fingerprint`
 * to recognise a device it has already approved ("AlreadyPaired"). It is a
 * 32-byte random value hashed to hex — the protocol names it an "identity
 * cert fingerprint", and because the TLS layer here is pinning-only (the host
 * never asks the client for a certificate), a stable random identifier is
 * exactly what the host needs. Nothing secret travels: it is an identifier,
 * like a nickname on the LAN.
 *
 * [deviceId] is a second, stable 64-bit id the host keeps for its own
 * bookkeeping.
 *
 * ## Limitation, stated rather than hidden
 *
 * This is a *bearer* identifier, not a proof of possession: another device
 * that copies the same string is indistinguishable to the host
 * (`crates/daemon/src/pairing_manager.rs` matches on the fingerprint alone).
 * The protocol has no client certificate in the M0 handshake, so the client
 * cannot authenticate itself cryptographically — the honest mitigation is
 * that the value never leaves the device except inside a TLS session that is
 * itself pinned to the host, and that the approval it buys is a single LAN
 * device. Pinning the *host* is what stops a stranger on the network from
 * collecting it in the first place. A real fix belongs in the protocol (a
 * client certificate, or a signature over the handshake transcript), which is
 * why it is documented here rather than pretended away.
 */
class PairingIdentity(context: Context) {
    private val prefs = context.applicationContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE)

    private val lock = Any()

    @Volatile
    private var fingerprintValue: String? = null

    @Volatile
    private var deviceIdValue: Long = 0L

    /** Created on first use, then stable for the life of the install. */
    val fingerprint: String
        get() = fingerprintValue ?: synchronized(lock) {
            fingerprintValue ?: loadFingerprint().also { fingerprintValue = it }
        }

    /** Stable 64-bit device id. */
    val deviceId: Long
        get() = if (deviceIdValue != 0L) deviceIdValue else synchronized(lock) {
            if (deviceIdValue != 0L) deviceIdValue else loadDeviceId().also { deviceIdValue = it }
        }

    /**
     * Read the stored fingerprint, creating it when absent, and persist it
     * synchronously before returning.
     *
     * The write is `commit()` and not `apply()`: `apply()` returns immediately
     * and flushes later, so a crash (or an OS process kill) between "paired"
     * and the flush landing would make the phone come back as a brand new
     * device and re-pair. The cost is one small disk write on the thread the
     * control client reads this from — never the main thread (see [commit]).
     */
    private fun loadFingerprint(): String {
        val stored = prefs.getString(KEY_FINGERPRINT, null)
        if (!stored.isNullOrEmpty()) return stored
        val fresh = randomHex()
        commit(prefs.edit().putString(KEY_FINGERPRINT, fresh))
        return fresh
    }

    /** Read the stored device id, creating it when absent (never 0). */
    private fun loadDeviceId(): Long {
        val stored = prefs.getLong(KEY_DEVICE_ID, 0L)
        if (stored != 0L) return stored
        val fresh = randomId()
        commit(prefs.edit().putLong(KEY_DEVICE_ID, fresh))
        return fresh
    }

    /**
     * Persist an edit synchronously — off the main thread when a main-thread
     * caller forced the creation, so the value is durable without an ANR.
     */
    private fun commit(editor: android.content.SharedPreferences.Editor) {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            writer.execute { editor.commit() }
        } else {
            editor.commit()
        }
    }

    companion object {
        private const val PREFS = "zypherknot.identity"
        private const val KEY_FINGERPRINT = "client_fingerprint"
        private const val KEY_DEVICE_ID = "device_id"
        private const val TAG = "zk-identity"

        /** One writer for the synchronous commits (never blocks the caller). */
        private val writer = Executors.newSingleThreadExecutor { runnable ->
            Thread(runnable, "zypherknot-identity").apply { isDaemon = true }
        }

        /** A new 32-byte identifier, lowercase hex (64 characters). */
        fun randomHex(): String = ByteArray(32).also { SecureRandom().nextBytes(it) }.toHexLower()

        /** A new stable 64-bit device id (never 0: 0 means "absent"). */
        fun randomId(): Long = SecureRandom().nextLong().let { if (it == 0L) 1L else it }

        /** True when [value] is a well-formed fingerprint (64 hex chars). */
        fun isFingerprint(value: String): Boolean = isFingerprintShape(value)
    }
}