package app.zypherknot.core

import app.zypherknot.ui.LinkFailure
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The decisions the connection thread used to make inline, now pinned:
 * phase transitions, reconnect backoff, the approval window, keepalive
 * correlation, failure classification and the pin decision.
 */
class ControlPolicyTest {

    // --- reconnect policy ----------------------------------------------------

    @Test
    fun reconnectBacksOffAndCapsOut() {
        assertEquals(1_000L, ReconnectPolicy.delayMs(1))
        assertEquals(2_000L, ReconnectPolicy.delayMs(2))
        assertEquals(4_000L, ReconnectPolicy.delayMs(3))
        // capped, so a PC that is off does not keep the radio awake forever
        assertEquals(30_000L, ReconnectPolicy.delayMs(9))
        assertEquals(30_000L, ReconnectPolicy.delayMs(50))
        assertEquals(0L, ReconnectPolicy.delayMs(0))
    }

    @Test
    fun reconnectIsBounded() {
        assertFalse(ReconnectPolicy.exhausted(1))
        assertFalse(ReconnectPolicy.exhausted(ReconnectPolicy.MAX_ATTEMPTS - 1))
        assertTrue(ReconnectPolicy.exhausted(ReconnectPolicy.MAX_ATTEMPTS))
        // a few minutes at most, never an unbounded loop
        assertTrue(ReconnectPolicy.totalWindowMs() < 5 * 60_000L)
    }

    // --- approval window -----------------------------------------------------

    @Test
    fun theApprovalWindowStaysUnderTheHostsWindow() {
        // crates/daemon/src/pairing_manager.rs: offer_ttl = 120s.
        assertTrue(
            "the client must stop asking before the host forgets the session",
            ChallengePolicy.totalWindowMs() <= 120_000L,
        )
        assertTrue(ChallengePolicy.exhausted(ChallengePolicy.MAX_ATTEMPTS))
        assertFalse(ChallengePolicy.exhausted(1))
    }

    @Test
    fun reAsksSlowDownSoTheHostsApprovalListDoesNotFillUp() {
        // Each re-ask pushes another pending row on the PC; the delay must grow.
        val first = ChallengePolicy.delayMs(1)
        val later = ChallengePolicy.delayMs(4)
        assertTrue("each retry must be slower ($first then $later)", later > first)
        assertEquals(0L, ChallengePolicy.delayMs(0))
    }

    // --- keepalive correlation ------------------------------------------------

    @Test
    fun onlyTheMatchingPongCountsAsLiveness() {
        val tracker = KeepaliveTracker()
        tracker.sent(9L)
        assertFalse("an unrelated frame is not liveness", tracker.received(Incoming.Pong(8L)))
        assertFalse("a paired result is not liveness", tracker.received(Incoming.Paired("s", "p")))
        assertEquals(1, tracker.misses)
        assertTrue("the matching pong is", tracker.received(Incoming.Pong(9L)))
        assertEquals(0, tracker.misses)
    }

    @Test
    fun anUnansweredPingIsAMissAndTwoMissesKillTheLink() {
        val tracker = KeepaliveTracker()
        assertFalse(tracker.exhausted())
        tracker.sent(1L)
        assertFalse(tracker.exhausted())
        tracker.sent(2L)
        assertTrue(tracker.exhausted())
        tracker.reset()
        assertFalse(tracker.exhausted())
        assertEquals(0L, tracker.sentNonce)
    }

    @Test
    fun noPongYetMeansNothingIsLiveness() {
        val tracker = KeepaliveTracker()
        assertFalse(tracker.received(Incoming.Pong(1L)))
    }

    // --- failure classification ---------------------------------------------

    @Test
    fun rawSocketTextIsMappedToAHumanReason() {
        assertEquals(
            LinkFailure.UNREACHABLE,
            classifyFailure("failed connect to /192.168.31.237 (port 47891) after 8000ms"),
        )
        assertEquals(
            LinkFailure.TIMEOUT,
            classifyFailure("SocketTimeoutException: Read timed out"),
        )
        assertEquals(
            LinkFailure.REFUSED,
            classifyFailure("Connection refused"),
        )
        assertEquals(
            LinkFailure.TLS_PIN,
            classifyFailure("host fingerprint mismatch: expected cc…, got 68…"),
        )
        assertEquals(
            LinkFailure.TLS_HANDSHAKE,
            classifyFailure("PKIX path building failed"),
        )
        assertEquals(
            LinkFailure.HOST_CLOSED,
            classifyFailure("Socket closed"),
        )
        assertEquals(
            LinkFailure.HOST_REFUSED,
            classifyFailure("host refused: code expired"),
        )
    }

