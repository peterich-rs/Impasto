package dev.impasto.plugins.webview

import android.annotation.SuppressLint
import android.graphics.Bitmap
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.webkit.*
import androidx.webkit.*
import dev.impasto.host.ImpastoHost
import dev.impasto.host.ImpastoNativeRequest
import dev.impasto.host.PlatformViewFactory
import java.util.UUID
import org.json.JSONArray
import org.json.JSONObject

private const val namespace = "@impasto/webview"

private fun JSONObject.text(key: String): String? = if (isNull(key)) null else getString(key)

private fun JSONArray?.strings() =
    this?.let { array -> List(array.length()) { array.getString(it) } } ?: emptyList()

private fun JSONArray?.objects() =
    this?.let { array -> List(array.length()) { array.getJSONObject(it) } } ?: emptyList()

private fun JSONObject.fields(vararg entries: Pair<String, Any?>): JSONObject = apply {
    entries.forEach { (key, value) -> put(key, value) }
}

private fun origin(uri: Uri): String? {
    val scheme = uri.scheme?.lowercase()
    val host = uri.host?.lowercase() ?: return null
    if (host.contains('*')) return null
    if ((scheme != "http" && scheme != "https") || uri.userInfo != null) return null
    val suffix =
        if (uri.port < 0 || uri.port == (if (scheme == "https") 443 else 80)) "" else ":${uri.port}"
    return "$scheme://$host$suffix"
}

private fun allowedOrigin(value: String): String {
    val uri = Uri.parse(value)
    require(
        (uri.path.isNullOrEmpty() || uri.path == "/") && uri.query == null && uri.fragment == null
    )
    return requireNotNull(origin(uri)) { "Invalid origin" }
}

object WebViewPlugin {
    fun register(host: ImpastoHost) {
        val sessions = mutableMapOf<Long, Session>()
        var next = 0L
        host.registerNativePlugin(
            namespace,
            detach = {
                sessions.values.forEach(Session::close)
                sessions.clear()
                null
            },
        ) { request ->
            val input = JSONObject(request.payload)
            if (request.operation.startsWith("@impasto/events/")) {
                val id = input.optString("topic").removePrefix("$namespace/events-").toLongOrNull()
                sessions[id]?.listen(request.operation.endsWith("/start"))
                request.resolve()
                return@registerNativePlugin
            }
            val action = request.operation.removePrefix("$namespace/")
            when (action) {
                "create" -> {
                    if (
                        input.optBoolean("incognito") &&
                            !WebViewFeature.isFeatureSupported(WebViewFeature.MULTI_PROFILE)
                    ) {
                        request.fail("unsupported", "Isolated WebView profiles are unavailable")
                        return@registerNativePlugin
                    }
                    val session = Session(host, ++next, input)
                    try {
                        session.install()
                        sessions[next] = session
                        val result =
                            JSONObject()
                                .fields("id" to next, "bridgeAvailable" to session.bridgeAvailable)
                        if (!request.resolveJson(result)) {
                            sessions.remove(next)
                            session.close()
                        }
                    } catch (e: RuntimeException) {
                        session.close()
                        request.fail(e.message ?: "WebView setup failed")
                    }
                }
                "getCookies" -> {
                    val url = input.getString("url")
                    val cookies = JSONArray()
                    CookieManager.getInstance().getCookie(url)?.split(';')?.forEach {
                        val pair = it.trim().split('=', limit = 2)
                        if (pair.size == 2)
                            cookies.put(
                                JSONObject()
                                    .fields("url" to url, "name" to pair[0], "value" to pair[1])
                            )
                    }
                    request.resolveJson(cookies)
                }
                "setCookie" -> {
                    val name = input.getString("name")
                    val value = input.getString("value")
                    require(
                        name.isNotBlank() &&
                            name.none { it in "=;\r\n" } &&
                            value.none { it in ";\r\n" }
                    )
                    val cookie = buildString {
                        append("$name=$value")
                        for (key in listOf("domain", "path")) input.text(key)?.let {
                            require(it.none { c -> c in ";\r\n" })
                            append("; $key=$it")
                        }
                        if (input.optBoolean("secure")) append("; Secure")
                        if (input.optBoolean("httpOnly")) append("; HttpOnly")
                    }
                    CookieManager.getInstance().setCookie(input.getString("url"), cookie) { ok ->
                        if (ok) request.resolve() else request.fail("Cookie was rejected")
                    }
                }
                "clearData" -> {
                    val scope = input.getString("scope")
                    if (scope != "cookies") {
                        val temporary = WebView(host.activity)
                        try {
                            temporary.clearCache(true)
                        } finally {
                            temporary.destroy()
                        }
                    }
                    if (scope == "all") WebStorage.getInstance().deleteAllData()
                    if (scope != "cache")
                        CookieManager.getInstance().removeAllCookies { request.resolve() }
                    else request.resolve()
                }
                else -> {
                    val id = input.getLong("id")
                    val session = sessions[id]
                    if (session == null) request.fail("closed", "WebView closed")
                    else if (action == "dispose") {
                        sessions.remove(id)
                        session.close()
                        request.resolve()
                    } else
                        session.handle(action, input.optJSONObject("args") ?: JSONObject(), request)
                }
            }
        }
    }

