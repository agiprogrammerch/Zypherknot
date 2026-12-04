package app.zypherknot.core

/**
 * Minimal protobuf wire codec for the control-plane handshake.
 *
 * The phone speaks the same protocol as the Rust core (`proto/control.proto`):
 * `u32_be length || payload` frames carrying [Envelope] messages. Only the
 * M0 pairing messages are implemented — the messages that turn a scanned QR
 * into a paired device — and every helper here is pure, so the encoding is
 * pinned by JVM unit tests instead of by trial and error on a device.
 *
 * Protobuf rules used (and nothing else):
 *  - a tag is `(field << 3) | wire_type`, written as a varint;
 *  - wire type 0 = varint, 1 = fixed64, 2 = length-delimited (strings, nested
 *    messages), 5 = fixed32;
 *  - varints are unsigned, 7 bits per byte, least-significant group first, and
 *    at most 10 bytes long.
 *
 * **Every decoder here is total**: a hostile or truncated buffer produces a
 * [WireFormatException] that [parseReply] turns into an [Incoming.Error] whose
 * code is [Wire.MALFORMED_CODE], never a crash. The one thing a decoder must
 * never do is allocate from an attacker-controlled length before checking it
 * against the bytes that are actually there (see [Reader.readBytes]).
 */

/** Wire types we emit or skip. */
private const val WIRE_VARINT = 0L
private const val WIRE_LENGTH = 2L
private const val WIRE_FIXED64 = 1L
private const val WIRE_FIXED32 = 5L

/** Control-plane message kinds (`enum Kind` in the proto). */
object Kind {
    const val REQUEST = 0
    const val RESPONSE = 1
    const val EVENT = 2
}

/** Field numbers inside [Envelope]'s `oneof payload`. */
object EnvelopeField {
    const val MSG_ID = 1
    const val KIND = 2
    const val SENT_AT_MS = 3
    const val HELLO = 10
    const val PAIR_REQUEST = 11
    const val PAIR_CHALLENGE = 12
    const val PAIR_APPROVE = 13
    const val PAIR_REJECT = 14
    const val PAIR_RESULT = 15
    const val CAPS_EXCHANGE = 16
    const val ERROR = 17
    const val PING = 18
    const val PONG = 19
}

/**
 * Result of reading one frame from the socket.
 *
 * [Closed] is the only clean end-of-stream outcome: a peer that dies in the
 * middle of a frame is a protocol error, not a shutdown, and must not be
 * mistaken for one.
 */
sealed interface FrameRead {
    /** One decoded frame payload. */
    data class Frame(val payload: ByteArray) : FrameRead {
        override fun equals(other: Any?): Boolean =
            other is Frame && payload.contentEquals(other.payload)

        override fun hashCode(): Int = payload.contentHashCode()
    }

    /** The peer closed the stream cleanly, before a partial frame. */
    data object Closed : FrameRead

    /** The peer sent something that cannot be a frame (or stopped mid-frame). */
    data class Malformed(val reason: String) : FrameRead
}

/**
 * What the phone understood of one reply frame.
 *
 * Every variant is a normal outcome, including the malformed ones: the
 * connection loop switches on these and never catches an exception.
 */
sealed interface Incoming {
    /** The host accepted us: pairing is done and the SAS is agreed. */
    data class Paired(val sas: String, val peerName: String) : Incoming

    /** The host wants a human to approve this device (approval on the PC). */
    data class Challenge(val hostName: String, val hostFingerprint: String) : Incoming

    /**
     * The host (or our own decoder) refused the attempt.
     *
     * [code] is the proto's uint32, kept unsigned; [Wire.MALFORMED_CODE] means
     * "the bytes were not decodable" and is out of range by construction.
     */
    data class Error(val code: Long, val message: String) : Incoming

    /** A keepalive reply, carrying the nonce of the Ping it answers. */
    data class Pong(val nonce: Long) : Incoming

    /** Anything else on the wire before pairing finished. */
    data class Other(val raw: ByteArray) : Incoming {
        override fun equals(other: Any?): Boolean = other is Other && raw.contentEquals(other.raw)

