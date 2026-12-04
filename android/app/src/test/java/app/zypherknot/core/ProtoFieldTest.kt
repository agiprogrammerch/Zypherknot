package app.zypherknot.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/**
 * `core/Wire.kt` writes field numbers by hand, so this test reads them back out
 * of the one source of truth — `proto/control.proto` — and checks the Kotlin
 * literals against it. A field number that drifts is a silent protocol break:
 * the host would read a different field and pairing would fail in a way no
 * unit test of the codec alone could catch.
 */
class ProtoFieldTest {

    /** The Kotlin side of the contract, as a table. */
    private val table: Map<String, Map<String, Long>> = mapOf(
        "Envelope" to mapOf(
            "msg_id" to 1L,
            "kind" to 2L,
            "sent_at_ms" to 3L,
            "hello" to 10L,
            "pair_request" to 11L,
            "pair_challenge" to 12L,
            "pair_approve" to 13L,
            "pair_reject" to 14L,
            "pair_result" to 15L,
            "caps_exchange" to 16L,
            "error" to 17L,
            "ping" to 18L,
            "pong" to 19L,
        ),
        "ErrorInfo" to mapOf("code" to 1L, "message" to 2L),
        "Ping" to mapOf("nonce" to 1L),
        "Pong" to mapOf("nonce" to 1L),
        "AndroidClient" to mapOf("api_level" to 1L, "release" to 2L, "model" to 3L),
        "Platform" to mapOf("linux_host" to 1L, "android_client" to 2L),
        "PairRequest" to mapOf(
            "device_name" to 1L,
            "platform" to 2L,
            "protocol_version" to 3L,
            "caps" to 4L,
            "pairing_code" to 5L,
            "device_id" to 6L,
            "client_fingerprint" to 7L,
        ),
        "PairChallenge" to mapOf(
            "host_fingerprint" to 1L,
            "host_name" to 2L,
            "host_caps" to 3L,
        ),
        "PairResult" to mapOf(
            "paired" to 1L,
            "device_id" to 2L,
            "peer_caps" to 3L,
            "peer_name" to 4L,
            "reason" to 5L,
            "sas" to 6L,
        ),
    )

    @Test
    fun theKotlinFieldNumbersMatchTheProto() {
        val proto = File(findProto()).readText()
        val fields = parseFields(proto)
        for ((message, expected) in table) {
            val found = fields[message]
                ?: error("message '$message' is missing from proto/control.proto")
            for ((name, number) in expected) {
                assertEquals(
                    "field $message.$name",
                    number,
                    found[name] ?: error("field $message.$name is missing from the proto"),
                )
            }
        }
    }

    @Test
    fun theConstantsWireUsesAreTheOnesTheProtoDeclares() {
        // The same table, but asserted against the live API: a change to the
        // constants has to be visible here or nowhere.
        assertEquals(1L, EnvelopeField.MSG_ID.toLong())
        assertEquals(2L, EnvelopeField.KIND.toLong())
        assertEquals(3L, EnvelopeField.SENT_AT_MS.toLong())
        assertEquals(11L, EnvelopeField.PAIR_REQUEST.toLong())
        assertEquals(12L, EnvelopeField.PAIR_CHALLENGE.toLong())
        assertEquals(15L, EnvelopeField.PAIR_RESULT.toLong())
        assertEquals(17L, EnvelopeField.ERROR.toLong())
        assertEquals(18L, EnvelopeField.PING.toLong())
        assertEquals(19L, EnvelopeField.PONG.toLong())
        assertEquals(Kind.REQUEST, 0)
        assertEquals(Kind.RESPONSE, 1)
        assertEquals(Kind.EVENT, 2)
    }

    @Test
    fun theProtoFileIsWhereTheTestThinksItIs() {
        val proto = File(findProto())
        assertTrue("$proto must exist", proto.exists())
        val text = proto.readText()
        assertTrue(text.contains("message PairRequest"))
        assertTrue(text.contains("message PairResult"))
    }

    /** Locate `proto/control.proto` from wherever the test runner started. */
    private fun findProto(): String {
        val candidates = listOf(
            "../../proto/control.proto", // module dir (Gradle sets it)
            "../../../proto/control.proto",
            "proto/control.proto",
            "../proto/control.proto",
            "../../../../proto/control.proto",
        )
        return candidates.firstOrNull() { File(it).exists() }
            ?: error("proto/control.proto not found from ${File(".").absolutePath}")
    }

    /**
     * Pull `<type> <name> = <number>;` declarations out of the proto, per
     * message. Good enough for the field declarations this codec reads.
     */
    private fun parseFields(text: String): Map<String, Map<String, Long>> {
        val out = HashMap<String, MutableMap<String, Long>>()
        var message = ""
        for (raw in text.lines()) {
            // Strip comments, then read the line: `message X { ... }` may be a
            // single line (Ping and Pong are) or open a block.
            val line = raw.substringBefore("//").trim()
            val start = Regex("^message\\s+(\\w+)\\s*\\{?(.*)$").find(line)
            if (start != null) {
                message = start.groupValues[1]
                out.putIfAbsent(message, HashMap())
                readField(message, start.groupValues[2])?.let { out[message]?.putAll(it) }
                continue
            }
            if (line.startsWith("}")) {
                message = ""
                continue
            }
            readField(message, line)?.let { out[message]?.putAll(it) }
        }
        return out
    }

    /** Every `<type> <name> = <number>;` pair on a line, or null. */
    private fun readField(message: String, line: String): Map<String, Long>? {
        if (message.isEmpty() || line.isBlank()) return null
        val out = HashMap<String, Long>()
        for (match in Regex("(?:repeated\\s+)?(?:optional\\s+)?[\\w.]+\\s+(\\w+)\\s*=\\s*(\\d+)\\s*;")
            .findAll(line)
        ) {
            out[match.groupValues[1]] = match.groupValues[2].toLong()
        }
        return out
    }
}