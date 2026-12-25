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
import java.net.URI
import java.util.Collections
import java.util.UUID
import java.util.WeakHashMap
import java.util.concurrent.atomic.AtomicInteger
import org.json.JSONArray
import org.json.JSONException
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

internal class WebViewFailure(val code: String, override val message: String) :
    RuntimeException(message)

internal data class NavigationRuleSpec(
    val scheme: String?,
    val hostPattern: String?,
    val action: String,
)

internal object WebViewPolicy {
    val defaultAllowedSchemes = setOf("http", "https")
    val forbiddenLoadSchemes = setOf("javascript", "file", "content")

    fun validateLoadUrl(rawUrl: String, rules: List<NavigationRuleSpec>) {
        val trimmed = rawUrl.trim()
        if (trimmed.isEmpty()) {
            throw WebViewFailure("invalid-argument", "URL cannot be empty")
        }
        val parsed =
            try {
                URI(trimmed)
            } catch (_: Exception) {
                throw WebViewFailure("invalid-argument", "Malformed URL: $rawUrl")
            }
        val scheme = parsed.scheme?.lowercase()
        if (scheme.isNullOrEmpty()) {
            throw WebViewFailure("invalid-argument", "URL must include a scheme")
        }
        if (scheme in forbiddenLoadSchemes) {
            throw WebViewFailure("invalid-argument", "URL scheme '$scheme' is not allowed")
        }
        val host = parsed.host?.lowercase()
        if (scheme in defaultAllowedSchemes) {
            return
        }
        val explicitlyAllowed =
            rules.any { rule ->
                rule.action == "allow" &&
                    rule.scheme != null &&
                    rule.scheme.equals(scheme, ignoreCase = true) &&
                    matchesHostPattern(rule.hostPattern, host)
            }
        if (!explicitlyAllowed) {
            throw WebViewFailure(
                "invalid-argument",
                "URL scheme '$scheme' is not permitted by navigationRules",
            )
        }
    }

    fun validateBaseUrl(rawUrl: String?) {
        if (rawUrl.isNullOrBlank()) return
        val parsed =
            try {
                URI(rawUrl.trim())
            } catch (_: Exception) {
                throw WebViewFailure("invalid-argument", "Malformed baseUrl")
            }
        val scheme = parsed.scheme?.lowercase()
        if (scheme == null || scheme !in defaultAllowedSchemes) {
            throw WebViewFailure(
                "invalid-argument",
                "baseUrl scheme '${scheme ?: ""}' is not allowed",
            )
        }
    }

    fun matchesHostPattern(hostPattern: String?, actualHost: String?): Boolean {
        val pattern = hostPattern?.lowercase() ?: return true
        return pattern == actualHost ||
            (pattern.startsWith("*.") && actualHost?.endsWith(pattern.drop(1)) == true)
    }

    fun shouldBlockSharedClear(
        multiProfileSupported: Boolean,
        activeHostCount: Int,
        totalActiveSessions: Int,
        localSessionCount: Int,
    ): Boolean {
        if (multiProfileSupported) return false
        return activeHostCount > 1 || totalActiveSessions > localSessionCount
    }
}

object WebViewPlugin {
    private val activeHosts = Collections.synchronizedSet(Collections.newSetFromMap(WeakHashMap<ImpastoHost, Boolean>()))
    private val totalActiveSessions = AtomicInteger(0)

    internal fun dispatchGuarded(
        fail: (code: String, message: String) -> Unit,
        block: () -> Unit,
    ) {
        try {
            block()
        } catch (e: WebViewFailure) {
            fail(e.code, e.message)
        } catch (e: JSONException) {
            fail("invalid-argument", e.message ?: "Invalid JSON payload")
        } catch (e: IllegalArgumentException) {
            fail("invalid-argument", e.message ?: "Invalid argument")
        } catch (e: IllegalStateException) {
            fail("closed", e.message ?: "WebView is unavailable")
        } catch (e: RuntimeException) {
            fail("platform", e.message ?: "WebView operation failed")
        }
    }

    private fun dispatchGuarded(request: ImpastoNativeRequest, block: () -> Unit) {
        dispatchGuarded({ code, message -> request.fail(code, message) }, block)
    }

