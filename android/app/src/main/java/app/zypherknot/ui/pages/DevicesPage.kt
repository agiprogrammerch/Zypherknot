package app.zypherknot.ui.pages

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.zypherknot.ui.HostLink
import app.zypherknot.ui.LinkFailure
import app.zypherknot.ui.LinkState
import app.zypherknot.ui.LocalDevice
import app.zypherknot.ui.ZkBadge
import app.zypherknot.ui.ZkCard
import app.zypherknot.ui.ZkInfoRow
import app.zypherknot.ui.ZkMuted
import app.zypherknot.ui.ZkPrimaryButton
import app.zypherknot.ui.ZkSecondaryButton
import app.zypherknot.ui.ZkSectionTitle
import app.zypherknot.ui.ZkTextField
import app.zypherknot.ui.linkStatsLabel

/**
 * Devices — "All your devices in one dashboard".
 *
 * The phone describes itself, then shows the real state of the link to the
 * host: idle, connecting, waiting for approval, connected (with the agreed
 * SAS), or failed with the reason the wire gave.
 *
 * The advertised features mirror [app.zypherknot.core.ControlClient.CLIENT_CAPS]:
 * the phone announces no capabilities yet, so the card must not name any.
 */
@Composable
fun DevicesPage(
    device: LocalDevice,
    link: HostLink,
    pairUri: String,
    pairResult: String?,
    onPairUriChange: (String) -> Unit,
    onValidatePairing: () -> Unit,
    onScanQr: () -> Unit,
    onOpenNotificationAccess: () -> Unit,
    onOpenAccessibilitySettings: () -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        ZkSectionTitle("Devices")

        ZkCard(title = "This phone", subtitle = device.model) {
            ZkInfoRow("Android", device.androidVersion)
            ZkInfoRow("Protocol", device.protocol)
            // Honest by construction: what the wire knows this client can do.
            ZkInfoRow("Features", "pairing only — device features land with M1")
        }

        ZkCard(title = "Host link") {
            Row(verticalAlignment = Alignment.CenterVertically) {
                ZkBadge(
                    text = link.badge,
                    positive = link.state == LinkState.CONNECTED,
                )
                ZkMuted(text = "  " + link.statusLabel, modifier = Modifier.padding(start = 4.dp))
            }
            if (link.followUp.isNotEmpty()) {
                ZkMuted(link.followUp)
            }
            if (link.state == LinkState.CONNECTED) {
                ZkMuted(linkStatsLabel(link, System.currentTimeMillis()))
            }
            if (link.state == LinkState.AWAITING_APPROVAL) {
                ZkMuted(
                    "The host is asking for a human: compare the 6-digit code " +
                        "shown there with the one in your link, then approve.",
                )
            }
            if (link.state == LinkState.FAILED) {
                val facts = link.unreachableFacts()
                ZkMuted(
                    buildString {
                        append("Could not reach ${facts.host ?: "the host"} on port ${facts.port}. Check: ")
                        append("the PC is awake and the Zypherknot app shows a pairing code; ")
                        append("the phone is on the same Wi-Fi; ")
                        append("and that the PC's address is still ${facts.host ?: "the one in the link"} — ")
                        append("a PC with two networks (Wi-Fi + Ethernet) is reachable on only one of them; ")
                        append(
                            "or the PC's firewall — it must allow ${facts.port}/tcp " +
                                "(see 'sudo ufw allow zypherknot').",
                        )
                    },
                )
                // Raw socket errors never reach the user: the typed reason does.
                if (link.failure != null) {
                    ZkMuted(failureCopy(link.failure))
                }
                ZkSecondaryButton(text = "Try again", onClick = onValidatePairing)
            }
        }

        ZkCard(title = "Pair with host") {
            ZkMuted(
                "Scan the pairing QR the host shows, or paste the " +
                    "zypherknot://pair?... link directly.",
            )
            ZkPrimaryButton(text = "Scan QR", onClick = onScanQr)
            ZkTextField(
                value = pairUri,
                onValueChange = onPairUriChange,
                placeholder = "zypherknot://pair?...",
                modifier = Modifier.fillMaxWidth(),
            )
            ZkPrimaryButton(
                text = if (link.busy) "Connecting…" else "Connect",
                onClick = onValidatePairing,
                enabled = pairUri.isNotBlank() && !link.busy,
            )
            if (pairResult != null) {
                ZkMuted(pairResult)
            }
        }

        ZkCard(title = "Feature permissions") {
            ZkMuted("Granted one feature at a time; nothing is collected, nothing leaves your LAN.")
            ZkSecondaryButton(text = "Notification access", onClick = onOpenNotificationAccess)
            ZkSecondaryButton(text = "Input relay", onClick = onOpenAccessibilitySettings)
        }
    }
}

/**
 * One honest sentence per failure reason.
 *
 * This is where the raw exception text used to land ("failed connect to
 * /192.168.31.237 (port 47891) after 8000ms"); the advice now follows the case
 * instead of sitting next to a stack fragment.
 */
private fun failureCopy(failure: LinkFailure): String = when (failure) {
    LinkFailure.UNREACHABLE ->
        "Nothing answered at that address — the PC may be on another network."

    LinkFailure.REFUSED ->
        "The PC refused the connection — the Zypherknot daemon is probably not listening."

    LinkFailure.TIMEOUT ->
        "The PC stopped answering — it may have slept, or the link went quiet."

    LinkFailure.TLS_PIN ->
        "The PC's certificate did not match the QR: this is a different host. " +
            "Scan the QR again from the PC you want."

    LinkFailure.TLS_HANDSHAKE ->
        "The TLS handshake failed — the PC's Zypherknot daemon may be too old."

    LinkFailure.HOST_CLOSED ->
        "The PC closed the connection."

    LinkFailure.HOST_REFUSED ->
        "The PC refused this pairing attempt — check the pairing code is still current."

    LinkFailure.APPROVAL_TIMEOUT ->
        "Nobody approved this device on the PC within its pairing window — " +
            "ask again from a fresh QR."

    LinkFailure.MALFORMED ->
        "The PC sent bytes this client could not read — the protocol versions may differ."

    LinkFailure.STOPPED ->
        "The link was closed from this side."

    LinkFailure.UNKNOWN ->
        "The connection ended without a reason we can explain."
}