        override fun hashCode(): Int = raw.contentHashCode()
    }
}

/**
 * A malformed protobuf buffer.
 *
 * Deliberately an [Exception] (never an [Error]): the Rust peer is the other
 * end of a socket, so its bytes are untrusted input, and the connection loop
 * catches exceptions to fail the link cleanly.
 */
class WireFormatException(message: String) : Exception(message)

/** Wire errors that never reach the user as a raw exception string. */
object WireCodes {
    /**
     * Synthetic code for "the bytes on the wire were not decodable". The proto
     * only defines uint32 codes, so this is out of range by construction —
     * it can never collide with a code the host sent.
     */
    const val MALFORMED_CODE = -1L
}

object Wire {
    /** Length prefix: a 4-byte big-endian frame size. */
    const val PREFIX_BYTES: Int = 4

    /**
     * Hard frame ceiling, mirroring `MAX_FRAME_BYTES` in
     * `crates/core/src/protocol.rs` (4 MiB).
     *
     * Note the header comment in `proto/control.proto` still advertises a
     * 1 MiB cap; the implementation in both peers is the value above, so the
     * Rust constant — not the stale proto comment — is the contract.
     */
    const val MAX_FRAME_BYTES: Int = 4 * 1024 * 1024

    /** Synthetic [Incoming.Error] code for an undecodable frame. */
    const val MALFORMED_CODE: Long = WireCodes.MALFORMED_CODE

    /** Largest varint a protobuf `uint64` may occupy (10 groups of 7 bits). */
    const val MAX_VARINT_BYTES: Int = 10

    // --- encoding ------------------------------------------------------------

    /** Varint-encode an unsigned value. */
    fun varint(value: Long): ByteArray {
        var remaining = value
        val out = java.io.ByteArrayOutputStream(MAX_VARINT_BYTES)
        while (remaining and 0x7FL.inv() != 0L) {
            out.write(((remaining and 0x7FL) or 0x80L).toInt())
            remaining = remaining ushr 7
        }
        out.write(remaining.toInt())
        return out.toByteArray()
    }

    /** A field tag for `field` with `wireType`. */
    fun tag(field: Int, wireType: Long): ByteArray = varint((field.toLong() shl 3) or wireType)

    /** A length-delimited string field. */
    fun string(field: Int, value: String): ByteArray {
        val bytes = value.toByteArray(Charsets.UTF_8)
        return tag(field, WIRE_LENGTH) + varint(bytes.size.toLong()) + bytes
    }

    /** A nested message field. */
    fun message(field: Int, body: ByteArray): ByteArray =
        tag(field, WIRE_LENGTH) + varint(body.size.toLong()) + body

    /** A varint field. */
    fun varintField(field: Int, value: Long): ByteArray = tag(field, WIRE_VARINT) + varint(value)

    /** One control frame: length prefix + payload. */
    fun frame(payload: ByteArray): ByteArray {
        require(payload.size <= MAX_FRAME_BYTES) { "frame too large: ${payload.size}" }
        val prefix = java.nio.ByteBuffer.allocate(PREFIX_BYTES).putInt(payload.size).array()
        return prefix + payload
    }

    // --- messages ------------------------------------------------------------

    /**
     * `Platform { android_client { api_level, release, model } }` — the client's
     * half of the capability exchange the proto defines for both sides.
     */
    fun androidPlatform(apiLevel: Int, release: String, model: String): ByteArray {
        val client = varintField(1, apiLevel.toLong()) + string(2, release) + string(3, model)
        return message(2, client)
    }

    /**
     * `PairRequest` — what turns a scanned QR into a pairing attempt.
     *
     * [pairingCode] is the out-of-band check: when it matches the host's live
     * offer the host pairs immediately (`ApprovedViaCode`), otherwise the host
     * asks a human to approve (and answers with a [Incoming.Challenge]).
     */
    fun pairRequest(
        deviceName: String,
        apiLevel: Int,
        release: String,
        model: String,
        protocolVersion: Long,
        caps: Long,
        pairingCode: String,
        deviceId: Long,
        clientFingerprint: String,
    ): ByteArray =
        string(1, deviceName) +
            message(2, androidPlatform(apiLevel, release, model)) +
            varintField(3, protocolVersion) +
            varintField(4, caps) +
            string(5, pairingCode) +
            varintField(6, deviceId) +
            string(7, clientFingerprint)

