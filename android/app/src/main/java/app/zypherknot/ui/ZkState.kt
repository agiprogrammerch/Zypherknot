package app.zypherknot.ui

/**
 * Pure UI state for the Zypherknot client.
 *
 * Everything here is side-effect free so the JVM unit tests can pin the
 * formatting (the Compose layer only paints it). The one rule: a state value
 * must describe a link that actually exists on the wire, so the UI can never
 * claim a capability the control client has not got.
 *
 * Deliberately free of Android *and* `core/` imports: this file is part of the
 * small pure set the JVM unit tests compile on their own (see
 * `fix_tests6.sh`), so anything it needs must either live here or in
 * `pairing/`, which that set also compiles.
 */

/** The control-plane port a link that never carried one is assumed to use. */
const val DEFAULT_CONTROL_PORT: Int = 47891

/** The five destinations, in sidebar order (mirrors the GNOME client's rail). */
enum class ZkPage(val label: String, val glyph: String) {
    Devices("Devices", "🖥️"),
    Media("Media", "🔊"),
    Clipboard("Clipboard", "📋"),
    Files("Files", "📁"),
    Notifications("Notifications", "🔔"),
    ;

    companion object {
        /**
         * Page by name. A deep link can ask for one: a `zypherknot://pair?...`
         * link opens Devices, and a second host (`zypherknot://ui/<name>`) is
         * handled by MainActivity through this.
         */
        fun named(name: String?): ZkPage =
            entries.firstOrNull { it.name.equals(name?.trim(), ignoreCase = true) } ?: Devices
    }
}

/** Local device facts, as shown on the dashboard. */
data class LocalDevice(
    val model: String,
    val androidVersion: String,
    val protocol: String,
)

/** Build the local-device facts (pure: the caller passes the platform values). */
fun localDevice(
    manufacturer: String,
    model: String,
    release: String,
    sdkInt: Int,
    protocolVersion: Int,
): LocalDevice = LocalDevice(
    model = "$manufacturer $model".trim(),
    androidVersion = "Android $release (API $sdkInt)",
    protocol = "v$protocolVersion",
)

/**
 * Why a link dropped.
 *
 * The raw exception text never reaches the user (it reads like
 * "failed connect to /192.168.31.237 (port 47891) after 8000ms" next to advice
 * about Wi-Fi, which is worse than useless): this is the classification the
 * control client publishes, and the UI maps it to one honest sentence. The
 * classifier itself lives in `core/ControlPolicy.kt`.
 */
enum class LinkFailure {
    /** Nothing answered on that address at all. */
    UNREACHABLE,

    /** The address answered and refused the connection. */
    REFUSED,

    /** The peer was too slow, or stopped answering mid-conversation. */
    TIMEOUT,

    /** The certificate fingerprint did not match the QR: a different host. */
    TLS_PIN,

    /** TLS failed, but the fingerprint was not the reason. */
    TLS_HANDSHAKE,

    /** The peer closed the stream. */
    HOST_CLOSED,

    /** The peer answered with an ErrorInfo refusal. */
    HOST_REFUSED,

    /**
     * The host's approval window (`crates/daemon/src/pairing_manager.rs`,
     * `offer_ttl` = 120 s) ran out before a human approved.
     */
    APPROVAL_TIMEOUT,

    /** The peer sent bytes that are not protobuf. */
    MALFORMED,

    /** We closed the link ourselves (rotation, "disconnect"). */
    STOPPED,

    /** Anything else. */
    UNKNOWN,
}

/**
 * How the link to a host is doing. The control client talks the real protocol
 * (`core/ControlClient`), so every state here is a state the wire can be in.
 */
enum class LinkState {
    IDLE,
    CONNECTING,
    AWAITING_APPROVAL,
    CONNECTED,
    FAILED,
}

/**
 * Host connection state, as the dashboard shows it.
 *
 * [detail] carries the short line the control client produced ("contacting
 * studio:47891", "paired · Pixel"); [failure] is the typed reason a link
 * dropped, which the UI turns into one honest sentence instead of pasting the
 * raw socket exception next to generic advice.
 */
