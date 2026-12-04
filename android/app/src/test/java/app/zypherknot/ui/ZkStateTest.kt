package app.zypherknot.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The shell's pure state: what the pages show must be pinned here, not
 * eyeballed on a device.
 */
class ZkStateTest {

    @Test
    fun localDeviceFormatsModelAndVersion() {
        val device = localDevice(
            manufacturer = "Google",
            model = "Pixel 7",
            release = "8.1.0",
            sdkInt = 27,
            protocolVersion = 1,
        )
        assertEquals("Google Pixel 7", device.model)
        assertEquals("Android 8.1.0 (API 27)", device.androidVersion)
        assertEquals("v1", device.protocol)
    }

    @Test
    fun localDeviceTrimsUnknownManufacturer() {
        val device = localDevice("", "SM-G991B", "12", 31, 1)
        assertEquals("SM-G991B", device.model)
    }

    @Test
    fun hostLinkIsHonestWhenUnlinked() {
        val link = HostLink()
        assertFalse(link.connected)
        assertEquals("No host connected", link.statusLabel)
        assertEquals("offline", link.badge)
        assertFalse(link.busy)
    }

    @Test
    fun hostLinkNamesEveryStateTheControlClientCanBeIn() {
        val connecting = HostLink(
            host = "studio",
            state = LinkState.CONNECTING,
            detail = "contacting studio:47891",
        )
        assertEquals("Connecting…", connecting.statusLabel)
        assertEquals("connecting", connecting.badge)
        assertTrue(connecting.busy)
        assertEquals("contacting studio:47891", connecting.detail)

        val waiting = HostLink(host = "studio", state = LinkState.AWAITING_APPROVAL, detail = "approve on studio")
        assertEquals("Waiting for approval", waiting.statusLabel)
        assertEquals("waiting", waiting.badge)
        assertTrue(waiting.busy)

        val failed = HostLink(state = LinkState.FAILED, detail = "host refused: code expired")
        assertEquals("Not connected", failed.statusLabel)
        assertEquals("offline", failed.badge)
        assertFalse(failed.busy)

        val linked = HostLink(connected = true, host = "studio", state = LinkState.CONNECTED, sas = "7-cedar")
        assertEquals("Connected to studio", linked.statusLabel)
        assertEquals("online", linked.badge)
        assertFalse(linked.busy)
        assertEquals("SAS 7-cedar — compare it with the PC", linked.followUp)
    }

    @Test
    fun connectedMeansTheWholeUiAgrees() {
        // The bug this pins: a link whose state is CONNECTED but whose
        // `connected` flag was never set leaves the badge offline, the status
        // reading "No host connected", and every feature button disabled.
        val broken = HostLink(host = "192.168.31.201", state = LinkState.CONNECTED)
        assertEquals("offline", broken.badge)
        assertEquals("No host connected", broken.statusLabel)

        val fixed = HostLink(
            connected = true,
            host = "192.168.31.201",
            state = LinkState.CONNECTED,
            detail = "paired · samsung SM-A705GM",
        )
        assertEquals("online", fixed.badge)
        assertEquals("Connected to 192.168.31.201", fixed.statusLabel)
        assertFalse(fixed.busy)
    }

    @Test
    fun anUnreachableHostExplainsWhatToCheck() {
        val link = HostLink(
            host = "192.168.31.237",
            port = 47891,
            state = LinkState.FAILED,
            detail = "failed connect to /192.168.31.237 (port 47891) after 8000ms",
        )
        val facts = link.unreachableFacts()
        assertEquals("192.168.31.237", facts.host)
        // The port the link actually named, not the product default.
        assertEquals(47891, facts.port)
    }