    private class Session(val host: ImpastoHost, val id: Long, val options: JSONObject) {
        val origins = options.optJSONArray("allowedOrigins").strings().map(::allowedOrigin).toSet()
        val rules = options.optJSONArray("navigationRules").objects()
        val profile =
            if (options.optBoolean("incognito")) "impasto-private-${UUID.randomUUID()}" else null
        val view = WebView(host.activity)
        val kind = "impasto.webview.$id"
        private var registered = false
        val bridgeAvailable =
            options.optBoolean("javascriptEnabled", true) &&
                origins.isNotEmpty() &&
                WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)
        val handler = Handler(Looper.getMainLooper())
        val decisions = NavigationDecisions()
        var asyncDecisions = options.optBoolean("asyncNavigationDecisions")
        var timeout: Runnable? = null
        var listening = false
        val queued = ArrayDeque<JSONObject>()

        fun listen(enabled: Boolean) {
            listening = enabled
            if (enabled)
                while (queued.isNotEmpty()) host.emitPluginEvent(
                    "$namespace/events-$id",
                    queued.removeFirst().toString(),
                )
        }

        fun emit(kind: String, vararg props: Pair<String, Any?>) {
            val event = JSONObject().put("kind", kind).fields(*props)
            if (listening) host.emitPluginEvent("$namespace/events-$id", event.toString())
            else if (queued.size < 64) queued.addLast(event)
        }

        @SuppressLint("SetJavaScriptEnabled", "RequiresFeature")
        fun install() {
            profile?.let { WebViewCompat.setProfile(view, it) }
            view.settings.javaScriptEnabled = options.optBoolean("javascriptEnabled", true)
            view.settings.allowFileAccess = false
            view.settings.allowContentAccess = false
            options.text("userAgent")?.let { view.settings.userAgentString = it }
            if (bridgeAvailable)
                WebViewCompat.addWebMessageListener(view, "impastoBridge", origins) {
                    _,
                    msg,
                    source,
                    main,
                    _ ->
                    val trusted = origin(source)
                    if (
                        trusted in origins &&
                            (!options.optBoolean("mainFrameOnlyBridge", true) || main) &&
                            msg.type == WebMessageCompat.TYPE_STRING
                    )
                        emit("message", "data" to msg.data, "origin" to trusted)
                }
            view.webChromeClient =
                object : WebChromeClient() {
                    override fun onProgressChanged(v: WebView, progress: Int) {
                        emit("progress", "progress" to progress / 100.0)
                    }
                }
            view.webViewClient =
                object : WebViewClient() {
                    override fun shouldOverrideUrlLoading(
                        v: WebView,
                        req: WebResourceRequest,
                    ): Boolean {
                        if (req.isForMainFrame) invalidateDecision()
                        val uri = req.url
                        rule(uri)?.let {
                            return it != "allow"
                        }
                        if (
                            !NavigationDecisions.canDefer(
                                req.method,
                                req.isForMainFrame,
                                asyncDecisions,
                            )
                        )
                            return false
                        val headers = req.requestHeaders.toMap()
                        val number =
                            decisions.request { allow ->
                                timeout?.let(handler::removeCallbacks)
                                timeout = null
                                if (allow) view.loadUrl(uri.toString(), headers)
                            }
                        timeout =
                            Runnable {
                                    decisions.resolve(
                                        number,
                                        options.text("navigationTimeoutPolicy") == "allow",
                                    )
                                }
                                .also {
                                    handler.postDelayed(
                                        it,
                                        options
                                            .optLong("navigationTimeoutMs", 2000)
                                            .coerceIn(0, 4294967295L),
                                    )
                                }
                        emit(
                            "navigationDecisionRequested",
                            "url" to uri.toString(),
                            "decisionId" to number,
                            "isRedirect" to req.isRedirect,
                        )
                        return true
                    }

                    override fun onPageStarted(v: WebView, url: String, icon: Bitmap?) {
                        invalidateDecision()
                        emit("loadStart", "url" to url)
                    }

                    override fun onPageFinished(v: WebView, url: String) {
                        emit("loadEnd", "url" to url)
                        emit(
                            "navigationStateChange",
                            "url" to url,
                            "canGoBack" to v.canGoBack(),
                            "canGoForward" to v.canGoForward(),
                        )
                    }

                    override fun onReceivedError(
                        v: WebView,
                        req: WebResourceRequest,
                        error: WebResourceError,
                    ) {
                        if (req.isForMainFrame)
                            emit(
                                "error",
                                "url" to req.url.toString(),
                                "message" to error.description.toString(),
                            )
                    }
                }
            registered = host.view.registerPlatformView(kind, object : PlatformViewFactory {
                override fun create(context: android.content.Context) = view
                override fun prefersSceneCompositing() = options.text("androidComposition") == "scene"
            })
            check(registered)
            options.text("initialUrl")?.let { if (accept(it)) view.loadUrl(it) }
        }

