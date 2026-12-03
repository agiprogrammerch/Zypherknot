package app.zypherknot.core

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** The pin is the whole authorisation decision for a LAN peer, so its
 *  comparison rules (case, whitespace) are pinned here. */
class PinTest {

    @Test
    fun identicalFingerprintsMatch() {
        assertTrue(pinMatches("ccdff11c46199b656fa03d3ba8723204f94bee62d313bbd115958c8f378c8d34", "ccdff11c46199b656fa03d3ba8723204f94bee62d313bbd115958c8f378c8d34"))
    }

    @Test
    fun caseAndWhitespaceAreNormalised() {
        assertTrue(pinMatches("CCDFF11C", "ccdff11c"))
        assertTrue(pinMatches("  ccdff11c\n", "ccdff11c  "))
    }

    @Test
    fun aDifferentHostNeverMatches() {
        assertFalse(pinMatches("ccdff11c46199b656fa03d3ba8723204f94bee62d313bbd115958c8f378c8d34", "680bef406e54cf8bc55548815525af2f01db3ee4e48145f265bdc67d602672bb"))
        assertFalse(pinMatches("", "ccdff11c"))
        assertFalse(pinMatches("ccdff11c", ""))
    }
}
