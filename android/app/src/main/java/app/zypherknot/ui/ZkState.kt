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
 * Host connection state. The control client lands with M1, so this stays
 * honest: nothing here claims a link that does not exist yet.
 */
data class HostLink(
    val connected: Boolean = false,
    val host: String? = null,
) {
    /** Status line for the dashboard card. */
    val statusLabel: String
        get() = if (connected && host != null) "Connected to $host" else "No host connected"

    /** Short badge text. */
    val badge: String
        get() = if (connected) "online" else "offline"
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