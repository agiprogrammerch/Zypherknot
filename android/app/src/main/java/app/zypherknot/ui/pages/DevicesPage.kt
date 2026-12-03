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
 * Until the M1 control client lands, this page is deliberately honest: the
 * phone describes itself, names the host link state, and hosts the pairing
 * entry point (validated by the same parser the deep link uses).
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
                ZkBadge(link.badge, positive = link.connected)
                ZkMuted(text = "  " + link.statusLabel, modifier = Modifier.padding(start = 4.dp))
            }
            ZkMuted("Pair a desktop to link it — the connection itself lands with the next control client.")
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
                text = "Validate link",
                onClick = onValidatePairing,
                enabled = pairUri.isNotBlank(),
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
