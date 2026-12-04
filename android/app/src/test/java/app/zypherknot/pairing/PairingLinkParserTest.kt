package app.zypherknot.pairing

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * JVM unit tests for the pairing-link parser (run by CI: `gradle test`).
 * Mirror of crates/core/src/discovery.rs tests — same vectors, same rules.
 */
class PairingLinkParserTest {

    /** A real fingerprint is a hex SHA-256: the parser enforces that shape. */
    private val FP = "ccdff11c46199b656fa03d3ba8723204f94bee62d313bbd115958c8f378c8d34"

    @Test
    fun parsesCanonicalLink() {
        val uri = "zypherknot://pair?h=192.168.1.42&p=47891&fp=${FP.uppercase()}&c=123456"
        val result = PairingLinkParser.parse(uri)
        assertTrue("expected success, got $result", result is LinkParseResult.Success)
        val link = (result as LinkParseResult.Success).link
        assertEquals("192.168.1.42", link.host)
        assertEquals(47891, link.port)
        assertEquals(FP, link.fingerprint) // normalized to lowercase
        assertEquals("123456", link.code)
    }

    @Test
    fun percentDecodesEscapes() {
        val uri = "zypherknot://pair?h=fe80%3A%3A1&p=47891&fp=$FP&c=000000"
        val link = (PairingLinkParser.parse(uri) as LinkParseResult.Success).link
        assertEquals("fe80::1", link.host)
    }

    @Test
    fun rejectsBadScheme() {
        assertEquals(
            LinkError.BAD_SCHEME,
            (PairingLinkParser.parse("http://pair?h=1") as LinkParseResult.Failure).error
        )
    }

    @Test
    fun rejectsBadAction() {
        assertEquals(
            LinkError.BAD_ACTION,
            (PairingLinkParser.parse("zypherknot://other?h=1") as LinkParseResult.Failure).error
        )
        assertEquals(
            LinkError.BAD_ACTION,
            (PairingLinkParser.parse("zypherknot://pair") as LinkParseResult.Failure).error
        )
    }

    @Test
    fun rejectsPortZero() {
        assertEquals(
            LinkError.BAD_PORT,
            (PairingLinkParser.parse("zypherknot://pair?h=1&p=0&fp=a&c=1")
                as LinkParseResult.Failure).error
        )
    }

    @Test
    fun rejectsMissingFields() {
        assertEquals(
            LinkError.MISSING_FIELD,
            (PairingLinkParser.parse("zypherknot://pair?p=1&fp=a&c=1")
                as LinkParseResult.Failure).error
        )
    }

    @Test
    fun rejectsBadEscape() {
        assertEquals(
            LinkError.BAD_ESCAPE,
            (PairingLinkParser.parse("zypherknot://pair?h=%zz&p=1&fp=a&c=1")
                as LinkParseResult.Failure).error
        )
    }

    @Test
    fun rejectsAFingerprintThatIsNotASha256() {
        // The fingerprint is the whole authentication of a LAN peer: if it is
        // not 64 hex characters it cannot pin a certificate, so the link is
        // rejected here instead of failing halfway through the handshake.
        val fp = "abc"
        assertEquals(
            "a 3-character fingerprint cannot pin anything",
            LinkError.BAD_FINGERPRINT,
            (PairingLinkParser.parse("zypherknot://pair?h=10.0.0.2&p=47891&fp=$fp&c=123456")
                as LinkParseResult.Failure).error,
        )
        assertEquals(
            LinkError.BAD_FINGERPRINT,
            (PairingLinkParser.parse(
                "zypherknot://pair?h=10.0.0.2&p=47891&fp=${"a".repeat(63)}&c=123456",
            ) as LinkParseResult.Failure).error,
        )
    }

    @Test
    fun acceptsARealSixtyFourCharacterFingerprint() {
        val fp = "ccdff11c46199b656fa03d3ba8723204f94bee62d313bbd115958c8f378c8d34"
        val link = (PairingLinkParser.parse(
            "zypherknot://pair?h=10.0.0.2&p=47891&fp=${fp.uppercase()}&c=123456",
        ) as LinkParseResult.Success).link
        assertEquals("normalised to lowercase", fp, link.fingerprint)
    }

    @Test
    fun describesTheLinkForTheUi() {
        val link = (PairingLinkParser.parse(
            "zypherknot://pair?h=10.0.0.2&p=47891&fp=${"a".repeat(64)}&c=123456",
        ) as LinkParseResult.Success).link
        assertEquals("10.0.0.2:47891 · code 123456 · ${"a".repeat(12)}…", link.describe())
    }
}