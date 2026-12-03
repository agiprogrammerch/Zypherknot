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

        val linked = HostLink(connected = true, host = "studio")
        assertEquals("Connected to studio", linked.statusLabel)
        assertEquals("online", linked.badge)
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
