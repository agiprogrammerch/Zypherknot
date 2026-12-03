package app.zypherknot.core

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The wire codec is what makes a scanned QR turn into a paired device, so the
 * encoding is pinned here — not discovered on a phone.
 */
class WireTest {

    @Test
    fun varintsMatchTheProtobufSpec() {
        assertArrayEquals(byteArrayOf(0x00), Wire.varint(0))
        assertArrayEquals(byteArrayOf(0x01), Wire.varint(1))
        assertArrayEquals(byteArrayOf(0x7F), Wire.varint(127))
        // 300 = 0b10_0101100: low group 0101100 (0xAC with continuation), then 10.
        assertArrayEquals(byteArrayOf(0xAC.toByte(), 0x02), Wire.varint(300))
        assertArrayEquals(byteArrayOf(0xFF.toByte(), 0xFF.toByte(), 0xFF.toByte(), 0xFF.toByte(), 0x0F), Wire.varint(0xFFFFFFFF))
    }

    @Test
    fun framePrefixesThePayloadWithItsBigEndianLength() {
        val payload = byteArrayOf(0x0A, 0x03, 'h'.code.toByte(), 'i'.code.toByte(), '!'.code.toByte())
        val frame = Wire.frame(payload)
        assertEquals(Wire.PREFIX_BYTES + payload.size, frame.size)
        assertEquals(payload.size, java.nio.ByteBuffer.wrap(frame, 0, 4).int)
        assertArrayEquals(payload, frame.copyOfRange(4, frame.size))
    }

    @Test
    fun pairRequestCarriesEveryFieldTheHostReads() {
        val request = Wire.pairRequest(
            deviceName = "Google Pixel 7",
            apiLevel = 27,
            release = "8.1.0",
            model = "Pixel 7",
            protocolVersion = 1,
            caps = 0,
            pairingCode = "263756",
            deviceId = 42,
            clientFingerprint = "a".repeat(64),
        )
        val fields = readAll(request)

        assertEquals("Google Pixel 7", fields.strings[1])
        assertEquals(1L, fields.varints[3])
        assertEquals(0L, fields.varints[4])
        assertEquals("263756", fields.strings[5])
        assertEquals(42L, fields.varints[6])
        assertEquals("a".repeat(64), fields.strings[7])

        // Platform.android_client
        val platform = fields.messages[2]!!
        val client = readAll(platform).messages[2]
        assertNotNull("android_client must be field 2 of Platform", client)
        val clientFields = readAll(client!!)
        assertEquals(27L, clientFields.varints[1])
        assertEquals("8.1.0", clientFields.strings[2])
        assertEquals("Pixel 7", clientFields.strings[3])
    }

    @Test
    fun envelopeCarriesKindAndMsgId() {
        val envelope = Wire.envelope(
            kind = Kind.REQUEST,
            msgId = 7,
            sentAtMs = 1_700_000_000_000,
            payloadField = EnvelopeField.PAIR_REQUEST,
            payload = Wire.pairRequest("d", 24, "7.0", "m", 1, 0, "000000", 1, "f"),
        )
        val fields = readAll(envelope)
        assertEquals(7L, fields.varints[EnvelopeField.MSG_ID])
        assertEquals(Kind.REQUEST.toLong(), fields.varints[EnvelopeField.KIND])
        assertEquals(1_700_000_000_000L, fields.varints[EnvelopeField.SENT_AT_MS])
        assertNotNull(fields.messages[EnvelopeField.PAIR_REQUEST])
    }

    @Test
    fun aPairedResultIsReadAsPaired() {
        val body = Wire.varintField(1, 1) + Wire.string(4, "Dr-Doom") + Wire.string(6, "7-cedar")
        val reply = Incoming.Paired(sas = "7-cedar", peerName = "Dr-Doom")
        val parsed = Wire.parseReply(Wire.envelope(Kind.RESPONSE, 1, 0, EnvelopeField.PAIR_RESULT, body))
        assertEquals(reply.javaClass, parsed.javaClass)
        assertTrue(parsed is Incoming.Paired)
        assertEquals("7-cedar", (parsed as Incoming.Paired).sas)
        assertEquals("Dr-Doom", parsed.peerName)
    }

