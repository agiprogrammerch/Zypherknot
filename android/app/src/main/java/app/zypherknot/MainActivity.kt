package app.zypherknot

import android.content.Intent
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import app.zypherknot.core.Protocol
import app.zypherknot.pairing.LinkParseResult
import app.zypherknot.pairing.PairingLinkParser

/**
 * M0.8 skeleton UI: identity, local info, and the pairing entry point.
 *
 * The actual control client (TLS + pairing dialog over the wire) lands with
 * M1; this screen already validates its inputs with the same parser the
 * deep-link path uses, so pairing is the first real feature slot.
 */
class MainActivity : ComponentActivity() {

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val incoming = intent?.data?.toString()
        setContent {
            MaterialTheme {
                Surface(modifier = Modifier.fillMaxSize()) {
                    ZypherknotApp(
                        deepLink = incoming,
                        onOpenAccessibilitySettings = { openAccessibilitySettings() },
                        onOpenNotificationAccess = { openNotificationAccess() },
                    )
                }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
    }

    private fun openAccessibilitySettings() {
        startActivity(
            Intent(android.provider.Settings.ACTION_ACCESSIBILITY_SETTINGS)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        )
    }

    private fun openNotificationAccess() {
        startActivity(
            Intent(android.provider.Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ZypherknotApp(
    deepLink: String?,
    onOpenAccessibilitySettings: () -> Unit,
    onOpenNotificationAccess: () -> Unit,
) {
    var pendingUri by remember { mutableStateOf(deepLink ?: "") }
    var result by remember { mutableStateOf<String?>(null) }

    Scaffold(topBar = { TopAppBar(title = { Text("Zypherknot") }) }) { inner ->
        Column(
            modifier = Modifier
                .padding(inner)
                .padding(16.dp)
                .fillMaxSize()
                .verticalScroll(rememberScrollState()),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            DeviceCard()
            PairingCard(
                uri = pendingUri,
                onUriChange = { pendingUri = it; result = null },
                result = result,
                onPair = {
                    result = when (val parsed = PairingLinkParser.parse(pendingUri.trim())) {
                        is LinkParseResult.Success ->
                            "Parsed OK — ${parsed.link.describe()}\n(Wire client lands with M1)"
                        is LinkParseResult.Failure ->
                            "Rejected: ${parsed.error}"
                    }
                },
            )
            PermissionsCard(
                onOpenAccessibilitySettings = onOpenAccessibilitySettings,
                onOpenNotificationAccess = onOpenNotificationAccess,
            )
            AboutCard()
        }
    }
}

@Composable
private fun DeviceCard() {
    Card(modifier = Modifier.fillMaxWidth()) {
        Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text("This device", style = MaterialTheme.typography.titleMedium)
            InfoRow("Model", "${Build.MANUFACTURER} ${Build.MODEL}")
            InfoRow("Android", "${Build.VERSION.RELEASE} (API ${Build.VERSION.SDK_INT})")
            InfoRow("Protocol", "v${Protocol.PROTOCOL_VERSION}")
            InfoRow("Status", "not paired (no host contact yet)")
        }
    }
}

@Composable
private fun PairingCard(
    uri: String,
    onUriChange: (String) -> Unit,
    result: String?,
    onPair: () -> Unit,
) {
    Card(modifier = Modifier.fillMaxWidth()) {
        Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text("Pair with host", style = MaterialTheme.typography.titleMedium)
            Text(
                "Scan the pairing QR shown by \`zkd pair offer\`, or paste the " +
                    "zypherknot://pair?... link directly.",
                style = MaterialTheme.typography.bodySmall,
            )
            Button(onClick = onPair, enabled = uri.isNotBlank()) { Text("Validate link") }
            if (result != null) {
                Text(result, style = MaterialTheme.typography.bodySmall)
            }
        }
    }
}

@Composable
private fun PermissionsCard(
    onOpenAccessibilitySettings: () -> Unit,
    onOpenNotificationAccess: () -> Unit,
) {
    Card(modifier = Modifier.fillMaxWidth()) {
        Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text("Feature permissions", style = MaterialTheme.typography.titleMedium)
            Text(
                "Granted one feature at a time; nothing is collected, nothing " +
                    "leaves your LAN.",
                style = MaterialTheme.typography.bodySmall,
            )
            OutlinedButton(onClick = onOpenNotificationAccess) { Text("Notification access (F2)") }
            OutlinedButton(onClick = onOpenAccessibilitySettings) { Text("Input relay (F5/F16)") }
        }
    }
}

@Composable
private fun AboutCard() {
    Card(modifier = Modifier.fillMaxWidth()) {
        Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text("About", style = MaterialTheme.typography.titleMedium)
            Text("Zypherknot ${Protocol.PROTOCOL_VERSION}.0 — local-first, zero-cloud.", style = MaterialTheme.typography.bodySmall)
            Text("Developer: Arush Shakya", style = MaterialTheme.typography.bodySmall)
        }
    }
}

@Composable
private fun InfoRow(label: String, value: String) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(label, style = MaterialTheme.typography.bodySmall, textAlign = TextAlign.Start)
        Text(value, style = MaterialTheme.typography.bodySmall, textAlign = TextAlign.End)
    }
    Spacer(Modifier.height(2.dp))
}