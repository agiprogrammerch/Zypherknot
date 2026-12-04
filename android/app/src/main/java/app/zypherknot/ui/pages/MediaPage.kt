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
 * The transport row is the same shape as the GNOME client's; the controls are
 * enabled only when a host is linked, and what they say when tapped follows the
 * same rule — a linked host still has no media bridge in this build, so the
 * copy says that instead of claiming the transport worked.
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
            if (link.connected) {
                ZkMuted("No host player reported — the media bridge lands with M4.")
            } else {
                ZkMuted("No host player reported yet.")
            }
        }

        ZkCard(title = "Speaker Group") {
            ZkMuted("Send this phone's audio to the host, or the host's audio here.")
            // Claimed only when it is true: the speaker/microphone bridge is an
            // M4 feature, and a linked host does not make it exist.
            ZkInfoRow("Host speaker", "not in this build yet (M4)")
            ZkInfoRow("Phone microphone", "not in this build yet (M4)")
        }

        ZkCard(title = "Players") {
            ZkMuted("Players on the linked host appear here once a control client connects.")
        }
    }
}