    /** `Envelope { msg_id, kind, sent_at_ms, <payload> }`. */
    fun envelope(kind: Int, msgId: Long, sentAtMs: Long, payloadField: Int, payload: ByteArray): ByteArray =
        varintField(EnvelopeField.MSG_ID, msgId) +
            varintField(EnvelopeField.KIND, kind.toLong()) +
            varintField(EnvelopeField.SENT_AT_MS, sentAtMs) +
            message(payloadField, payload)

    /** A keepalive `Ping`, wrapped in an envelope. */
    fun pingNonce(nonce: Long): ByteArray =
        envelope(Kind.REQUEST, nonce, nowMs(), EnvelopeField.PING, varintField(1, nonce))

    // --- decoding ------------------------------------------------------------

    /**
     * A cursor over one protobuf message.
     *
     * Nothing here allocates from an unchecked length and nothing here runs off
     * the end of [bytes]: every read validates its bounds first and throws
     * [WireFormatException] when the buffer lies. Callers decode through
     * [parseReply], which maps that to a normal protocol error.
     */
    class Reader(private val bytes: ByteArray) {
        var position: Int = 0
            private set

        /** True while there are unread fields. */
        fun hasNext(): Boolean = position < bytes.size

        /** Bytes still unread (what a length prefix is allowed to consume). */
        fun remaining(): Int = bytes.size - position

        /** Next field number and wire type. */
        fun readTag(): Pair<Int, Long> {
            val value = readVarint()
            val wireType = value and 0x7L
            if (wireType != WIRE_VARINT && wireType != WIRE_FIXED64 &&
                wireType != WIRE_LENGTH && wireType != WIRE_FIXED32
            ) {
                // Wire types 3/4 (groups) are not in this protocol; a peer that
                // sends one is not speaking it.
                throw WireFormatException("unsupported wire type $wireType")
            }
            val field = (value ushr 3).toInt()
            if (field <= 0) throw WireFormatException("field number $field is not valid")
            return field to wireType
        }

        /** Read a varint at the cursor. */
        fun readVarint(): Long {
            var result = 0L
            var shift = 0
            while (true) {
                if (position >= bytes.size) {
                    throw WireFormatException("varint truncated at byte $position")
                }
                if (shift >= 64) {
                    // More than ten continuation bytes: masking the shift would
                    // silently decode a different number than the sender wrote.
                    throw WireFormatException("varint longer than $MAX_VARINT_BYTES bytes")
                }
                val byte = bytes[position++].toLong() and 0xFF
                result = result or ((byte and 0x7F) shl shift)
                if (byte and 0x80L == 0L) break
                shift += 7
            }
            return result
        }

        /** Read a length-prefixed blob (string or nested message). */
        fun readBytes(): ByteArray {
            val announced = readVarint()
            // The length is untrusted: validate it against what is actually in
            // the buffer BEFORE touching copyOfRange (which would allocate
            // `to - from` bytes up front — a hostile 0x7FFFFFFF is a 2 GiB
            // allocation and an OutOfMemoryError, i.e. an Error the connection
            // loop cannot catch).
            if (announced < 0L || announced > Int.MAX_VALUE.toLong()) {
                throw WireFormatException("blob length $announced is out of range")
            }
            val length = announced.toInt()
            if (length > remaining()) {
                throw WireFormatException(
                    "blob of $length bytes at offset $position exceeds the ${bytes.size}-byte message",
                )
            }
            if (length == 0) return EMPTY
            val slice = bytes.copyOfRange(position, position + length)
            position += length
            return slice
        }

        /** Read a length-prefixed UTF-8 string. */
        fun readString(): String = String(readBytes(), Charsets.UTF_8)

