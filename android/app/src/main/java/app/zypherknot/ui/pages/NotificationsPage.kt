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
import app.zypherknot.ui.ZkBadge
import app.zypherknot.ui.ZkCard
import app.zypherknot.ui.ZkInfoRow
import app.zypherknot.ui.ZkMuted
import app.zypherknot.ui.ZkPrimaryButton
import app.zypherknot.ui.ZkSectionTitle
import app.zypherknot.ui.ZkTextField

/**
 * Notifications — "Phone notifications on your desktop".
 *
 * Notification relay needs the control client (M1) and notification access;
 * until both are in place this page explains the feature, offers the permission
 * it depends on, and says plainly that nothing is being forwarded yet.
 */
@Composable
fun NotificationsPage(
    link: HostLink,
    listenerEnabled: Boolean,
    title: String,
    onTitleChange: (String) -> Unit,
    onSendTest: () -> Unit,
    onOpenNotificationAccess: () -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        ZkSectionTitle("Notifications")

        ZkCard(title = "From your phone", subtitle = "Notifications will be mirrored to the linked desktop.") {
            Row(verticalAlignment = Alignment.CenterVertically) {
                ZkBadge(if (listenerEnabled) "on" else "off", positive = listenerEnabled)
                ZkMuted(
                    text = "  " + if (listenerEnabled) "listener on" else "listener off",
                    modifier = Modifier.padding(start = 4.dp),
                )
            }
            ZkPrimaryButton(text = "Grant notification access", onClick = onOpenNotificationAccess)
            ZkMuted("Access is granted, but mirroring itself arrives with M1.")
        }

        ZkCard(title = "Send a test notification") {
            ZkTextField(
                value = title,
                onValueChange = onTitleChange,
                placeholder = "Title",
                modifier = Modifier.fillMaxWidth(),
                enabled = listenerEnabled,
            )
            ZkPrimaryButton(
                text = "Notify host",
                onClick = onSendTest,
                enabled = listenerEnabled && link.connected,
            )
            if (!link.connected) {
                ZkMuted("No host linked yet — the test post wakes up when one is.")
            }
        }

        ZkCard(title = "Rules") {
            ZkInfoRow("Relay", "waiting for M1")
            ZkMuted("Nothing is collected; notifications are forwarded, never stored.")
        }
    }
}
