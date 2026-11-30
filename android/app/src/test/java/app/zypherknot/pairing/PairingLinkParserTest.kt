package app.zypherknot.pairing

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * JVM unit tests for the pairing-link parser (run by CI: `gradle test`).
 * Mirror of crates/core/src/discovery.rs tests — same vectors, same rules.
 */
class PairingLinkParserTest {

    @Test
    fun parsesCanonicalLink() {
        val uri = "zypherknot://pair?h=192.168.1.42&p=47891&fp=ABCDEF&c=123456"
        val result = PairingLinkParser.parse(uri)
        assertTrue("expected success, got $result", result is LinkParseResult.Success)
        val link = (result as LinkParseResult.Success).link
        assertEquals("192.168.1.42", link.host)
        assertEquals(47891, link.port)
        assertEquals("abcdef", link.fingerprint) // normalized to lowercase
        assertEquals("123456", link.code)
    }

    @Test
    fun percentDecodesEscapes() {
        val uri = "zypherknot://pair?h=fe80%3A%3A1&p=47891&fp=aa&c=000000"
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
}