    @Test
    fun aRefusalBecomesAnErrorWithTheReason() {
        val body = Wire.varintField(1, 0) + Wire.string(5, "code expired")
        val parsed = Wire.parseReply(
            Wire.envelope(Kind.RESPONSE, 1, 0, EnvelopeField.PAIR_RESULT, body),
        )
        assertTrue(parsed is Incoming.Error)
        assertEquals("code expired", (parsed as Incoming.Error).message)
    }

    @Test
    fun aChallengeCarriesTheHostName() {
        val body = Wire.string(1, "b".repeat(64)) + Wire.string(2, "Dr-Doom")
        val parsed = Wire.parseReply(
            Wire.envelope(Kind.RESPONSE, 1, 0, EnvelopeField.PAIR_CHALLENGE, body),
        )
        assertTrue(parsed is Incoming.Challenge)
        assertEquals("Dr-Doom", (parsed as Incoming.Challenge).hostName)
        assertEquals("b".repeat(64), parsed.hostFingerprint)
    }

    @Test
    fun anErrorInfoIsReadWithCodeAndMessage() {
        val body = Wire.varintField(1, 3) + Wire.string(2, "not paired")
        val parsed = Wire.parseReply(Wire.envelope(Kind.RESPONSE, 1, 0, EnvelopeField.ERROR, body))
        assertTrue(parsed is Incoming.Error)
        assertEquals(3, (parsed as Incoming.Error).code)
        assertEquals("not paired", parsed.message)
    }

    @Test
    fun anUnknownPayloadIsSkippedNotCrashed() {
        val parsed = Wire.parseReply(Wire.envelope(Kind.EVENT, 1, 0, 30, Wire.string(1, "clipboard")))
        assertTrue(parsed is Incoming.Other)
    }

    @Test
    fun anEnvelopeWithNoKnownPayloadReadsAsOther() {
        val envelope = Wire.envelope(Kind.EVENT, 5, 0, 41, Wire.string(1, "https://x"))
        assertTrue(Wire.parseReply(envelope) is Incoming.Other)
    }

    @Test
    fun hexHelpersAreLowercaseAndComplete() {
        assertEquals("00", byteArrayOf(0).toHexLower())
        assertEquals("ff", byteArrayOf(0xFF.toByte()).toHexLower())
        assertEquals("0a1b2c", byteArrayOf(10, 27, 44).toHexLower())
        // SHA-256 of the empty input, the standard test vector.
        assertEquals(
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ByteArray(0).sha256Hex(),
        )
    }

    @Test
    fun pingCarriesItsNonce() {
        val ping = Wire.pingNonce(9)
        val fields = readAll(ping)
        assertEquals(9L, fields.varints[EnvelopeField.MSG_ID])
        val body = fields.messages[EnvelopeField.PING]
        assertNotNull(body)
        assertEquals(9L, readAll(body!!).varints[1])
    }

    // --- helpers -------------------------------------------------------------

    private class Fields(
        val varints: MutableMap<Int, Long> = mutableMapOf(),
        val strings: MutableMap<Int, String> = mutableMapOf(),
        val messages: MutableMap<Int, ByteArray> = mutableMapOf(),
    )

    private fun readAll(bytes: ByteArray): Fields {
        val out = Fields()
        val reader = Wire.Reader(bytes)
        while (reader.hasNext()) {
            val (field, wire) = reader.readTag()
            when (wire) {
                0L -> out.varints[field] = reader.readVarint()
                2L -> {
                    val raw = reader.readBytes()
                    @Suppress("UNUSED_EXPRESSION")
                    out.strings[field] = String(raw, Charsets.UTF_8)
                    out.messages[field] = raw
                }
                else -> reader.skip(wire)
            }
        }
        return out
    }
}
