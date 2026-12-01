package dev.impasto.plugins.webview

/** Single outstanding main-frame navigation. Accessed only by the host's UI queue. */
internal class NavigationDecisions {
    private var serial = 0L
    private var continuation: ((Boolean) -> Unit)? = null

    fun request(allow: (Boolean) -> Unit): Long {
        cancel()
        continuation = allow
        return ++serial
    }

    fun resolve(id: Long, allow: Boolean) {
        if (id != serial) return
        val reply = continuation ?: return
        continuation = null
        reply(allow)
    }

    fun cancel() = resolve(serial, false)

    companion object {
        fun canDefer(method: String, mainFrame: Boolean, enabled: Boolean) =
            enabled && mainFrame && method == "GET"
    }
}
