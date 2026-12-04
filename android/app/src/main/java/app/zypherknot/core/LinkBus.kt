package app.zypherknot.core

import app.zypherknot.ui.HostLink

/**
 * The one place the live link state lives.
 *
 * The connection is owned by the foreground service (it has to outlive the
 * Activity for an always-on client), while the UI is recreated on every
 * rotation. Routing state through a process-scoped bus means:
 *
 *  - no Activity (or its view tree) is captured by a lambda on the connection
 *    thread — subscribers get the current [HostLink] and drop out when they
 *    unsubscribe;
 *  - a fresh Activity picks up the *current* link the moment it subscribes, so
 *    rotating mid-pairing shows "connecting" rather than a blank slate.
 *
 * Pure Kotlin: no Android types, so the JVM tests can pin the fan-out rules.
 */
object LinkBus {
    private val lock = Any()

    @Volatile
    private var latest: HostLink = HostLink()

    private val listeners = java.util.concurrent.CopyOnWriteArrayList<(HostLink) -> Unit>()

    /** The last state published by the connection owner. */
    val current: HostLink
        get() = latest

    /**
     * Publish a new link state, notifying every live subscriber.
     *
     * No-op when nothing changed, so a 20 s keepalive that keeps reporting
     * "still connected" does not recompose the UI forever.
     */
    fun publish(link: HostLink) {
        val changed: Boolean
        synchronized(lock) {
            changed = link != latest
            latest = link
        }
        if (!changed) return
        for (listener in listeners) {
            listener(link)
        }
    }

    /**
     * Subscribe to link changes. [listener] is called immediately with the
     * current state so a newly attached UI does not wait for the next event.
     *
     * Returns the unsubscribe function: call it when the subscriber goes away
     * (an Activity destroys), which is what keeps dead view trees from being
     * retained by a background thread.
     */
    fun observe(listener: (HostLink) -> Unit): () -> Unit {
        listeners.add(listener)
        listener(latest)
        return { listeners.remove(listener) }
    }

    /** Number of live subscribers (diagnostics and tests). */
    fun subscriberCount(): Int = listeners.size

    /** Forget the state and the subscribers (process teardown; tests). */
    fun reset() {
        synchronized(lock) { latest = HostLink() }
        listeners.clear()
    }
}