package app.zypherknot.core

import android.content.Context
import java.security.SecureRandom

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
 */
class PairingIdentity(context: Context) {
    private val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)

    /** Created on first use, then stable for the life of the install. */
    val fingerprint: String by lazy {
        val stored = prefs.getString(KEY_FINGERPRINT, null)
        if (!stored.isNullOrEmpty()) {
            stored
        } else {
            val fresh = randomHex()
            prefs.edit().putString(KEY_FINGERPRINT, fresh).apply()
            fresh
        }
    }

    /** Stable 64-bit device id. */
    val deviceId: Long by lazy {
        val stored = prefs.getLong(KEY_DEVICE_ID, 0L)
        if (stored != 0L) {
            stored
        } else {
            val fresh = SecureRandom().nextLong().let { if (it == 0L) 1L else it }
            prefs.edit().putLong(KEY_DEVICE_ID, fresh).apply()
            fresh
        }
    }

    companion object {
        private const val PREFS = "zypherknot.identity"
        private const val KEY_FINGERPRINT = "client_fingerprint"
        private const val KEY_DEVICE_ID = "device_id"

        /** A new 32-byte identifier, lowercase hex (64 characters). */
        fun randomHex(): String = ByteArray(32).also { SecureRandom().nextBytes(it) }.toHexLower()
    }
}
