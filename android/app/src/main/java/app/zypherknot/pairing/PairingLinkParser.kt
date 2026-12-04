package app.zypherknot.pairing

/**
 * Parsed `zypherknot://pair?h=<host>&p=<port>&fp=<fingerprint>&c=<code>` link.
 *
 * Mirrors core::discovery::PairingLink (RFC-3986 unreserved set, lowercase
 * fingerprints). Hand-rolled so it is unit-testable on the JVM without Robolectric.
 */
data class PairingLink(
    val host: String,
    val port: Int,
    val fingerprint: String,
    val code: String,
) {
    /** Human-readable summary for the UI. */
    fun describe(): String = "$host:$port · code $code · ${fingerprint.take(12)}…"
}

/** Parse failure kinds (stable for UI copy). */
enum class LinkError {
    BAD_SCHEME,
    BAD_ACTION,
    MISSING_FIELD,
    BAD_ESCAPE,
    BAD_PORT,
    /**
     * The host fingerprint is not a 64-character hex SHA-256: the pin the TLS
     * handshake is supposed to compare against does not exist, so the link
     * cannot authenticate anything.
     */
    BAD_FINGERPRINT,
}

/** Parse result: either a [PairingLink] or a [LinkError]. */
sealed interface LinkParseResult {
    data class Success(val link: PairingLink) : LinkParseResult
    data class Failure(val error: LinkError) : LinkParseResult
}

/**
 * Parser for pairing links. Pure functions: no Android APIs touched, so JVM
 * unit tests cover the same logic the UI and the deep-link intent run.
 */
object PairingLinkParser {

    private const val SCHEME = "zypherknot://"
    private const val ACTION = "pair"

    fun parse(uri: String): LinkParseResult {
        if (!uri.startsWith(SCHEME)) return LinkParseResult.Failure(LinkError.BAD_SCHEME)
        val rest = uri.removePrefix(SCHEME)
        val qIndex = rest.indexOf('?')
        if (qIndex < 0) return LinkParseResult.Failure(LinkError.BAD_ACTION)
        val action = rest.substring(0, qIndex)
        if (action != ACTION) return LinkParseResult.Failure(LinkError.BAD_ACTION)

        val fields = HashMap<String, String>()
        for (part in rest.substring(qIndex + 1).split('&')) {
            if (part.isEmpty()) continue
            val eq = part.indexOf('=')
            if (eq < 0) {
                fields[part] = ""
            } else {
                fields[part.substring(0, eq)] = part.substring(eq + 1)
            }
        }

        // Required fields: absence is MISSING_FIELD, malformed escapes BAD_ESCAPE.
        val host = required(fields, "h") ?: return LinkParseResult.Failure(LinkError.MISSING_FIELD)
        val fp = required(fields, "fp") ?: return LinkParseResult.Failure(LinkError.MISSING_FIELD)
        val code = required(fields, "c") ?: return LinkParseResult.Failure(LinkError.MISSING_FIELD)
        val decodedHost = decode(host) ?: return LinkParseResult.Failure(LinkError.BAD_ESCAPE)
        val decodedFp = decode(fp) ?: return LinkParseResult.Failure(LinkError.BAD_ESCAPE)
        val decodedCode = decode(code) ?: return LinkParseResult.Failure(LinkError.BAD_ESCAPE)

        val portRaw = fields["p"]
        if (portRaw == null || portRaw.isEmpty()) {
            return LinkParseResult.Failure(LinkError.MISSING_FIELD)
        }
        val port = portRaw.toIntOrNull() ?: return LinkParseResult.Failure(LinkError.BAD_PORT)
        if (port !in 1..65535) return LinkParseResult.Failure(LinkError.BAD_PORT)

        // The fingerprint is the whole authentication of a LAN peer: a value
        // that is not 64 hex characters cannot pin a certificate, so the link
        // is rejected here rather than failing halfway through the handshake.
        val fingerprint = decodedFp.lowercase()
        if (!app.zypherknot.core.isFingerprintShape(fingerprint)) {
            return LinkParseResult.Failure(LinkError.BAD_FINGERPRINT)
        }

        return LinkParseResult.Success(
            PairingLink(
                host = decodedHost,
                port = port,
                fingerprint = fingerprint,
                code = decodedCode,
            )
        )
    }

    /** Non-empty value for a required key, or null when absent/empty. */
    private fun required(fields: Map<String, String>, key: String): String? {
        val v = fields[key] ?: return null
        return v.ifEmpty { null }
    }

    /** Percent-decode; null when the escapes are malformed. */
    private fun decode(raw: String?): String? {
        if (raw == null) return null
        if (raw.isEmpty()) return ""
        val bytes = ByteArray(raw.length)
        var out = 0
        var i = 0
        while (i < raw.length) {
            val c = raw[i]
            if (c == '%') {
                if (i + 2 >= raw.length) return null
                val hi = Character.digit(raw[i + 1], 16)
                val lo = Character.digit(raw[i + 2], 16)
                if (hi < 0 || lo < 0) return null
                bytes[out++] = ((hi shl 4) + lo).toByte()
                i += 3
            } else {
                bytes[out++] = c.code.toByte()
                i++
            }
        }
        return String(bytes, 0, out, Charsets.UTF_8)
    }
}