    @SuppressLint("RequiresFeature")
    private fun clearSharedDataGuarded(
        host: ImpastoHost,
        sessions: Map<Long, Session>,
        hostProfileName: String?,
        scope: String,
        request: ImpastoNativeRequest,
    ) {
        val multiProfile = hostProfileName != null
        val localCount = sessions.size
        if (
            WebViewPolicy.shouldBlockSharedClear(
                multiProfileSupported = multiProfile,
                activeHostCount = activeHosts.size,
                totalActiveSessions = totalActiveSessions.get(),
                localSessionCount = localCount,
            )
        ) {
            request.fail(
                "busy",
                "Cannot clear shared WebView data while other windows are active",
            )
            return
        }

        val cookieManager: CookieManager
        val webStorage: WebStorage
        if (hostProfileName != null) {
            val profile = ProfileStore.getInstance().getOrCreateProfile(hostProfileName)
            cookieManager = profile.cookieManager
            webStorage = profile.webStorage
            if (scope != "cookies") {
                val activeWindowViews = sessions.values.filter { !it.isIncognito }
                if (activeWindowViews.isNotEmpty()) {
                    activeWindowViews.forEach { it.view.clearCache(true) }
                } else {
                    val temporary = WebView(host.activity)
                    try {
                        WebViewCompat.setProfile(temporary, hostProfileName)
                        temporary.clearCache(true)
                    } finally {
                        temporary.destroy()
                    }
                }
            }
        } else {
            cookieManager = CookieManager.getInstance()
            webStorage = WebStorage.getInstance()
            if (scope != "cookies") {
                val temporary = WebView(host.activity)
                try {
                    temporary.clearCache(true)
                } finally {
                    temporary.destroy()
                }
            }
        }

        if (scope == "all") webStorage.deleteAllData()
        if (scope != "cache") {
            cookieManager.removeAllCookies { request.resolve() }
        } else {
            request.resolve()
        }
    }

