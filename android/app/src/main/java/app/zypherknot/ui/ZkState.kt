package app.zypherknot.ui

/**
 * Pure UI state for the Zypherknot client.
 *
 * Everything here is side-effect free so the JVM unit tests can pin the
 * formatting (the Compose layer only paints it).
 */

/** The five destinations, in sidebar order (mirrors the GNOME client's rail). */
enum class ZkPage(val label: String, val glyph: String) {
    Devices("Devices", "🖥️"),
    Media("Media", "🔊"),
    Clipboard("Clipboard", "📋"),
    Files("Files", "📁"),
    Notifications("Notifications", "🔔"),
    ;

    companion object {
        /** Page by name (a deep link can ask for one: zypherknot://ui/media). */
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
 * [detail] carries the human line ("approve on Dr-Doom", the refusal reason);
 * [sas] is the agreed short authentication string, shown so the user can
 * compare it with the host's UI.
 */
data class HostLink(
    val connected: Boolean = false,
    val host: String? = null,
    val state: LinkState = LinkState.IDLE,
    val detail: String = "",
    val sas: String? = null,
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

    /** What to check when the wire never answered, in plain words. */
    fun unreachableHint(): String = buildString {
        append("Could not reach $host. Check: ")
        append("the PC is awake and the Zypherknot app shows a pairing code; ")
        append("the phone is on the same Wi-Fi; ")
        append("and that the PC's address is still ${host ?: "the one in the link"} — ")
        append("a PC with two networks (Wi-Fi + Ethernet) is reachable on only one of them; ")
        append("or the PC's firewall — it must allow 47891/tcp (see 'sudo ufw allow zypherknot').")
    }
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

/** One clipboard-history row. */
data class ClipRow(val revision: Int, val kind: String, val age: String)

/** One transfer row (both directions). */
data class TransferRow(
    val id: String,
    val name: String,
    val size: Long,
    val percent: Int,
    val direction: String,
)