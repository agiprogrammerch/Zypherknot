package app.zypherknot.core

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.InputStream

/**
 * The decoder is fed bytes from a socket, so every one of these tests is a
 * crash the Rust peer (or anyone on the LAN) can cause.
 *
 * The rule the codec follows: a malformed frame produces a
 * [WireFormatException] that [Wire.parseReply] maps to an [Incoming.Error],
 * and a [FrameRead.Malformed] at the frame layer — never an [Error] like
 * OutOfMemoryError, which the connection loop could not catch, and never a
 * silently wrong value.
 */
class WireMalformedTest {

    // --- the length that used to allocate ------------------------------------

    @Test
    fun aHostileBlobLengthIsRejectedNotAllocated() {
        // Old code: `bytes.copyOfRange(position, position + 0x7FFFFFFF)` —
        // copyOfRange sizes the destination BEFORE the range is validated, so
        // this announced ~2 GiB and threw OutOfMemoryError, an Error the
        // connection loop's `catch (e: Exception)` cannot catch.
        val payload = byteArrayOf(0x0A) + Wire.varint(0x7FFFFFFFL) + byteArrayOf(0x01, 0x02)
        val reader = Wire.Reader(payload)
        reader.readTag()
        val error = runCatching { reader.readBytes() }.exceptionOrNull()
        assertTrue(
            "a hostile length must be a WireFormatException, was $error",
            error is WireFormatException,
        )
        // And through the public decoder it is a normal protocol error.
        val parsed = Wire.parseReply(payload)
        assertTrue(parsed is Incoming.Error)
        assertEquals(Wire.MALFORMED_CODE, (parsed as Incoming.Error).code)
    }

    @Test
    fun theHeapCannotEvenHoldWhatTheOldCodeTriedToAllocate() {
        // Proof of the bug: a test JVM that cannot allocate 2 GiB would have
        // died on the old `copyOfRange`, and the daemon runs on phones that
        // cannot either.
        assertTrue(
            "the old code path relied on allocating ~2 GiB for one frame",
            2L * 1024 * 1024 * 1024 > Runtime.getRuntime().maxMemory(),
        )
    }

    @Test
    fun aLengthPastTheEndOfTheMessageIsRejected() {
        // Well-formed protobuf, truncated: length says 8, only 2 bytes exist.
        val payload = byteArrayOf(0x0A, 0x08, 0x68, 0x69)
        val reader = Wire.Reader(payload)
        reader.readTag()
        assertTrue(runCatching { reader.readBytes() }.exceptionOrNull() is WireFormatException)
    }

    @Test
    fun aZeroLengthBlobIsAnEmptySliceNotAnError() {
        val reader = Wire.Reader(byteArrayOf(0x0A, 0x00))
        reader.readTag()
        assertEquals(0, reader.readBytes().size)
    }

    // --- varints -------------------------------------------------------------

    @Test
    fun aTruncatedVarintThrowsInsteadOfRunningOffTheEnd() {
        val bytes = byteArrayOf(0x80.toByte(), 0x80.toByte(), 0x80.toByte())
        val error = runCatching { Wire.Reader(bytes).readVarint() }.exceptionOrNull()
        assertTrue("a varint that never terminates is malformed", error is WireFormatException)
    }

    @Test
    fun aTenByteVarintDecodesToTheValueTheSenderWrote() {
        // -1 as a uint64 is the canonical ten-byte varint.
        assertArrayEquals(
            byteArrayOf(
                0xFF.toByte(), 0xFF.toByte(), 0xFF.toByte(), 0xFF.toByte(),
                0xFF.toByte(), 0xFF.toByte(), 0xFF.toByte(), 0xFF.toByte(),
                0xFF.toByte(), 0x01,
            ),
            Wire.varint(-1L),
        )
        assertEquals(-1L, Wire.Reader(Wire.varint(-1L)).readVarint())
        assertEquals(Long.MAX_VALUE, Wire.Reader(Wire.varint(Long.MAX_VALUE)).readVarint())
        assertEquals(Long.MIN_VALUE, Wire.Reader(Wire.varint(Long.MIN_VALUE)).readVarint())
    }

    @Test
    fun anElevenByteVarintIsRejectedRatherThanMaskedToAWrongValue() {
        // The JVM's `shl` masks the shift to 6 bits, so an over-long varint
        // silently decoded to a *different* number; that is worse than failing.
        val tooLong = ByteArray(11) { 0x80.toByte() }
        val error = runCatching { Wire.Reader(tooLong).readVarint() }.exceptionOrNull()
        assertTrue(error is WireFormatException)
    }

    @Test
    fun varintsAboveTwoToThe63RoundTrip() {
        // 2^63 - 1 and 2^63 are the values that broke 32-bit thinking.
        for (value in listOf(0L, 1L, 127L, 300L, 1L shl 31, (1L shl 32) - 1, 1L shl 63, -1L)) {
            assertEquals("round-trip of $value", value, Wire.Reader(Wire.varint(value)).readVarint())
        }
    }

    // --- tags and wire types --------------------------------------------------

    @Test
    fun groupWireTypesAreRejected() {
        // Wire type 3 (start group) and 4 (end group) are not in this protocol;
        // the old code hit `error(...)` — an IllegalStateException thrown from
        // inside the decoder — instead of a parse error.
        for (wireType in listOf(3L, 4L, 6L, 7L)) {
            val tag = Wire.varint((5L shl 3) or wireType)
            val error = runCatching { Wire.Reader(tag).readTag() }.exceptionOrNull()
            assertTrue("wire type $wireType", error is WireFormatException)
        }
    }

