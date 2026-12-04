package app.zypherknot.core

import app.zypherknot.ui.LinkFailure

/**
 * The control client's decisions, as pure functions.
 *
 * Everything here is side-effect free and Android-free, so the JVM unit tests
 * can pin the behaviour that used to be buried inside the connection thread:
 * how a failure is classified, how a reconnect backs off, how long a host may
 * keep us waiting for approval, and when a keepalive actually proves the link
 * is alive. [ControlClient] is the thin I/O shell that feeds events in here.
 *
 * [LinkFailure] lives with the UI state model (`ui/ZkState.kt`): it is the
 * user-facing half of a failure, and the classifier below only decides which
 * one it is.
 */

/**
 * Classify the reason a connection attempt ended.
 *
 * [raw] is the exception message (or the human line the client built); it is
 * matched on the substrings the JDK/Android actually produce, and anything
 * unrecognised stays [LinkFailure.UNKNOWN] rather than guessing.
 */
fun classifyFailure(raw: String?, code: Long = 0L): LinkFailure {
    if (code == Wire.MALFORMED_CODE) return LinkFailure.MALFORMED
    val text = raw?.lowercase() ?: return LinkFailure.UNKNOWN
    if (text.isEmpty()) return LinkFailure.UNKNOWN
    return when {
        text.contains("fingerprint mismatch") -> LinkFailure.TLS_PIN
        text.contains("pkix") || text.contains("certificate") || text.contains("handshake") ->
            LinkFailure.TLS_HANDSHAKE

        text.contains("connection refused") || text.contains("econnrefused") ->
            LinkFailure.REFUSED

        text.contains("no route to host") || text.contains("network is unreachable") ||
            text.contains("failed connect to") || text.contains("unreachable") ||
            text.contains("no address associated with hostname") ->
            LinkFailure.UNREACHABLE

        text.contains("timed out") || text.contains("timeout") ->
            LinkFailure.TIMEOUT

        text.contains("closed the connection") || text.contains("socket closed") ||
            text.contains("connection reset") || text.contains("eof") ->
            LinkFailure.HOST_CLOSED

        text.contains("host refused") -> LinkFailure.HOST_REFUSED
        text.contains("undecodable") -> LinkFailure.MALFORMED
        text.contains("stopped") -> LinkFailure.STOPPED
        else -> LinkFailure.UNKNOWN
    }
}

/**
 * Reconnect backoff: a dropped link is usually a laptop that went to sleep, so
 * the first retries are quick and the later ones are patient.
 *
 * Deliberately bounded — after [MAX_RECONNECT_ATTEMPTS] the client gives up
 * and tells the user instead of looping forever in the background.
 */
object ReconnectPolicy {
    const val FIRST_ATTEMPT_MS = 1_000L
    const val MAX_ATTEMPTS = 8
    private const val MAX_DELAY_MS = 30_000L
    private const val FACTOR = 2L

    /** Delay before reconnect attempt [attempt] (1 = the first retry). */
    fun delayMs(attempt: Int): Long {
        if (attempt < 1) return 0L
        var delay = FIRST_ATTEMPT_MS
        repeat(attempt - 1) { delay = (delay * FACTOR).coerceAtMost(MAX_DELAY_MS) }
        return delay
    }

    /** True when no further attempt is allowed. */
    fun exhausted(attempt: Int): Boolean = attempt >= MAX_ATTEMPTS

    /** Total window the whole policy spans, for logs and tests. */
    fun totalWindowMs(): Long = (1..MAX_ATTEMPTS).sumOf { delayMs(it) }
}

/**
 * The human-approval window.
 *
 * The host keeps a pairing session for 120 s
 * (`crates/daemon/src/pairing_manager.rs`, `offer_ttl`), and every repeated
 * PairRequest pushes *another* pending row onto the PC's approval list. So the
 * client asks a bounded number of times, slowing down, and then stops rather
 * than spamming the host's list.
 */
object ChallengePolicy {
    const val MAX_ATTEMPTS = 8
    private const val FIRST_DELAY_MS = 3_000L
    private const val STEP_MS = 3_000L
    private const val MAX_DELAY_MS = 15_000L

    /** Delay before re-asking after attempt [attempt] (1 = the first re-ask). */
    fun delayMs(attempt: Int): Long =
        if (attempt < 1) 0L else (FIRST_DELAY_MS + (attempt - 1) * STEP_MS).coerceAtMost(MAX_DELAY_MS)

    /** True when the host has had its window and never approved. */
    fun exhausted(attempt: Int): Boolean = attempt >= MAX_ATTEMPTS

    /** Cumulative wait the policy spans (must stay inside the host's window). */
    fun totalWindowMs(): Long = (1..MAX_ATTEMPTS).sumOf { delayMs(it) }
}

/**
 * Keepalive bookkeeping: a ping is only answered by *its* pong.
 *
 * Before this, any frame — including a clipboard event the client does not
 * understand — counted as liveness, so a half-dead link looked healthy. Now
 * the nonce we sent must come back, and an unanswered ping is a miss.
 */
class KeepaliveTracker {
    /** Nonce of the last ping we sent (0 = none yet). */
    var sentNonce: Long = 0L
        private set

    /** Consecutive pings without their matching pong. */
    var misses: Int = 0
        private set

    /** True once [missing] pings have gone unanswered. */
    fun exhausted(): Boolean = misses >= MAX_MISSES

    /** Record a ping going out. */
    fun sent(nonce: Long) {
        sentNonce = nonce
        misses += 1
    }

    /**
     * Does [frame] answer the ping we are waiting on?
     *
     * Only a `Pong{nonce}` whose nonce equals the one we sent counts; anything
     * else leaves the miss counter alone (the peer is awake, it just said
     * something we did not ask for).
     */
    fun received(frame: Incoming): Boolean {
        if (frame !is Incoming.Pong || sentNonce == 0L) return false
        if (frame.nonce != sentNonce) return false
        misses = 0
        return true
    }

    /** Clear the bookkeeping (a fresh connection). */
    fun reset() {
        sentNonce = 0L
        misses = 0
    }

    companion object {
        /** Missed pongs tolerated before the link is called dead. */
        const val MAX_MISSES = 2
    }
}

/** Outcome of comparing the certificate we were shown with the pin in the QR. */
enum class PinDecision {
    /** Same host. */
    MATCH,

    /** Different host: refuse before any pairing byte is written. */
    MISMATCH,

    /**
     * The pin itself is not a fingerprint we can act on (not 64 hex chars), so
     * there is nothing to compare and the link must not be trusted.
     */
    INVALID,
}

/**
 * Decide whether the presented certificate authorises the host we dialled.
 *
 * The pin is the whole security decision for a self-signed LAN peer, so an
 * unusable pin (see [isFingerprintShape]) is a refusal rather than a
 * "close enough".
 */
fun decidePin(presented: String, expected: String): PinDecision {
    if (!isFingerprintShape(expected)) return PinDecision.INVALID
    if (!isFingerprintShape(presented)) return PinDecision.INVALID
    return if (pinMatches(presented, expected)) PinDecision.MATCH else PinDecision.MISMATCH
}