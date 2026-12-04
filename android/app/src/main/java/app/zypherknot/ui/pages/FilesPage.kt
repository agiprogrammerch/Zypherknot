package app.zypherknot.ui.pages

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.zypherknot.ui.HostLink
import app.zypherknot.ui.ZkCard
import app.zypherknot.ui.ZkMuted
import app.zypherknot.ui.ZkSectionTitle
import app.zypherknot.ui.ZkTile

/**
 * Files — "Send files, extend the screen, move audio": the action-tile grid
 * plus the live transfer list. Same three groups as the GNOME client, so both
 * apps teach one muscle memory.
 */
@Composable
fun FilesPage(link: HostLink, onTile: (String) -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        ZkSectionTitle("Files")

        val groups = listOf(
            "Files" to listOf("📤" to "Send File"),
            "Media & Casting" to listOf(
                "🔊" to "Speaker",
                "🖥️" to "Second Screen",
                "🎙️" to "Microphone",
            ),
            "Utilities" to listOf(
                "📍" to "Find this PC",
                "📋" to "Sync Clipboard",
            ),
        )
        for ((group, tiles) in groups) {
            ZkCard(title = group) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(top = 6.dp),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    // keyed by label: the list is data-derived, so identity must
                    // not come from the position in the loop.
                    for ((glyph, label) in tiles) {
                        key(label) {
                            ZkTile(glyph = glyph, label = label, enabled = link.connected) {
                                onTile(label)
                            }
                        }
                    }
                }
            }
        }

        ZkCard(title = "Transfers") {
            ZkMuted("Files you send or receive land here, in one place.")
        }
    }
}
