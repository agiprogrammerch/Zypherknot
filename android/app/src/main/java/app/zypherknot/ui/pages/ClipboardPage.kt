package app.zypherknot.ui.pages

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.zypherknot.ui.HostLink
import app.zypherknot.ui.ZkCard
import app.zypherknot.ui.ZkMuted
import app.zypherknot.ui.ZkPrimaryButton
import app.zypherknot.ui.ZkSectionTitle
import app.zypherknot.ui.ZkTextField

/**
 * Clipboard — "Clipboard history across your PC and phone".
 *
 * The phone can type text now; sending it and the history itself arrive with
 * the M1 control client, so the page shows the box and an honest empty state.
 */
@Composable
fun ClipboardPage(
    link: HostLink,
    text: String,
    onTextChange: (String) -> Unit,
    onSend: () -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        ZkSectionTitle("Clipboard")

        ZkCard(title = "Send to devices") {
            ZkTextField(
                value = text,
                onValueChange = onTextChange,
                placeholder = "Type here, then send to the linked host",
                modifier = Modifier.fillMaxWidth(),
                enabled = link.connected,
            )
            ZkPrimaryButton(
                text = "Send",
                onClick = onSend,
                enabled = link.connected && text.isNotBlank(),
            )
            if (!link.connected) {
                ZkMuted("Pair a host first — the send button wakes up then.")
            } else {
                ZkMuted("Sending arrives with M1: a linked host has no clipboard bridge yet.")
            }
        }

        ZkCard(title = "Clipboard History") {
            ZkMuted("Nothing copied yet on either device.")
        }
    }
}
