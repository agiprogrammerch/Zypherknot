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

/**
 * Devices — "All your devices in one dashboard".
 *
 * The phone describes itself, then shows the real state of the link to the
 * host: idle, connecting, waiting for approval, connected (with the agreed
 * SAS), or failed with the reason the wire gave.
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
            ZkInfoRow("Features", "notifications · input relay · files")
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
            if (link.state == LinkState.AWAITING_APPROVAL) {
                ZkMuted(
                    "The host is asking for a human: compare the 6-digit code " +
                        "shown there with the one in your link, then approve.",
                )
            }
            if (link.state == LinkState.FAILED) {
                ZkMuted(link.unreachableHint())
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