        private fun rule(uri: Uri): String? {
            val rule =
                rules.firstOrNull {
                    val scheme = it.text("scheme")
                    val host = it.text("hostPattern")?.lowercase()
                    val actual = uri.host?.lowercase()
                    (scheme == null || scheme.equals(uri.scheme, ignoreCase = true)) &&
                        (host == null ||
                            host == actual ||
                            (host.startsWith("*.") && actual?.endsWith(host.drop(1)) == true))
                } ?: return null
            val action = rule.getString("action")
            if (action == "intercept") emit("intercept", "url" to uri.toString())
            return action
        }

        private fun accept(url: String) = rule(Uri.parse(url)).let { it == null || it == "allow" }

        fun invalidateDecision() = decisions.cancel()

        @SuppressLint("RequiresFeature")
        fun close() {
            invalidateDecision()
            if (registered) host.view.unregisterPlatformView(kind)
            if (bridgeAvailable) WebViewCompat.removeWebMessageListener(view, "impastoBridge")
            view.stopLoading()
            view.destroy()
            profile?.let { ProfileStore.getInstance().deleteProfile(it) }
        }

        fun handle(action: String, args: JSONObject, request: ImpastoNativeRequest) {
            when (action) {
                "lifecycle" -> if (args.getBoolean("paused")) view.onPause() else view.onResume()
                "loadUrl" -> {
                    invalidateDecision()
                    val url = args.getString("url")
                    val headers =
                        args.optJSONArray("headers").objects().associate {
                            it.getString("name") to it.getString("value")
                        }
                    if (accept(url)) view.loadUrl(url, headers)
                }
                "loadHtml" -> {
                    invalidateDecision()
                    view.loadDataWithBaseURL(
                        args.text("baseUrl"),
                        args.getString("html"),
                        "text/html",
                        "UTF-8",
                        null,
                    )
                }
                "goBack" -> {
                    invalidateDecision()
                    view.goBack()
                }
                "goForward" -> {
                    invalidateDecision()
                    view.goForward()
                }
                "reload" -> {
                    invalidateDecision()
                    view.reload()
                }
                "stopLoading" -> {
                    invalidateDecision()
                    view.stopLoading()
                }
                "setNavigationDecisions" -> {
                    asyncDecisions = args.getBoolean("enabled")
                    if (!asyncDecisions) invalidateDecision()
                }
                "decideNavigation" ->
                    decisions.resolve(args.getLong("decisionId"), args.getBoolean("allow"))
                "evaluateJs" -> {
                    view.evaluateJavascript(args.getString("script")) {
                        request.resolveJson(it ?: "null")
                    }
                    return
                }
                "postMessage" -> {
                    val target = allowedOrigin(args.getString("targetOrigin"))
                    require(bridgeAvailable && target in origins)
                    view.postWebMessage(
                        android.webkit.WebMessage(args.getString("payload")),
                        Uri.parse(target),
                    )
                }
                else -> {
                    request.fail("Unknown WebView operation")
                    return
                }
            }
            request.resolve()
        }
    }
}