data class HostLink(
    val connected: Boolean = false,
    val host: String? = null,
    val state: LinkState = LinkState.IDLE,
    val detail: String = "",
    val sas: String? = null,
    /** TCP port we actually dialled (the link's, not the product default). */
    val port: Int = DEFAULT_CONTROL_PORT,
    /** Why the link dropped, when it did. */
    val failure: LinkFailure? = null,
    /** When pairing succeeded, epoch millis (0 = not paired). */
    val pairedAtMs: Long = 0,
    /** Bytes written to / read from the host on this link. */
    val bytesOut: Long = 0,
    val bytesIn: Long = 0,
) {
    /** Status line for the dashboard card. */
    val statusLabel: String
        get() = when {
            connected && host != null -> "Connected to $host"
            state == LinkState.AWAITING_APPROVAL -> "Waiting for approval"
            state == LinkState.CONNECTING -> "Connecting…"
            state == LinkState.FAILED -> "Not connected"
            else -> "No host connected"
        }

    /** Short badge text. */
    val badge: String
        get() = when {
            connected -> "online"
            state == LinkState.CONNECTING -> "connecting"
            state == LinkState.AWAITING_APPROVAL -> "waiting"
            state == LinkState.FAILED -> "offline"
            else -> "offline"
        }

    /** True while a connection attempt is worth waiting on. */
    val busy: Boolean
        get() = state == LinkState.CONNECTING || state == LinkState.AWAITING_APPROVAL

    /** Follow-up line: the SAS when paired, otherwise whatever the wire said. */
    val followUp: String
        get() = if (connected && sas != null) "SAS $sas — compare it with the PC" else detail

    /** True once a link has ever been established in this session. */
    val wasPaired: Boolean
        get() = pairedAtMs > 0 || connected

    /**
     * The facts an "unreachable host" hint has to name.
     *
     * Kept as data rather than as a sentence: the values are what the JVM tests
     * pin (especially [port] — the port this link actually used, not the
     * product default, which is what made the old firewall advice wrong), and
     * the wording is the caller's to own.
     */
    fun unreachableFacts(): UnreachableFacts = UnreachableFacts(
        host = host,
        port = port,
    )
}

/** What the "could not reach the PC" advice must name. */
data class UnreachableFacts(val host: String?, val port: Int)

/**
 * The line the dashboard shows while a link is up: transfer volumes and how
 * long the pairing has held. Pure numbers in, honest line out.
 */
fun linkStatsLabel(link: HostLink, nowMs: Long): String =
    if (!link.wasPaired) {
        ""
    } else {
        "${humanBytes(link.bytesOut)} sent · ${humanBytes(link.bytesIn)} received" +
            " · paired ${relativeAge(link.pairedAtMs, nowMs)}"
    }

/** Human byte count ("1.4 MB"), matching crates/ui/src/state.rs. */
fun humanBytes(bytes: Long): String {
    if (bytes < 1024) return "$bytes B"
    val units = listOf("KB", "MB", "GB", "TB")
    var value = bytes.toDouble() / 1024.0
    var unit = 0
    while (value >= 1024.0 && unit < units.size - 1) {
        value /= 1024.0
        unit++
    }
    // Explicit locale: the GNOME client always shows a dot, whatever the
    // device's region says (a comma there would break copy-paste of sizes).
    return String.format(java.util.Locale.US, "%.1f %s", value, units[unit])
}

/** Relative age ("2m ago") for an epoch-millis timestamp, or "unknown". */
fun relativeAge(timestampMs: Long, nowMs: Long): String {
    if (timestampMs <= 0 || nowMs < timestampMs) return "unknown"
    val seconds = (nowMs - timestampMs) / 1000
    return when (seconds) {
        in 0..59 -> "just now"
        in 60..3599 -> "${seconds / 60}m ago"
        in 3600..86399 -> "${seconds / 3600}h ago"
        else -> "${seconds / 86400}d ago"
    }
}

/** What the UI must say about the pairing field the user just typed or scanned. */
sealed interface PairingNotice {
    /** A link we can act on, with a human summary of it. */
    data class Ready(val summary: String) : PairingNotice

    /** A link the parser rejected. */
    data class Rejected(val error: app.zypherknot.pairing.LinkError) : PairingNotice

    /** Nothing to act on yet. */
    data object Empty : PairingNotice
}

/**
 * Decide what to say about a pasted or scanned link.
 *
 * The decision (not the wording) is what is unit-testable, so it lives here:
 * the caller turns the result into the sentence the user reads.
 */
fun pairingNotice(uri: String): PairingNotice {
    val trimmed = uri.trim()
    if (trimmed.isEmpty()) return PairingNotice.Empty
    return when (val parsed = app.zypherknot.pairing.PairingLinkParser.parse(trimmed)) {
        is app.zypherknot.pairing.LinkParseResult.Success ->
            PairingNotice.Ready(parsed.link.describe())

        is app.zypherknot.pairing.LinkParseResult.Failure ->
            PairingNotice.Rejected(parsed.error)
    }
}