    @Test
    fun anUnrecognisedReasonStaysUnknownRatherThanGuessing() {
        assertEquals(LinkFailure.UNKNOWN, classifyFailure("banana"))
        assertEquals(LinkFailure.UNKNOWN, classifyFailure(null))
        assertEquals(LinkFailure.UNKNOWN, classifyFailure(""))
    }

    @Test
    fun aMalformedFrameIsRecognisedFromItsCode() {
        assertEquals(LinkFailure.MALFORMED, classifyFailure("host sent an undecodable frame", Wire.MALFORMED_CODE))
    }

    // --- the pin decision ----------------------------------------------------

    @Test
    fun aUsablePinDecidesAndAnUnusableOneRefuses() {
        val good = "a".repeat(64)
        assertEquals(PinDecision.MATCH, decidePin("A".repeat(64), good))
        assertEquals(PinDecision.MISMATCH, decidePin("b".repeat(64), good))
        // Not a fingerprint: nothing to compare, so nothing to trust.
        assertEquals(PinDecision.INVALID, decidePin("a".repeat(64), "not-a-fingerprint"))
        assertEquals(PinDecision.INVALID, decidePin("", "a".repeat(64)))
        assertEquals(PinDecision.INVALID, decidePin(good, ""))
        // 63 chars is as invalid as 65.
        assertEquals(PinDecision.INVALID, decidePin("a".repeat(63), "a".repeat(64)))
    }

    @Test
    fun groupingCharactersAHandTypedAreIgnored() {
        val expected = "ccdff11c46199b656fa03d3ba8723204f94bee62d313bbd115958c8f378c8d34"
        assertTrue(pinMatches("CCDF:F11C-4619 9B65 6FA0 3D3B A872 3204 F94B EE62 D313 BBD1 1595 8C8F 378C 8D34", expected))
        assertTrue(pinMatches(expected, "  ccdff11c46199b656fa03d3ba8723204f94bee62d313bbd115958c8f378c8d34\n"))
        // ...but only hex counts as a fingerprint.
        assertFalse(pinMatches("zzdff11c46199b656fa03d3ba8723204f94bee62d313bbd115958c8f378c8d34", expected))
    }

    /** The bug this locks out: the daemon pushes battery/clipboard frames into
     *  the same socket every 30 s. Each one used to be read in place of the
     *  pong, and each one counted as a missed ping, so a healthy link was
     *  dropped as "host stopped answering" and reconnected forever — which is
     *  exactly the crash loop a paired phone showed.
     */
    @Test
    fun anUnsolicitedFrameNeverCountsAsAMissedPing() {
        val tracker = KeepaliveTracker()
        tracker.sent(1)
        // The daemon pushes a Battery envelope (field 37) instead of a Pong.
        val battery = Wire.varintField(1, 47) + Wire.varintField(2, 1)
        val other = Incoming.Other(battery)
        // The push is not our answer, and reading it must not grow the miss
        // counter — that is the whole fix (the counter is what
        // `exhausted()` reads, so an idle-but-chatty host stays connected).
        assertFalse("a push is not the answer we asked for", tracker.received(other))
        assertEquals("the miss counter must survive an unsolicited frame", 1, tracker.misses)
        assertFalse("a chatty host is not a silent one", tracker.exhausted())
    }

    @Test
    fun aRealPongClearsTheMissCounter() {
        val tracker = KeepaliveTracker()
        tracker.sent(9)
        val pong = Incoming.Pong(nonce = 9)
        assertTrue("the pong answers the ping we sent", tracker.received(pong))
        assertEquals("the pong clears the miss counter", 0, tracker.misses)
    }

    @Test
    fun silenceStillKillsTheLink() {
        // An unanswered *ping* is still a miss: a peer that says nothing at
        // all must be dropped.
        val tracker = KeepaliveTracker()
        tracker.sent(1)
        tracker.sent(2)
        assertTrue("two silent pongs mean the peer is gone", tracker.exhausted())
    }
}
