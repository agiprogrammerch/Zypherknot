package app.zypherknot.core

import android.os.Handler
import android.os.Looper
import android.util.Log
import app.zypherknot.core.Protocol
import app.zypherknot.pairing.PairingLink
import app.zypherknot.ui.HostLink
import app.zypherknot.ui.LinkFailure
import app.zypherknot.ui.LinkState
import java.io.InputStream
import java.net.InetSocketAddress
import java.security.MessageDigest
import java.security.cert.X509Certificate
import java.util.concurrent.atomic.AtomicBoolean
import javax.net.ssl.SSLSocket
import javax.net.ssl.X509TrustManager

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
 *     - `PairChallenge`           -> a human must approve on the PC; we re-ask a
 *       bounded number of times, backing off, and then give up (each re-ask
 *       pushes another pending row onto the PC's approval list).
 *     - `ErrorInfo`               -> the host refused, with a reason.
 *  4. Keep the socket open with a ping whose pong is correlated by nonce.
 *
 * Everything runs on one daemon thread; state changes are published to
 * [LinkBus] (the UI is a pure function of them). The thread is interruptible
 * and joinable: [stop] closes the socket and interrupts it, so nothing outlives
 * the thing that started it.
 */
class ControlClient(
    private val identity: PairingIdentity,
    private val onState: (HostLink) -> Unit,
) {
    private val main = Handler(Looper.getMainLooper())
    private val stopping = AtomicBoolean(false)

    private val lock = Any()

    /** The running connection thread, if any (one per process). */
    @Volatile
    private var worker: Thread? = null

    /** The live socket, closed by [stopAndJoin] to unblock a pending read. */
    @Volatile
    private var liveSocket: SSLSocket? = null

    /** Bytes we have written / read on this link (for the honest stats line). */
    @Volatile
    var bytesOut: Long = 0
        private set

    @Volatile
    var bytesIn: Long = 0
        private set

    /** True while a connection attempt is in flight. */
    val isRunning: Boolean
        get() = worker?.isAlive == true && !stopping.get()

    /**
     * Connect (or re-connect) to a host, in the background.
     *
     * Starts a *second* thread only after the previous one is gone: two writers
     * on one SSLSocket interleave their frames and two readers race on
     * `hostLink`, so starting over means stopping first.
     */
    fun connect(link: PairingLink, deviceName: String, deviceLabel: String) {
        stopAndJoin()
        stopping.set(false)
        bytesOut = 0
        bytesIn = 0
        val thread = Thread({ run(link, deviceName, deviceLabel) }, "zypherknot-control")
        synchronized(lock) { worker = thread }
        thread.start()
    }

    /** Drop the current connection (and any keepalive), and wait for the thread. */
    fun stop() {
        stopAndJoin()
    }

    /**
     * Ask the thread to finish, unblock it, and join it.
     *
     * The join is what keeps a thread from outliving its owner: without it the
     * reader sat in `readFrame` for up to READ_TIMEOUT (30 s) after the
     * Activity was gone, posting state to a dead handler and holding the
     * Activity itself alive through the [onState] lambda.
     */
    private fun stopAndJoin(timeoutMs: Long = JOIN_TIMEOUT_MS) {
        stopping.set(true)
        val thread = synchronized(lock) { worker }
        // Closing the socket makes a blocked read return at once; interrupting
        // breaks the sleep in the retry/keepalive loops.
        try {
            liveSocket?.close()
        } catch (_: Exception) {
        }
        thread?.interrupt()
        if (thread != null && thread !== Thread.currentThread()) {
            try {
                thread.join(timeoutMs)
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
            }
        }
        synchronized(lock) { if (worker === thread) worker = null }
    }

    // --- the connection ------------------------------------------------------

    /** What one connection attempt concluded. */
    private enum class Outcome {
        /** The link is over for good (refused, wrong host, out of attempts). */
        STOP,

        /** [stop] was called. */
        STOPPED,

        /** Transient failure: the run loop reconnects with backoff. */
        RETRY,
    }

    private fun run(link: PairingLink, deviceName: String, deviceLabel: String) {
        var attempt = 0
        while (!stopping.get()) {
            attempt++
            when (connectOnce(link, deviceName, deviceLabel, attempt)) {
                Outcome.STOP, Outcome.STOPPED -> return
                Outcome.RETRY -> {
                    if (stopping.get()) return
                    val delay = ReconnectPolicy.delayMs(attempt)
                    if (ReconnectPolicy.exhausted(attempt)) {
                        Log.w(TAG, "giving up after $attempt attempts to ${link.host}")
                        return
                    }
                    Log.i(TAG, "retry $attempt to ${link.host} in ${delay}ms")
                    post(
                        HostLink(
                            host = link.host,
                            port = link.port,
                            state = LinkState.CONNECTING,
                            detail = "retrying in ${delay / 1000}s",
                        ),
                    )
                    try {
                        Thread.sleep(delay)
                    } catch (_: InterruptedException) {
                        Thread.currentThread().interrupt()
                        return
                    }
                }
            }
        }
    }

    /** One connect + pair + hold attempt. */
    private fun connectOnce(
        link: PairingLink,
        deviceName: String,
        deviceLabel: String,
        attempt: Int,
    ): Outcome {
        post(
            HostLink(
                host = link.host,
                port = link.port,
                state = LinkState.CONNECTING,
                detail = "contacting ${link.host}:${link.port}",
            ),
        )
        var socket: SSLSocket? = null
        try {
            socket = pinnedSocket(link)
            val out = socket.getOutputStream()
            val input = socket.getInputStream()
            // The outcome comes from holding the link: a drop *after* pairing
            // is a reconnect, not the end of the link.
            return holdLink(link, deviceName, deviceLabel, out, input)
        } catch (e: SecurityException) {
            // The certificate did not match the QR: this host is not the host
            // the user scanned, so there is nothing to retry.
            publishFailure(link.host, LinkFailure.TLS_PIN, e.message, link.port)
            return Outcome.STOP
        } catch (e: Exception) {
            if (stopping.get()) return Outcome.STOPPED
            val kind = classifyFailure(e.message)
            // A host that answered with a protocol refusal, or sent bytes that
            // are not protobuf, is not going to change its mind on a retry.
            if (kind == LinkFailure.HOST_REFUSED || kind == LinkFailure.MALFORMED) {
                publishFailure(link.host, kind, e.message, link.port)
                return Outcome.STOP
            }
            if (ReconnectPolicy.exhausted(attempt)) {
                publishFailure(link.host, kind, e.message, link.port)
                return Outcome.STOP
            }
            Log.w(TAG, "attempt $attempt to ${link.host} failed: ${e.message}")
            return Outcome.RETRY
        } finally {
            try {
                socket?.close()
            } catch (_: Exception) {
            }
            synchronized(lock) { if (liveSocket === socket) liveSocket = null }
        }
    }

    /**
     * Pair with the host, then hold the link open.
     *
     * A host that closes or refuses is turned into state here rather than into
     * an exception the caller has to decode; the returned [Outcome] says whether
     * the run loop should reconnect (the link dropped after it was up) or stop.
     */
    private fun holdLink(
        link: PairingLink,
        deviceName: String,
        deviceLabel: String,
        out: java.io.OutputStream,
        input: InputStream,
    ): Outcome {
        var msgId = 1L
        var challengeAttempts = 0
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
            bytesOut += Wire.PREFIX_BYTES + request.size

            when (val read = Wire.readFrame(input)) {
                is FrameRead.Closed -> {
                    publishFailure(link.host, LinkFailure.HOST_CLOSED, "host closed the connection", link.port)
                    return Outcome.STOP
                }

                is FrameRead.Malformed -> {
                    publishFailure(link.host, LinkFailure.MALFORMED, read.reason, link.port)
                    return Outcome.STOP
                }

                is FrameRead.Frame -> {
                    bytesIn += Wire.PREFIX_BYTES + read.payload.size
                    when (val reply = Wire.parseReply(read.payload)) {
                        is Incoming.Paired -> {
                            val paired = HostLink(
                                connected = true,
                                host = link.host,
                                port = link.port,
                                state = LinkState.CONNECTED,
                                detail = "paired · $deviceLabel",
                                sas = reply.sas,
                                pairedAtMs = Wire.nowMs(),
                                bytesIn = bytesIn,
                                bytesOut = bytesOut,
                            )
                            post(paired)
                            // A drop while paired is a reconnect (see
                            // [ReconnectPolicy]), so its outcome is ours.
                            return keepAlive(linked = paired, out = out, input = input)
                        }

                        is Incoming.Challenge -> {
                            challengeAttempts++
                            // Every re-ask adds a row to the PC's approval list,
                            // so the window is bounded (see ChallengePolicy).
                            if (ChallengePolicy.exhausted(challengeAttempts)) {
                                publishFailure(link.host, LinkFailure.APPROVAL_TIMEOUT, null, link.port)
                                return Outcome.STOP
                            }
                            Log.i(TAG, "pairing needs approval: ${reply.hostName} (attempt $challengeAttempts)")
                            post(
                                HostLink(
                                    host = link.host,
                                    port = link.port,
                                    state = LinkState.AWAITING_APPROVAL,
                                    detail = "approve this device on ${reply.hostName}",
                                ),
                            )
                            val delay = ChallengePolicy.delayMs(challengeAttempts)
                            try {
                                Thread.sleep(delay)
                            } catch (_: InterruptedException) {
                                Thread.currentThread().interrupt()
                                return Outcome.STOPPED
                            }
                        }

                        is Incoming.Error -> {
                            publishFailure(link.host, LinkFailure.HOST_REFUSED, reply.message, link.port)
                            return Outcome.STOP
                        }

                        // A pong or an event we do not speak yet: keep waiting.
                        is Incoming.Pong, is Incoming.Other -> Log.i(
                            TAG,
                            "ignoring a frame before pairing finished",
                        )
                    }
                }
            }
        }
        return if (stopping.get()) Outcome.STOPPED else Outcome.STOP
    }

    /**
     * Keep the link alive: a ping every [KEEPALIVE_MS], and the *matching*
     * pong behind it.
     *
     * A ping counts only when its pong comes back with the nonce we sent; a
     * frame of any other kind proves the peer is awake but not that it is
     * answering us. After [KeepaliveTracker.MAX_MISSES] unanswered pings the
     * link is dropped and [run] reconnects instead of stranding the user.
     */
    private fun keepAlive(
        linked: HostLink,
        out: java.io.OutputStream,
        input: InputStream,
    ): Outcome {
        val tracker = KeepaliveTracker()
        var nonce = 1L
        while (!stopping.get()) {
            try {
                // One outstanding ping: a second one cannot be answered in
                // order anyway, and it would let an unsolicited push look like
                // progress. The pong we are waiting for is the only thing that
                // clears the counter (see KeepaliveTracker).
                val frame = Wire.frame(Wire.pingNonce(nonce))
                out.write(frame)
                out.flush()
                bytesOut += Wire.PREFIX_BYTES + frame.size
                tracker.sent(nonce)

                when (val read = Wire.readFrame(input)) {
                    is FrameRead.Closed -> {
                        // The peer went away: reconnect rather than strand the
                        // user on "Try again".
                        publishFailure(linked.host, LinkFailure.HOST_CLOSED, "host closed the connection", linked.port)
                        return Outcome.RETRY
                    }

                    is FrameRead.Malformed -> {
                        publishFailure(linked.host, LinkFailure.MALFORMED, read.reason, linked.port)
                        return Outcome.STOP
                    }

                    is FrameRead.Frame -> {
                        bytesIn += Wire.PREFIX_BYTES + read.payload.size
                        val reply = Wire.parseReply(read.payload)
                        when {
                            // The answer we were waiting for: the link is alive.
                            tracker.received(reply) -> post(
                                linked.copy(
                                    bytesIn = bytesIn,
                                    bytesOut = bytesOut,
                                    pairedAtMs = linked.pairedAtMs,
                                ),
                            )

                            // Anything else the host chose to say (a battery
                            // push, a clipboard event) is not a missed ping:
                            // the peer is demonstrably awake. Read on without
                            // touching the miss counter — otherwise the pushes
                            // the daemon sends every 30 s would starve the pong
                            // this loop is waiting for and drop a healthy link.
                            reply is Incoming.Other -> {
                                Log.v(TAG, "unsolicited frame while paired; link is alive")
                            }

                            tracker.exhausted() -> {
                                Log.w(TAG, "no pong for ${tracker.sentNonce}; dropping the link")
                                publishFailure(linked.host, LinkFailure.TIMEOUT, "host stopped answering pings", linked.port)
                                return Outcome.RETRY
                            }
                        }
                    }
                }
                Thread.sleep(KEEPALIVE_MS)
            } catch (e: Exception) {
                if (stopping.get()) return Outcome.STOPPED
                val kind = classifyFailure(e.message)
                publishFailure(linked.host, kind, e.message, linked.port)
                // A socket error is usually a sleeping PC: reconnect.
                return when (kind) {
                    LinkFailure.HOST_REFUSED, LinkFailure.MALFORMED, LinkFailure.TLS_PIN -> Outcome.STOP
                    else -> Outcome.RETRY
                }
            }
        }
        return Outcome.STOPPED
    }

    /**
     * Publish a failure, mapping the raw exception text to a typed reason.
     *
     * The raw text ("failed connect to /192.168.31.237 (port 47891) after
     * 8000ms") never reaches the UI: [LinkFailure] does, and the UI turns that
     * into one sentence plus the advice the case deserves.
     */
    private fun publishFailure(
        host: String?,
        kind: LinkFailure,
        raw: String?,
        port: Int = Protocol.DEFAULT_CONTROL_PORT,
    ) {
        Log.w(TAG, "link to $host failed: $kind ($raw)")
        post(
            HostLink(
                host = host,
                port = port,
                state = LinkState.FAILED,
                detail = raw.orEmpty(),
                failure = kind,
            ),
        )
    }

    private fun post(link: HostLink) {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            onState(link)
        } else {
            // Only post while we are still wanted: a queued message must not
            // reach an Activity that has already gone away.
            main.post { if (!stopping.get()) onState(link) }
        }
    }

    // --- TLS + pinning -------------------------------------------------------

    /**
     * Open a TLS socket whose certificate must match the fingerprint in the
     * link. A mismatch throws, so a wrong host never sees a PairRequest.
     */
    private fun pinnedSocket(link: PairingLink): SSLSocket {
        val expected = link.fingerprint
        // A pin that is not a 64-character hex fingerprint cannot authorise
        // anything: refuse before dialling rather than comparing nonsense.
        if (!isFingerprintShape(expected)) {
            throw SecurityException("the pairing link carries no usable host fingerprint")
        }
        val factory = processSocketFactory()
        val raw = factory.createSocket()
        raw.connect(InetSocketAddress(link.host, link.port), CONNECT_TIMEOUT_MS)
        raw.soTimeout = READ_TIMEOUT_MS
        val tls = raw as SSLSocket
        synchronized(lock) { liveSocket = tls }
        // TLS 1.3 where the platform has it, 1.2 otherwise (both are the ones
        // the Rust host speaks).
        tls.enabledProtocols = tls.supportedProtocols.filter { it == "TLSv1.3" || it == "TLSv1.2" }.toTypedArray()
        tls.startHandshake()
        val chain = tls.session.peerCertificates
        val leaf = chain.firstOrNull() as? X509Certificate
            ?: throw SecurityException("host sent no certificate")
        val presented = MessageDigest.getInstance("SHA-256").digest(leaf.encoded).toHexLower()
        when (decidePin(presented, expected)) {
            PinDecision.MISMATCH -> {
                tls.close()
                throw SecurityException(
                    "host fingerprint mismatch: expected ${expected.take(16)}…, got ${presented.take(16)}…",
                )
            }

            PinDecision.INVALID -> {
                tls.close()
                throw SecurityException("the host presented an unusable certificate fingerprint")
            }

            PinDecision.MATCH -> Unit
        }
        return tls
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

        private const val KEEPALIVE_MS = 20_000L
        private const val CONNECT_TIMEOUT_MS = 8_000
        private const val READ_TIMEOUT_MS = 30_000

        /**
         * How long [stopAndJoin] waits for the connection thread.
         *
         * The socket close and the interrupt unblock it immediately, so this is
         * only the safety net for a thread that is wedged in native TLS.
         */
        private const val JOIN_TIMEOUT_MS = 2_000L

        /**
         * The TLS context, created once per process.
         *
         * It used to be `by lazy` on an Activity-scoped client, which built a
         * fresh native TLS context on every rotation; one per process is both
         * cheaper and the right lifetime for something with no per-screen state.
         *
         * The trust-all manager is a deliberate, documented decision:
         *  - there is no CA to check, and a self-signed LAN peer can never
         *    satisfy a public trust store, so a trust-all manager is the only
         *    way to reach it at all;
         *  - authentication is the certificate pin (the SHA-256 in the QR, i.e.
         *    the out-of-band channel), compared in [pinnedSocket] *before* a
         *    single PairRequest byte is written;
         *  - the leaf's validity dates are still checked and logged: an expired
         *    certificate means the host should be re-paired, and that is exactly
         *    the case where the log must say so.
         */
        private val processFactory: javax.net.ssl.SSLSocketFactory by lazy {
            val trustAll = object : X509TrustManager {
                override fun checkClientTrusted(
                    chain: Array<out java.security.cert.X509Certificate>?,
                    authType: String?,
                ) = Unit

                override fun checkServerTrusted(
                    chain: Array<out java.security.cert.X509Certificate>?,
                    authType: String?,
                ) {
                    if (chain.isNullOrEmpty()) throw IllegalArgumentException("host sent no certificate")
                    val leaf = chain[0]
                    if (!leaf.notAfter.after(java.util.Date())) {
                        Log.w(TAG, "host certificate expired at ${leaf.notAfter} — pinning still decides")
                    }
                }

                override fun getAcceptedIssuers(): Array<java.security.cert.X509Certificate> = emptyArray()
            }
            val context = javax.net.ssl.SSLContext.getInstance("TLS")
            context.init(null, arrayOf<javax.net.ssl.TrustManager>(trustAll), null)
            context.socketFactory
        }

        /** The process-scoped socket factory (see [processFactory]). */
        fun processSocketFactory(): javax.net.ssl.SSLSocketFactory = processFactory
    }
}