package app.zypherknot.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The identity's shape rules. The class itself needs a [android.content.Context]
 * for its SharedPreferences, so what is testable on the JVM is exactly what the
 * host depends on: that a fingerprint is 64 hex characters and that a device id
 * is never 0 (0 means "absent" on disk).
 */
class PairingIdentityTest {

    @Test
    fun aFreshIdentityIsSixtyFourLowercaseHexCharacters() {
        val value = PairingIdentity.randomHex()
        assertEquals(64, value.length)
        assertTrue("hex only", value.all { it in '0'..'9' || it in 'a'..'f' })
        assertTrue("a fingerprint the host can pin", isFingerprintShape(value))
    }

    @Test
    fun twoIdentitiesDoNotCollide() {
        val seen = HashSet<String>()
        repeat(200) { seen.add(PairingIdentity.randomHex()) }
        assertEquals("random 32-byte ids must be distinct", 200, seen.size)
    }

    @Test
    fun deviceIdsAreNeverZero() {
        repeat(200) {
            val id = PairingIdentity.randomId()
            assertFalse("0 means absent", id == 0L)
        }
    }

    @Test
    fun aStoredFingerprintIsRecognisedAsOne() {
        assertTrue(PairingIdentity.isFingerprint("a".repeat(64)))
        // hand-typed grouping characters are normalised, not rejected
        val grouped = "ccdff11c".repeat(8).chunked(2).joinToString(":")
        assertEquals(64 + 31, grouped.length)
        assertTrue(PairingIdentity.isFingerprint(grouped))
        assertFalse(PairingIdentity.isFingerprint("a".repeat(63)))
        assertFalse(PairingIdentity.isFingerprint("z".repeat(64)))
        assertFalse(PairingIdentity.isFingerprint(""))
    }
}