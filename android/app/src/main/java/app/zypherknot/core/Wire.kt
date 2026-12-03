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
 *  - wire type 0 = varint, 2 = length-delimited (strings, nested messages);
 *  - varints are unsigned, 7 bits per byte, least-significant group first.
 */

/** Wire types we emit or skip. */
private const val WIRE_VARINT = 0L
private const val WIRE_LENGTH = 2L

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
    const val PAIR_REQUEST = 11
    const val PAIR_CHALLENGE = 12
    const val PAIR_RESULT = 15
    const val ERROR = 17
    const val PING = 18
    const val PONG = 19
}

/** Result of reading one frame from the socket. */
sealed interface Incoming {
    /** The host accepted us: pairing is done and the SAS is agreed. */
    data class Paired(val sas: String, val peerName: String) : Incoming

    /** The host wants a human to approve this device (approval on the PC). */
    data class Challenge(val hostName: String, val hostFingerprint: String) : Incoming

    /** The host answered with a protocol error. */
    data class Error(val code: Int, val message: String) : Incoming

    /** Anything else on the wire before pairing finished. */
    data class Other(val raw: ByteArray) : Incoming
}

object Wire {
    /** Length prefix: a 4-byte big-endian frame size. */
    const val PREFIX_BYTES: Int = 4

    /** Hard frame ceiling, mirroring `MAX_FRAME_BYTES` in the Rust core. */
    const val MAX_FRAME_BYTES: Int = 4 * 1024 * 1024

    // --- encoding ------------------------------------------------------------

    /** Varint-encode an unsigned value. */
    fun varint(value: Long): ByteArray {
        var remaining = value
        val out = java.io.ByteArrayOutputStream(10)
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

    /** A cursor over one protobuf message. */
    class Reader(private val bytes: ByteArray) {
        var position: Int = 0
            private set

        /** True while there are unread fields. */
        fun hasNext(): Boolean = position < bytes.size

        /** Next field number and wire type. */
        fun readTag(): Pair<Int, Long> {
            val value = readVarint()
            return ((value ushr 3).toInt()) to (value and 0x7L)
        }

        /** Read a varint at the cursor. */
        fun readVarint(): Long {
            var result = 0L
            var shift = 0
            while (true) {
                val byte = bytes[position++].toLong() and 0xFF
                result = result or ((byte and 0x7F) shl shift)
                if (byte and 0x80L == 0L) break
                shift += 7
            }
            return result
        }

        /** Read a length-prefixed blob (string or nested message). */
        fun readBytes(): ByteArray {
            val length = readVarint().toInt()
            val slice = bytes.copyOfRange(position, position + length)
            position += length
            return slice
        }

        /** Read a length-prefixed UTF-8 string. */
        fun readString(): String = String(readBytes(), Charsets.UTF_8)

        /** Skip a field of `wireType` (groups and fixed widths are unknown here). */
        fun skip(wireType: Long) {
            when (wireType) {
                WIRE_VARINT -> readVarint()
                WIRE_LENGTH -> readBytes()
                1L -> position += 8
                5L -> position += 4
                else -> error("unsupported wire type $wireType")
            }
        }
    }

    /**
     * Read one control frame's worth of bytes off a socket.
     *
     * Returns the payload, or `null` when the stream ended. Rejects an
     * oversized frame before allocating for it (the same ceiling the Rust
     * core enforces).
     */
    fun readFrame(input: java.io.InputStream): ByteArray? {
        val prefix = ByteArray(PREFIX_BYTES)
        var read = 0
        while (read < PREFIX_BYTES) {
            val n = input.read(prefix, read, PREFIX_BYTES - read)
            if (n < 0) return null
            read += n
        }
        val size = java.nio.ByteBuffer.wrap(prefix).int
        require(size in 1..MAX_FRAME_BYTES) { "host announced an impossible frame: $size" }
        val payload = ByteArray(size)
        var filled = 0
        while (filled < size) {
            val n = input.read(payload, filled, size - filled)
            if (n < 0) return null
            filled += n
        }
        return payload
    }

    /**
     * Interpret a reply envelope: what pairing means to the phone.
     *
     * Unknown payloads are returned as [Incoming.Other] so the caller can
     * keep reading instead of crashing on a message it does not know.
     */
    fun parseReply(payload: ByteArray): Incoming = when (val field = replyField(payload)) {
        is Incoming -> field
        else -> Incoming.Other(payload)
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
                    var code = 0
                    var message = ""
                    while (inner.hasNext()) {
                        val (f, w) = inner.readTag()
                        when (f) {
                            1 -> code = inner.readVarint().toInt()
                            2 -> message = inner.readString()
                            else -> inner.skip(w)
                        }
                    }
                    return Incoming.Error(code = code, message = message)
                }

                else -> reader.skip(wireType)
            }
        }
        return null
    }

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
 * Does a certificate's fingerprint authorise the host we dialled?
 *
 * The QR carries the host's identity fingerprint over the out-of-band
 * channel; that — not a trust anchor — is what authenticates a LAN peer, so
 * the comparison is the whole security decision. Case and stray whitespace
 * are normalised so a hand-typed link still matches.
 */
fun pinMatches(presented: String, expected: String): Boolean =
    presented.trim().lowercase() == expected.trim().lowercase()