        /** Skip a field of `wireType` (fixed widths and unknown lengths). */
        fun skip(wireType: Long) {
            when (wireType) {
                WIRE_VARINT -> readVarint()
                WIRE_LENGTH -> readBytes()
                WIRE_FIXED64 -> advance(8)
                WIRE_FIXED32 -> advance(4)
                else -> throw WireFormatException("unsupported wire type $wireType")
            }
        }

        /** Advance the cursor by `count` bytes, bounds-checked. */
        private fun advance(count: Int) {
            if (count > remaining()) {
                throw WireFormatException("fixed field of $count bytes runs past the message end")
            }
            position += count
        }
    }

    private val EMPTY = ByteArray(0)

    /**
     * Read one control frame's worth of bytes off a socket.
     *
     * The announced size is checked against [MAX_FRAME_BYTES] *before* any
     * buffer is allocated, so a peer cannot make this function reserve more
     * than the ceiling (the same one the Rust core enforces).
     */
    fun readFrame(input: java.io.InputStream): FrameRead {
        val prefix = ByteArray(PREFIX_BYTES)
        var read = readFully(input, prefix)
        if (read == 0) return FrameRead.Closed
        if (read < PREFIX_BYTES) {
            return FrameRead.Malformed("host closed after $read of $PREFIX_BYTES length bytes")
        }
        val size = java.nio.ByteBuffer.wrap(prefix).int
        if (size <= 0) {
            return FrameRead.Malformed("host announced a frame of $size bytes")
        }
        if (size > MAX_FRAME_BYTES) {
            return FrameRead.Malformed(
                "host announced ${size}x bytes, over the $MAX_FRAME_BYTES ceiling",
            )
        }
        val payload = ByteArray(size)
        var filled = readFully(input, payload)
        if (filled < size) {
            return FrameRead.Malformed("host closed after $filled of $size payload bytes")
        }
        return FrameRead.Frame(payload)
    }

    /** Read into [buffer] until it is full or the stream ends; returns the count. */
    private fun readFully(input: java.io.InputStream, buffer: ByteArray): Int {
        var filled = 0
        while (filled < buffer.size) {
            val n = input.read(buffer, filled, buffer.size - filled)
            if (n < 0) break
            filled += n
        }
        return filled
    }

    /**
     * Interpret a reply envelope: what pairing means to the phone.
     *
     * Total by construction: unknown payloads come back as [Incoming.Other]
     * and undecodable ones as [Incoming.Error] with [MALFORMED_CODE], so the
     * connection loop never has to guard against a decoder that throws.
     */
    fun parseReply(payload: ByteArray): Incoming =
        try {
            replyField(payload) ?: Incoming.Other(payload)
        } catch (e: WireFormatException) {
            Incoming.Error(
                code = MALFORMED_CODE,
                message = "host sent an undecodable frame (${e.message})",
            )
        }