    @Test
    fun aZeroFieldNumberIsRejected() {
        val error = runCatching { Wire.Reader(byteArrayOf(0x00)).readTag() }.exceptionOrNull()
        assertTrue(error is WireFormatException)
    }

    @Test
    fun skippingFixedWidthsMovesTheCursorExactly() {
        // field 1 (fixed64), field 2 (fixed32), field 3 (varint)
        val bytes =
            byteArrayOf(0x09) + ByteArray(8) { 0x11 } + byteArrayOf(0x15) + ByteArray(4) { 0x22 } +
                byteArrayOf(0x18) + byteArrayOf(0x2A)
        val reader = Wire.Reader(bytes)
        var seen = 0
        while (reader.hasNext()) {
            val (field, wire) = reader.readTag()
            reader.skip(wire)
            seen++
            assertEquals(seen, field)
        }
        assertEquals(3, seen)
        assertEquals(bytes.size, reader.position)
    }

    @Test
    fun aFixedFieldPastTheEndIsRejected() {
        val bytes = byteArrayOf(0x09, 0x11, 0x11) // claims 8 bytes, has 2
        val reader = Wire.Reader(bytes)
        reader.readTag()
        assertTrue(runCatching { reader.skip(1L) }.exceptionOrNull() is WireFormatException)
    }

    // --- frames --------------------------------------------------------------

    @Test
    fun aZeroSizedFrameIsMalformed() {
        val read = Wire.readFrame(ByteArrayInputStream(byteArrayOf(0, 0, 0, 0)))
        assertTrue(read is FrameRead.Malformed)
        assertTrue((read as FrameRead.Malformed).reason.contains("0 bytes"))
    }

    @Test
    fun anOversizedFrameIsRejectedBeforeItIsAllocated() {
        val size = Wire.MAX_FRAME_BYTES + 1
        val prefix = byteArrayOf(
            (size ushr 24).toByte(), (size ushr 16).toByte(), (size ushr 8).toByte(), size.toByte(),
        )
        val read = Wire.readFrame(ByteArrayInputStream(prefix + ByteArray(16)))
        assertTrue(read is FrameRead.Malformed)
        assertTrue((read as FrameRead.Malformed).reason.contains("over the"))
    }

    @Test
    fun aShortReaderStillProducesAWholeFrame() {
        // A stream that hands over one byte at a time (a slow socket, or a
        // TLS record split) must not be mistaken for a truncated frame.
        val frame = Wire.frame(byteArrayOf(0x0A, 0x01, 0x68))
        val read = Wire.readFrame(DribblingStream(frame))
        assertTrue(read is FrameRead.Frame)
        assertEquals(3, (read as FrameRead.Frame).payload.size)
    }

    @Test
    fun eofBeforeAnyPrefixByteIsACloseNotAnError() {
        val read = Wire.readFrame(ByteArrayInputStream(ByteArray(0)))
        assertEquals(FrameRead.Closed, read)
    }

    @Test
    fun eofMidPrefixIsMalformed() {
        val read = Wire.readFrame(ByteArrayInputStream(byteArrayOf(0, 0)))
        assertTrue(read is FrameRead.Malformed)
    }

    @Test
    fun eofMidPayloadIsMalformed() {
        val frame = Wire.frame(ByteArray(9))
        val cut = frame.copyOfRange(0, frame.size - 4)
        val read = Wire.readFrame(ByteArrayInputStream(cut))
        assertTrue(read is FrameRead.Malformed)
        assertTrue((read as FrameRead.Malformed).reason.contains("of 9"))
    }

    // --- uint32 codes and pongs ---------------------------------------------

    @Test
    fun anErrorInfoCodeAboveIntMaxStaysPositive() {
        // proto3 declares ErrorInfo.code as uint32; `toInt()` turned anything
        // above 2^31-1 into a negative number the host never sent.
        val body = Wire.varintField(1, 0xFFFFFFFFL) + Wire.string(2, "gone")
        val parsed = Wire.parseReply(Wire.envelope(Kind.RESPONSE, 1, 0, EnvelopeField.ERROR, body))
        assertTrue(parsed is Incoming.Error)
        assertEquals(0xFFFFFFFFL, (parsed as Incoming.Error).code)
        assertNotEquals(-1L, parsed.code)
    }

    @Test
    fun aPongCarriesItsNonce() {
        val body = Wire.varintField(1, 77)
        val parsed = Wire.parseReply(Wire.envelope(Kind.RESPONSE, 77, 0, EnvelopeField.PONG, body))
        assertTrue("Pong must be a first-class reply", parsed is Incoming.Pong)
        assertEquals(77L, (parsed as Incoming.Pong).nonce)
    }

    @Test
    fun anUndecodableEnvelopeIsAnErrorNotACrash() {
        // field 15 (PairResult) with a body that lies about its length.
        val payload = byteArrayOf((15 shl 3 or 2).toByte(), 0x7F) + ByteArray(3)
        val parsed = Wire.parseReply(payload)
        assertTrue(parsed is Incoming.Error)
        assertEquals(Wire.MALFORMED_CODE, (parsed as Incoming.Error).code)
    }

    // --- helpers -------------------------------------------------------------

    /** An InputStream that returns one byte per read. */
    private class DribblingStream(private val bytes: ByteArray) : InputStream() {
        private var index = 0
        override fun read(): Int = if (index < bytes.size) bytes[index++].toInt() and 0xFF else -1

        override fun read(b: ByteArray, off: Int, len: Int): Int {
            if (index >= bytes.size) return -1
            b[off] = bytes[index++]
            return 1
        }
    }
}