    @Test
    fun theUnreachableHintNamesThePortTheLinkUsed() {
        // A PC that publishes a non-default port must be told *that* port, not
        // 47891, or the firewall advice is wrong.
        val link = HostLink(host = "10.0.0.9", port = 51234, state = LinkState.FAILED)
        assertEquals(51234, link.unreachableFacts().port)
        // A link that never carried one falls back to the protocol default.
        val bare = HostLink(host = "10.0.0.9")
        assertEquals(DEFAULT_CONTROL_PORT, bare.unreachableFacts().port)
        assertEquals(47891, DEFAULT_CONTROL_PORT)
    }

    @Test
    fun theStatsLineIsEmptyUntilALinkExists() {
        assertEquals("", linkStatsLabel(HostLink(), 1_700_000_000_000L))
    }

    @Test
    fun theStatsLineReportsRealTransferVolumesAndAge() {
        val link = HostLink(
            connected = true,
            host = "studio",
            state = LinkState.CONNECTED,
            pairedAtMs = 1_700_000_000_000L - 120_000,
            bytesOut = 3 * 1024,
            bytesIn = 5 * 1024 * 1024,
        )
        assertEquals(
            "3.0 KB sent · 5.0 MB received · paired 2m ago",
            linkStatsLabel(link, 1_700_000_000_000L),
        )
    }

    @Test
    fun aPairingLinkIsClassifiedForTheUi() {
        val ready = pairingNotice(
            "zypherknot://pair?h=10.0.0.2&p=47891&fp=${"a".repeat(64)}&c=123456",
        )
        assertTrue(ready is PairingNotice.Ready)
        assertTrue((ready as PairingNotice.Ready).summary.contains("10.0.0.2:47891"))

        assertEquals(PairingNotice.Empty, pairingNotice("   "))
        assertTrue(pairingNotice("http://pair?h=1") is PairingNotice.Rejected)
        assertTrue(
            pairingNotice("zypherknot://pair?h=10.0.0.2&p=47891&fp=short&c=123456")
                is PairingNotice.Rejected,
        )
    }

    @Test
    fun aFailureKindIsCarriedOnTheLink() {
        // The UI needs the typed reason to produce one honest sentence; the raw
        // socket text is detail only.
        val failed = HostLink(
            host = "10.0.0.9",
            port = 47891,
            state = LinkState.FAILED,
            failure = LinkFailure.TLS_PIN,
        )
        assertEquals(LinkFailure.TLS_PIN, failed.failure)
        assertFalse(failed.busy)
    }

    @Test
    fun aPairedLinkWithoutAnSasFallsBackToTheWireDetail() {
        val link = HostLink(connected = true, host = "studio", state = LinkState.CONNECTED, detail = "paired · Pixel")
        assertEquals("paired · Pixel", link.followUp)
    }

    @Test
    fun humanBytesUsesUnits() {
        assertEquals("512 B", humanBytes(512))
        assertEquals("1.0 KB", humanBytes(1024))
        assertEquals("2.0 MB", humanBytes(2L * 1024 * 1024))
    }

    @Test
    fun relativeAgeFormatsLikeTheDesktopClient() {
        val now = 1_700_000_000_000L
        assertEquals("unknown", relativeAge(0, now))
        assertEquals("just now", relativeAge(now, now))
        assertEquals("2m ago", relativeAge(now - 120_000, now))
        assertEquals("2h ago", relativeAge(now - 7_200_000, now))
        assertEquals("2d ago", relativeAge(now - 200_000_000, now))
    }

    @Test
    fun pagesResolveByNameAndRobustly() {
        assertEquals(ZkPage.Media, ZkPage.named("media"))
        // A link a person typed (or a URL) may arrive capitalised: match it.
        assertEquals(ZkPage.Media, ZkPage.named("Media"))
        assertEquals(ZkPage.Devices, ZkPage.named("nonsense"))
        assertEquals(ZkPage.Devices, ZkPage.named(null))
        assertEquals(ZkPage.Devices, ZkPage.named(" devices "))
        assertEquals(5, ZkPage.entries.size)
    }
}