    @SuppressLint("RequiresFeature")
    fun register(host: ImpastoHost) {
        val sessions = mutableMapOf<Long, Session>()
        var next = 0L
        val multiProfileSupported =
            WebViewFeature.isFeatureSupported(WebViewFeature.MULTI_PROFILE)
        val hostProfileName =
            if (multiProfileSupported) "impasto-host-${UUID.randomUUID()}" else null
        activeHosts.add(host)

        fun hostCookieManager(): CookieManager =
            if (hostProfileName != null) {
                ProfileStore.getInstance().getOrCreateProfile(hostProfileName).cookieManager
            } else {
                CookieManager.getInstance()
            }

        host.registerNativePlugin(
            namespace,
            detach = {
                val closedCount = sessions.size
                sessions.values.forEach(Session::close)
                sessions.clear()
                totalActiveSessions.addAndGet(-closedCount)
                activeHosts.remove(host)
                hostProfileName?.let {
                    try {
                        ProfileStore.getInstance().deleteProfile(it)
                    } catch (_: RuntimeException) {
                        // Best-effort cleanup during window detach.
                    }
                }
                null
            },
        ) { request ->
            dispatchGuarded(request) {
                val input = JSONObject(request.payload)
                if (request.operation.startsWith("@impasto/events/")) {
                    val id =
                        input.optString("topic").removePrefix("$namespace/events-").toLongOrNull()
                    sessions[id]?.listen(request.operation.endsWith("/start"))
                    request.resolve()
                    return@dispatchGuarded
                }
                val action = request.operation.removePrefix("$namespace/")
                when (action) {
                    "create" -> {
                        if (input.optBoolean("incognito") && !multiProfileSupported) {
                            request.fail("unsupported", "Isolated WebView profiles are unavailable")
                            return@dispatchGuarded
                        }
                        val session = Session(host, ++next, input, hostProfileName)
                        try {
                            session.install()
                            sessions[next] = session
                            totalActiveSessions.incrementAndGet()
                            val result =
                                JSONObject()
                                    .fields(
                                        "id" to next,
                                        "bridgeAvailable" to session.bridgeAvailable,
                                    )
                            if (!request.resolveJson(result)) {
                                sessions.remove(next)
                                totalActiveSessions.decrementAndGet()
                                session.close()
                            }
                        } catch (e: RuntimeException) {
                            session.close()
                            throw e
                        }
                    }
                    "getCookies" -> {
                        val url = input.getString("url")
                        WebViewPolicy.validateLoadUrl(url, emptyList())
                        val cookies = JSONArray()
                        hostCookieManager().getCookie(url)?.split(';')?.forEach {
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
                        val url = input.getString("url")
                        WebViewPolicy.validateLoadUrl(url, emptyList())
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
                        hostCookieManager().setCookie(url, cookie) { ok ->
                            if (ok) request.resolve()
                            else request.fail("invalid-argument", "Cookie was rejected")
                        }
                    }
                    "clearData" -> {
                        val scope = input.getString("scope")
                        if (scope !in setOf("cookies", "cache", "all")) {
                            throw WebViewFailure("invalid-argument", "Invalid clearData scope: $scope")
                        }
                        clearSharedDataGuarded(host, sessions, hostProfileName, scope, request)
                    }
                    else -> {
                        val id = input.getLong("id")
                        val session = sessions[id]
                        if (session == null) {
                            request.fail("closed", "WebView closed")
                        } else if (action == "dispose") {
                            sessions.remove(id)
                            totalActiveSessions.decrementAndGet()
                            session.close()
                            request.resolve()
                        } else {
                            session.handle(
                                action,
                                input.optJSONObject("args") ?: JSONObject(),
                                request,
                            )
                        }
                    }
                }
            }
        }
    }

    private class Session(
        val host: ImpastoHost,
        val id: Long,
        val options: JSONObject,
        hostProfileName: String?,
    ) {
        val origins = options.optJSONArray("allowedOrigins").strings().map(::allowedOrigin).toSet()
        val rules = options.optJSONArray("navigationRules").objects()
        val ruleSpecs =
            rules.map {
                NavigationRuleSpec(
                    scheme = it.text("scheme"),
                    hostPattern = it.text("hostPattern"),
                    action = it.getString("action"),
                )
            }
        val isIncognito = options.optBoolean("incognito")
        val privateProfile =
            if (isIncognito) "impasto-private-${UUID.randomUUID()}" else null
        val assignedProfile = privateProfile ?: hostProfileName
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

        private fun validateLoadUri(rawUrl: String): Uri {
            WebViewPolicy.validateLoadUrl(rawUrl, ruleSpecs)
            return Uri.parse(rawUrl.trim())
        }

        @SuppressLint("SetJavaScriptEnabled", "RequiresFeature")
        fun install() {
            assignedProfile?.let { WebViewCompat.setProfile(view, it) }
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
                        val scheme = uri.scheme?.lowercase()
                        if (scheme in WebViewPolicy.forbiddenLoadSchemes) {
                            return true
                        }
                        rule(uri)?.let {
                            return it != "allow"
                        }
                        if (scheme !in WebViewPolicy.defaultAllowedSchemes) {
                            return true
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
            registered =
                host.view.registerPlatformView(
                    kind,
                    object : PlatformViewFactory {
                        override fun create(context: android.content.Context) = view

                        override fun prefersSceneCompositing() =
                            options.text("androidComposition") == "scene"
                    },
                )
            check(registered)
            options.text("initialUrl")?.let {
                val uri = validateLoadUri(it)
                if (accept(uri)) view.loadUrl(uri.toString())
            }
        }

        private fun rule(uri: Uri): String? {
            val rule =
                rules.firstOrNull {
                    val scheme = it.text("scheme")
                    val actual = uri.host?.lowercase()
                    (scheme == null || scheme.equals(uri.scheme, ignoreCase = true)) &&
                        WebViewPolicy.matchesHostPattern(it.text("hostPattern"), actual)
                } ?: return null
            val action = rule.getString("action")
            if (action == "intercept") emit("intercept", "url" to uri.toString())
            return action
        }

        private fun accept(uri: Uri) = rule(uri).let { it == null || it == "allow" }

        fun invalidateDecision() = decisions.cancel()

        @SuppressLint("RequiresFeature")
        fun close() {
            invalidateDecision()
            if (registered) host.view.unregisterPlatformView(kind)
            if (bridgeAvailable) WebViewCompat.removeWebMessageListener(view, "impastoBridge")
            view.stopLoading()
            view.destroy()
            privateProfile?.let { ProfileStore.getInstance().deleteProfile(it) }
        }

        fun handle(action: String, args: JSONObject, request: ImpastoNativeRequest) {
            when (action) {
                "lifecycle" -> if (args.getBoolean("paused")) view.onPause() else view.onResume()
                "loadUrl" -> {
                    invalidateDecision()
                    val url = args.getString("url")
                    val uri = validateLoadUri(url)
                    val headers =
                        args.optJSONArray("headers").objects().associate {
                            it.getString("name") to it.getString("value")
                        }
                    if (accept(uri)) view.loadUrl(uri.toString(), headers)
                }
                "loadHtml" -> {
                    invalidateDecision()
                    val baseUrl = args.text("baseUrl")
                    WebViewPolicy.validateBaseUrl(baseUrl)
                    view.loadDataWithBaseURL(
                        baseUrl,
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
                    request.fail("invalid-argument", "Unknown WebView operation")
                    return
                }
            }
            request.resolve()
        }
    }
}
