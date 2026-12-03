package app.zypherknot.core

import android.os.Handler
import android.os.Looper
import android.util.Log
import app.zypherknot.pairing.PairingLink
import app.zypherknot.ui.HostLink
import app.zypherknot.ui.LinkState
import java.io.InputStream
import java.net.InetSocketAddress
import java.net.Socket
import java.security.MessageDigest
import java.security.cert.X509Certificate
import java.util.concurrent.atomic.AtomicBoolean
import javax.net.ssl.SSLSocket
import javax.net.ssl.X509TrustManager
import javax.net.ssl.SSLSocketFactory

/**
 * The control-plane client: turns a pairing link into a paired device.
 *
 * Flow (mirrors `crates/daemon/src/services/listen.rs`):
 *
 *  1. TLS to `host:port`, pinning the host certificate: the fingerprint in the
 *     QR is the SHA-256 of the certificate DER, so a wrong host is refused
 *     before any pairing byte is sent.
 *  2. `PairRequest` with the 6-digit code from the QR.
 *  3. Host answers:
 *     - `PairResult{paired:true}` -> connected; the agreed SAS is shown so the
 *       user can compare it with the host's UI.
 *     - `PairChallenge`           -> a human must approve on the PC; we re-ask
 *       every few seconds until the approval lands.
 *     - `ErrorInfo`               -> the host refused, with a reason.
 *  4. Keep the socket open with a ping so both sides see a live link.
 *
 * Everything runs on one daemon thread; state changes are posted to the main
 * thread (the Compose UI is a pure function of them).
 */
