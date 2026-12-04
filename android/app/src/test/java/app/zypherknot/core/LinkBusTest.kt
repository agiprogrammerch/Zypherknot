package app.zypherknot.core

import app.zypherknot.ui.HostLink
import app.zypherknot.ui.LinkState
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The link state bus is what makes the connection lifecycle-safe: the service
 * owns the socket, the Activity reads the bus, and the background thread never
 * holds a reference to an Activity. Those rules are pinned here.
 */
class LinkBusTest {

    @After
    fun tearDown() {
        LinkBus.reset()
    }

    @Test
    fun aNewSubscriberIsToldTheCurrentStateImmediately() {
        LinkBus.publish(HostLink(connected = true, host = "studio", state = LinkState.CONNECTED))
        val seen = mutableListOf<HostLink>()
        LinkBus.observe { seen.add(it) }
        assertEquals(1, seen.size)
        assertEquals("studio", seen[0].host)
    }

    @Test
    fun everyLiveSubscriberSeesEveryChange() {
        val a = mutableListOf<HostLink>()
        val b = mutableListOf<HostLink>()
        LinkBus.observe { a.add(it) }
        LinkBus.observe { b.add(it) }
        LinkBus.publish(HostLink(host = "studio", state = LinkState.CONNECTING))
        assertEquals(2, a.size)
        assertEquals(2, b.size)
    }

    @Test
    fun anUnsubscribedListenerStopsHearingAboutTheLink() {
        val seen = mutableListOf<HostLink>()
        val detach = LinkBus.observe { seen.add(it) }
        LinkBus.publish(HostLink(host = "studio", state = LinkState.CONNECTING))
        detach()
        LinkBus.publish(HostLink(host = "studio", state = LinkState.CONNECTED))
        assertEquals(2, seen.size)
        assertEquals(0, LinkBus.subscriberCount())
    }

    @Test
    fun anUnchangedStateIsNotRepublished() {
        // A 20 s keepalive that keeps saying "still connected" must not
        // recompose the UI forever.
        var notifications = 0
        LinkBus.observe { notifications++ }
        val same = HostLink(connected = true, host = "studio", state = LinkState.CONNECTED)
        LinkBus.publish(same)
        LinkBus.publish(same)
        assertEquals(2, notifications) // once for the replay, once for the change
        assertTrue(LinkBus.current == same)
    }

    @Test
   fun theStateSurvivesASubscriberGoingAway() {
        LinkBus.publish(HostLink(host = "studio", state = LinkState.CONNECTING))
        val detach = LinkBus.observe { }
        detach()
        assertEquals("studio", LinkBus.current.host)
        assertFalse(LinkBus.current.connected)
    }
}