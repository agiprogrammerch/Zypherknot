package app.zypherknot.ui

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel
import app.zypherknot.core.LinkBus

/**
 * UI state that must outlive the Activity that happens to be showing it.
 *
 * A rotation destroys and recreates the Activity, so anything stored on the
 * Activity (or in a `remember`) resets: the pasted pairing link, the result
 * line, and — worst of all — the link to the host, which would make the
 * dashboard claim "no host connected" while the connection was still up.
 *
 * A ViewModel survives that recreation, subscribes to [LinkBus] once (so the
 * connection never holds a reference to an Activity) and unsubscribes when it
 * is cleared for good.
 */
class ZkSession : ViewModel() {

    /** The pairing link the user pasted or scanned. */
    var pairUri by mutableStateOf("")

    /** The line under the pairing field ("Connecting to 192.168.1.42…"). */
    var pairResult by mutableStateOf<String?>(null)

    /** The page the deep links (`zypherknot://ui/<page>`) and the rail select. */
    var page by mutableStateOf(ZkPage.Devices)

    /** The live link state, as published by the connection owner. */
    var hostLink by mutableStateOf(HostLink())

    private var detach: (() -> Unit)? = null

    /** Attach to the link bus (idempotent: the ViewModel can be re-used). */
    fun attach() {
        if (detach != null) return
        detach = LinkBus.observe { link -> hostLink = link }
    }

    override fun onCleared() {
        detach?.invoke()
        detach = null
        super.onCleared()
    }
}