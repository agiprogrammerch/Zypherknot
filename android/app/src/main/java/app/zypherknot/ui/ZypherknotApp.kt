package app.zypherknot.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationRail
import androidx.compose.material3.NavigationRailItem
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import app.zypherknot.ui.pages.ClipboardPage
import app.zypherknot.ui.pages.DevicesPage
import app.zypherknot.ui.pages.FilesPage
import app.zypherknot.ui.pages.MediaPage
import app.zypherknot.ui.pages.NotificationsPage
import app.zypherknot.ui.theme.zkCanvasBrush

/**
 * The Zypherknot shell: five destinations, the same five the GNOME client
 * ships in its sidebar rail (Devices / Media / Clipboard / Files /
 * Notifications), on a soft warm-to-mint canvas.
 *
 * Adaptive: a rail on the left when there is room (tablets, unfolded, desktop
 * mode), a bottom bar on a phone — one layout, both shapes.
 *
 * The state that must survive a configuration change lives in
 * [rememberSaveable] (the current page, the clipboard draft, the test
 * notification title); the state that must survive the *Activity* (the link to
 * the host) lives in [LinkBus], which the foreground service owns.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ZypherknotApp(
    device: LocalDevice,
    listenerEnabled: Boolean,
    link: HostLink,
    // Pairing state comes from the activity: a deep link, a pasted link and a
    // scanned QR all arrive through the same door (see MainActivity).
    pairUri: String,
    pairResult: String?,
    onPairUriChange: (String) -> Unit,
    onValidatePairing: () -> Unit,
    onScanQr: () -> Unit,
    onOpenNotificationAccess: () -> Unit,
    onOpenAccessibilitySettings: () -> Unit,
    onTile: (String) -> Unit,
    onHostAction: (String) -> Unit = {},
    // The current page lives in the session (a deep link can name one), so it
    // survives rotation instead of resetting to Devices.
    page: ZkPage = ZkPage.Devices,
    onPageChange: (ZkPage) -> Unit = {},
) {
    var clipText by rememberSaveable { mutableStateOf("") }
    var notifyTitle by rememberSaveable { mutableStateOf("") }
    // Rotation is not the end of a scroll: keep the offset rather than
    // snapping the user back to the top of the page they were reading.
    val scroll = rememberSaveable(saver = androidx.compose.foundation.ScrollState.Saver) {
        androidx.compose.foundation.ScrollState(0)
    }

    BoxWithConstraints(
        modifier = Modifier
            .fillMaxSize()
            .background(zkCanvasBrush()),
    ) {
        val wide = maxWidth >= 600.dp
        Row(modifier = Modifier.fillMaxSize()) {
            if (wide) {
                ZkRail(page = page, onSelect = onPageChange)
            }
            Scaffold(
                containerColor = Color.Transparent,
                topBar = {
                    TopAppBar(
                        title = { Text("Zypherknot", style = MaterialTheme.typography.titleLarge) },
                        colors = TopAppBarDefaults.topAppBarColors(
                            containerColor = Color.Transparent,
                        ),
                    )
                },
                bottomBar = {
                    if (!wide) {
                        ZkBottomBar(page = page, onSelect = onPageChange)
                    }
                },
            ) { inner ->
                Box(
                    modifier = Modifier
                        .padding(inner)
                        .fillMaxSize()
                        .verticalScroll(scroll),
                ) {
                    Column(
                        modifier = Modifier.padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        when (page) {
                            ZkPage.Devices -> DevicesPage(
                                device = device,
                                link = link,
                                pairUri = pairUri,
                                pairResult = pairResult,
                                onPairUriChange = onPairUriChange,
                                onValidatePairing = onValidatePairing,
                                onScanQr = onScanQr,
                                onOpenNotificationAccess = onOpenNotificationAccess,
                                onOpenAccessibilitySettings = onOpenAccessibilitySettings,
                            )

                            ZkPage.Media -> MediaPage(link = link, onTransport = onHostAction)

                            ZkPage.Clipboard -> ClipboardPage(
                                link = link,
                                text = clipText,
                                onTextChange = { clipText = it },
                                onSend = { clipText = "" },
                            )

                            ZkPage.Files -> FilesPage(link = link, onTile = onTile)

                            ZkPage.Notifications -> NotificationsPage(
                                link = link,
                                listenerEnabled = listenerEnabled,
                                title = notifyTitle,
                                onTitleChange = { notifyTitle = it },
                                onSendTest = { notifyTitle = "" },
                                onOpenNotificationAccess = onOpenNotificationAccess,
                            )
                        }
                    }
                }
            }
        }
    }
}

/** The wide-screen rail: brand + the five destinations. */
@Composable
private fun ZkRail(page: ZkPage, onSelect: (ZkPage) -> Unit) {
    NavigationRail(
        containerColor = MaterialTheme.colorScheme.surface.copy(alpha = 0.55f),
        header = {
            Column(
                modifier = Modifier.padding(vertical = 12.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Text("Zypherknot", style = MaterialTheme.typography.titleMedium)
                Text(
                    "LAN only · zero cloud",
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    textAlign = TextAlign.Center,
                )
            }
        },
    ) {
        for (destination in ZkPage.entries) {
            NavigationRailItem(
                selected = page == destination,
                onClick = { onSelect(destination) },
                icon = { Text(destination.glyph, fontSize = 16.sp) },
                label = { Text(destination.label) },
            )
        }
    }
}

/** The phone bar: the same five destinations, thumb-reachable. */
@Composable
private fun ZkBottomBar(page: ZkPage, onSelect: (ZkPage) -> Unit) {
    // Translucent so the warm-to-mint canvas runs edge to edge, like the
    // GNOME rail sitting on the gradient instead of on a grey panel.
    NavigationBar(
        containerColor = MaterialTheme.colorScheme.surface.copy(alpha = 0.55f),
        contentColor = MaterialTheme.colorScheme.onSurface,
    ) {
        for (destination in ZkPage.entries) {
            NavigationBarItem(
                selected = page == destination,
                onClick = { onSelect(destination) },
                icon = { Text(destination.glyph, fontSize = 16.sp) },
                label = { Text(destination.label) },
            )
        }
    }
}