class ControlClient(
    private val identity: PairingIdentity,
    private val onState: (HostLink) -> Unit,
) {
    private val main = Handler(Looper.getMainLooper())
    private val stopping = AtomicBoolean(false)

    /** Connect (or re-connect) to a host, in the background. */
    fun connect(link: PairingLink, deviceName: String, deviceLabel: String) {
        stopping.set(false)
        Thread({
            run(link, deviceName, deviceLabel)
        }, "zypherknot-control").start()
    }

    /** Drop the current connection (and any keepalive). */
    fun stop() {
        stopping.set(true)
    }

    // --- the connection ------------------------------------------------------

    private fun run(link: PairingLink, deviceName: String, deviceLabel: String) {
        post(
            HostLink(
                host = link.host,
                state = LinkState.CONNECTING,
                detail = "contacting ${link.host}:${link.port}",
            ),
        )
        var socket: SSLSocket? = null
        try {
            socket = pinnedSocket(link)
            val out = socket.getOutputStream()
            val input = socket.getInputStream()
            var msgId = 1L
            var challenge: Incoming.Challenge? = null
            var attempts = 0

            while (!stopping.get()) {
                val request = Wire.envelope(
                    kind = Kind.REQUEST,
                    msgId = msgId++,
                    sentAtMs = Wire.nowMs(),
                    payloadField = EnvelopeField.PAIR_REQUEST,
                    payload = Wire.pairRequest(
                        deviceName = deviceName,
                        apiLevel = android.os.Build.VERSION.SDK_INT,
                        release = android.os.Build.VERSION.RELEASE,
                        model = android.os.Build.MODEL,
                        protocolVersion = PROTOCOL_VERSION.toLong(),
                        caps = CLIENT_CAPS,
                        pairingCode = link.code,
                        deviceId = identity.deviceId,
                        clientFingerprint = identity.fingerprint,
                    ),
                )
                out.write(Wire.frame(request))
                out.flush()

                val frame = Wire.readFrame(input) ?: run {
                    fail(link.host, "host closed the connection")
                    return
                }
                when (val reply = Wire.parseReply(frame)) {
                    is Incoming.Paired -> {
                        post(
                            HostLink(
                                connected = true,
                                host = link.host,
                                state = LinkState.CONNECTED,
                                detail = "paired · ${deviceLabel}",
                                sas = reply.sas,
                            ),
                        )
                        keepAlive(link.host, out, input)
                        return
                    }

                    is Incoming.Challenge -> {
                        challenge = reply
                        attempts++
                        Log.i(TAG, "pairing needs approval: ${reply.hostName} (attempt $attempts)")
                        post(
                            HostLink(
                                host = link.host,
                                state = LinkState.AWAITING_APPROVAL,
                                detail = "approve this device on ${reply.hostName}",
                            ),
                        )
                    }

                    is Incoming.Error -> {
                        fail(link.host, "host refused: ${reply.message}")
                        return
                    }

                    is Incoming.Other -> {
                        // Anything else before pairing finished: keep waiting.
                        Log.i(TAG, "ignoring ${reply.raw.size} bytes of unknown payload")
                    }
                }
                Thread.sleep(RETRY_MS)
            }
        } catch (e: Exception) {
            fail(link.host, e.message ?: e.javaClass.simpleName)
        } finally {
            try {
                socket?.close()
            } catch (_: Exception) {
            }
        }
    }

    /** Keep the link alive: a ping every [KEEPALIVE_MS], read whatever comes. */
    private fun keepAlive(host: String, out: java.io.OutputStream, input: InputStream) {
        var nonce = 1L
        while (!stopping.get()) {
            try {
                out.write(Wire.frame(Wire.pingNonce(nonce++)))
                out.flush()
                val frame = Wire.readFrame(input)
                if (frame == null) {
                    fail(host, "host closed the connection")
                    return
                }
                Thread.sleep(KEEPALIVE_MS)
            } catch (e: Exception) {
                fail(host, e.message ?: e.javaClass.simpleName)
                return
            }
        }
    }

    private fun fail(host: String?, reason: String) {
        Log.w(TAG, "connection failed: $reason")
        val detail = buildString {
            append(reason)
            when {
                reason.contains("PKIX") || reason.contains("certificate") ->
                    append(" — the PC's certificate could not be checked")

                reason.contains("timed out") ->
                    append(" — the PC did not answer")

                else -> {}
            }
        }
        post(HostLink(host = host, state = LinkState.FAILED, detail = detail))
    }

    // --- TLS + pinning -------------------------------------------------------

    /**
     * A socket factory for a LAN-first product: the host's certificate is
     * self-signed, so there is no trust anchor to validate against — and the
     * default factory rejects it with "PKIX path building failed" *before* the
     * pin is ever compared. The trust manager below therefore accepts the
     * chain's own integrity, and [pinnedSocket] authorises the host by its
     * fingerprint (the SHA-256 carried in the QR, i.e. the out-of-band
     * channel). A wrong host is still refused, one line later.
     */
    private val pinningFactory: javax.net.ssl.SSLSocketFactory by lazy {
        val trustAll = object : X509TrustManager {
            override fun checkClientTrusted(chain: Array<out java.security.cert.X509Certificate>?, authType: String?) = Unit

            override fun checkServerTrusted(chain: Array<out java.security.cert.X509Certificate>?, authType: String?) {
                if (chain.isNullOrEmpty()) throw IllegalArgumentException("host sent no certificate")
            }

            override fun getAcceptedIssuers(): Array<java.security.cert.X509Certificate> = emptyArray()
        }
        val context = javax.net.ssl.SSLContext.getInstance("TLS")
        context.init(null, arrayOf<javax.net.ssl.TrustManager>(trustAll), null)
        context.socketFactory
    }

    /**
     * Open a TLS socket whose certificate must match the fingerprint in the
     * link. A mismatch throws, so a wrong host never sees a PairRequest.
     */
    private fun pinnedSocket(link: PairingLink): SSLSocket {
        val expected = link.fingerprint.trim().lowercase()
        val factory = pinningFactory
        val raw = factory.createSocket()
        raw.connect(InetSocketAddress(link.host, link.port), CONNECT_TIMEOUT_MS)
        raw.soTimeout = READ_TIMEOUT_MS
        val tls = raw as SSLSocket
        // TLS 1.3 where the platform has it, 1.2 otherwise (both are the ones
        // the Rust host speaks).
        tls.enabledProtocols = tls.supportedProtocols.filter { it == "TLSv1.3" || it == "TLSv1.2" }.toTypedArray()
        tls.startHandshake()
        val chain = tls.session.peerCertificates
        val leaf = chain.firstOrNull() as? X509Certificate
            ?: throw SecurityException("host sent no certificate")
        val presented = MessageDigest.getInstance("SHA-256").digest(leaf.encoded).toHexLower()
        if (!pinMatches(presented, expected)) {
            tls.close()
            throw SecurityException(
                "host fingerprint mismatch: expected ${expected.take(16)}…, got ${presented.take(16)}…",
            )
        }
        return tls
    }

    private fun post(link: HostLink) {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            onState(link)
        } else {
            main.post { onState(link) }
        }
    }

    companion object {
        private const val TAG = "zk-control"

        /** Control protocol version the client speaks (see core/Protocol.kt). */
        const val PROTOCOL_VERSION = 1

        /**
         * Capability bits this client implements today: none yet — the phone
         * has no clipboard/notification relay until M1 features land, and
         * claiming a capability the host would push to would be a lie.
         */
        const val CLIENT_CAPS = 0L

        private const val RETRY_MS = 3_000L
        private const val KEEPALIVE_MS = 20_000L
        private const val CONNECT_TIMEOUT_MS = 8_000
        private const val READ_TIMEOUT_MS = 30_000

        /** Open a raw TCP socket (used by tests and the "reachable?" probe). */
        fun tcpProbe(host: String, port: Int, timeoutMs: Int = CONNECT_TIMEOUT_MS): Boolean =
            try {
                Socket().use { it.connect(InetSocketAddress(host, port), timeoutMs); true }
            } catch (_: Exception) {
                false
            }
    }
}