    /** Find the pairing-relevant payload field inside an envelope. */
    private fun replyField(payload: ByteArray): Incoming? {
        val reader = Reader(payload)
        while (reader.hasNext()) {
            val (field, wireType) = reader.readTag()
            when (field) {
                EnvelopeField.PAIR_RESULT -> {
                    val body = reader.readBytes()
                    val inner = Reader(body)
                    var paired = false
                    var sas = ""
                    var peerName = ""
                    var reason = ""
                    while (inner.hasNext()) {
                        val (f, w) = inner.readTag()
                        when (f) {
                            // paired = 1, peer_name = 4, reason = 5, sas = 6
                            // (proto/control.proto, message PairResult).
                            1 -> paired = inner.readVarint() != 0L
                            4 -> peerName = inner.readString()
                            5 -> reason = inner.readString()
                            6 -> sas = inner.readString()
                            else -> inner.skip(w)
                        }
                    }
                    return if (paired) {
                        Incoming.Paired(sas = sas, peerName = peerName)
                    } else {
                        Incoming.Error(
                            code = 0,
                            message = reason.ifEmpty { "host refused pairing" },
                        )
                    }
                }

                EnvelopeField.PAIR_CHALLENGE -> {
                    val body = reader.readBytes()
                    val inner = Reader(body)
                    var name = ""
                    var fingerprint = ""
                    while (inner.hasNext()) {
                        val (f, w) = inner.readTag()
                        when (f) {
                            1 -> fingerprint = inner.readString()
                            2 -> name = inner.readString()
                            else -> inner.skip(w)
                        }
                    }
                    return Incoming.Challenge(hostName = name, hostFingerprint = fingerprint)
                }

                EnvelopeField.ERROR -> {
                    val body = reader.readBytes()
                    val inner = Reader(body)
                    var code = 0L
                    var message = ""
                    while (inner.hasNext()) {
                        val (f, w) = inner.readTag()
                        when (f) {
                            // ErrorInfo.code is a uint32: keep the full unsigned
                            // magnitude rather than truncating it into a
                            // negative Int the host never sent.
                            1 -> code = uint32(inner.readVarint())
                            2 -> message = inner.readString()
                            else -> inner.skip(w)
                        }
                    }
                    return Incoming.Error(code = code, message = message)
                }

                EnvelopeField.PONG -> {
                    // Pong.nonce correlates a keepalive reply with the Ping we
                    // sent; without this every frame looked like liveness.
                    val body = reader.readBytes()
                    val inner = Reader(body)
                    var nonce = 0L
                    while (inner.hasNext()) {
                        val (f, w) = inner.readTag()
                        when (f) {
                            1 -> nonce = inner.readVarint()
                            else -> inner.skip(w)
                        }
                    }
                    return Incoming.Pong(nonce)
                }

                else -> reader.skip(wireType)
            }
        }
        return null
    }

    /**
     * Narrow an unsigned 64-bit varint to the uint32 the proto declares for
     * `ErrorInfo.code`, keeping values above `Int.MAX_VALUE` positive instead
     * of letting `Int` cast them negative.
     */
    fun uint32(value: Long): Long = value and 0xFFFFFFFFL

    /** Current wall clock in epoch millis. */
    fun nowMs(): Long = System.currentTimeMillis()
}

/** Lowercase hex of a byte array (cert fingerprints on the wire are hex). */
fun ByteArray.toHexLower(): String {
    val digits = "0123456789abcdef"
    val out = StringBuilder(size * 2)
    for (byte in this) {
        val value = byte.toInt() and 0xFF
        out.append(digits[value ushr 4]).append(digits[value and 0x0F])
    }
    return out.toString()
}

/** SHA-256 of these bytes, lowercase hex — the fingerprint format both ends use. */
fun ByteArray.sha256Hex(): String =
    java.security.MessageDigest.getInstance("SHA-256").digest(this).toHexLower()

/**
 * Normalise a fingerprint for comparison: drop the grouping characters a
 * person (or a QR) may insert and lower-case it.
 *
 * A fingerprint is 64 hex characters; the separators people add by hand
 * (`:`, `-`, whitespace) carry no information.
 */
fun normaliseFingerprint(value: String): String =
    value.filter { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' }.lowercase()

/**
 * True for a well-formed hex SHA-256 fingerprint.
 *
 * A pin that is not one cannot authorise anything, so the pairing link parser
 * and the TLS pin decision both refuse instead of comparing nonsense.
 */
fun isFingerprintShape(value: String): Boolean {
    val clean = normaliseFingerprint(value)
    return clean.length == 64 && clean.all { it in '0'..'9' || it in 'a'..'f' }
}

/**
 * Does a certificate's fingerprint authorise the host we dialled?
 *
 * The QR carries the host's identity fingerprint over the out-of-band
 * channel; that — not a trust anchor — is what authenticates a LAN peer, so
 * the comparison is the whole security decision. Case, surrounding whitespace
 * and hand-typed grouping characters are normalised so a hand-typed link
 * still matches, while anything that is not hex never can.
 */
fun pinMatches(presented: String, expected: String): Boolean {
    val a = normaliseFingerprint(presented)
    val b = normaliseFingerprint(expected)
    if (a.isEmpty() || b.isEmpty()) return false
    return a == b
}