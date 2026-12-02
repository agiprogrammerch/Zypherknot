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
import app.zypherknot.ui.ZkCard
import app.zypherknot.ui.ZkInfoRow
import app.zypherknot.ui.ZkMuted
import app.zypherknot.ui.ZkPrimaryButton
import app.zypherknot.ui.ZkProgress
import app.zypherknot.ui.ZkSectionTitle

/**
 * Media — "Control media playing on every device".
 *
 * The transport row is the same shape as the GNOME client's; until a host is
 * linked the controls stay disabled rather than pretending to work.
 */
@Composable
fun MediaPage(link: HostLink, onTransport: (String) -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        ZkSectionTitle("Media")

        ZkCard(title = "Now Playing", subtitle = "Transport controls act on the linked host") {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceEvenly,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                for ((glyph, action) in listOf(
                    "⏮" to "previous",
                    "⏸" to "play-pause",
                    "⏭" to "next",
                    "⏹" to "stop",
                )) {
                    ZkPrimaryButton(
                        text = glyph,
                        onClick = { onTransport(action) },
                        enabled = link.connected,
                    )
                }
            }
            ZkProgress(percent = 0)
            ZkMuted("No host player reported yet.")
        }

        ZkCard(title = "Speaker Group") {
            ZkMuted("Send this phone's audio to the host, or the host's audio here.")
            ZkInfoRow("Host speaker", if (link.connected) "available" else "not linked")
            ZkInfoRow("Phone microphone", if (link.connected) "available" else "not linked")
        }

        ZkCard(title = "Players") {
            ZkMuted("Players on the linked host appear here once a control client connects.")
        }
    }
}
