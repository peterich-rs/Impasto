package dev.impasto.host

import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.res.Configuration
import android.graphics.Color
import android.net.Uri
import android.os.Bundle
import android.os.FileObserver
import android.util.Log
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.fragment.app.FragmentActivity
import java.io.File
import java.io.IOException
import java.net.URI
import java.util.Locale

internal object LaunchIntentPolicy {
    const val MAX_URL_BYTES = 8192

    private val FORBIDDEN_SCHEMES = setOf(
        "javascript",
        "file",
        "content",
        "data",
        "blob",
        "vbscript",
        "about",
        "intent",
        "android-app",
    )

    private val SCHEME_PATTERN = Regex("^[A-Za-z][A-Za-z0-9+.-]*$")

    private fun isRustWhitespace(ch: Char): Boolean =
        ch.isWhitespace() || ch == '\u0085' || ch == '\u00A0' || ch == '\u2007' || ch == '\u202F'

    private fun isValidPort(port: String): Boolean {
        if (port.isEmpty()) return true
        if (!port.all { it in '0'..'9' }) return false
        val value = port.toIntOrNull() ?: return false
        return value in 0..65535
    }

    private fun isValidIpv4(host: String): Boolean {
        val parts = host.split('.')
        if (parts.size != 4) return false
        return parts.all { part ->
            if (part.isEmpty() || part.length > 3 || !part.all { it in '0'..'9' }) return false
            if (part.length > 1 && part[0] == '0') return false
            val value = part.toIntOrNull() ?: return false
            value in 0..255
        }
    }

    private fun isValidIpv6Groups(segment: String): Int? {
        if (segment.isEmpty()) return 0
        val parts = segment.split(':')
        var count = 0
        for ((index, part) in parts.withIndex()) {
            if (part.isEmpty()) return null
            if (part.contains('.')) {
                if (index != parts.lastIndex || !isValidIpv4(part)) return null
                count += 2
            } else {
                if (part.length > 4 || !part.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' }) {
                    return null
                }
                count += 1
            }
        }
        return count
    }

    private fun isValidIpv6(raw: String): Boolean {
        if (raw.isEmpty()) return false
        val compressIndex = raw.indexOf("::")
        if (compressIndex >= 0) {
            if (raw.indexOf("::", compressIndex + 2) >= 0) return false
            val left = raw.substring(0, compressIndex)
            val right = raw.substring(compressIndex + 2)
            val leftCount = isValidIpv6Groups(left) ?: return false
            val rightCount = isValidIpv6Groups(right) ?: return false
            return leftCount + rightCount < 8
        }
        return isValidIpv6Groups(raw) == 8
    }

    private fun hasHttpHost(uri: URI, afterScheme: String): Boolean {
        if (uri.rawAuthority == null) return false
        if (!afterScheme.startsWith("//")) return false
        val rest = afterScheme.substring(2)
        val delimIndex = rest.indexOfFirst { it == '/' || it == '\\' || it == '?' || it == '#' }
        if (delimIndex >= 0 && rest[delimIndex] == '\\') return false
        val authority = if (delimIndex >= 0) rest.substring(0, delimIndex) else rest
        if (authority.isEmpty()) return false
        val hostPort = authority.substringAfterLast('@')
        if (hostPort.startsWith('[')) {
            val close = hostPort.indexOf(']')
            if (close <= 1) return false
            if (!isValidIpv6(hostPort.substring(1, close))) return false
            val suffix = hostPort.substring(close + 1)
            return suffix.isEmpty() || (suffix.startsWith(':') && isValidPort(suffix.substring(1)))
        }
        if (hostPort.contains('[') || hostPort.contains(']')) return false
        val colon = hostPort.indexOf(':')
        val host = if (colon >= 0) hostPort.substring(0, colon) else hostPort
        if (host.isEmpty() || host.any { isRustWhitespace(it) || it == '\\' }) return false
        if (colon >= 0) {
            val port = hostPort.substring(colon + 1)
            if (port.contains(':') || !isValidPort(port)) return false
        }
        return true
    }

    fun debugOnlyExtra(debuggable: Boolean, value: String?): String? =
        if (debuggable) value else null

    fun sanitizeDeepLink(raw: String?, allowedSchemes: Set<String>? = null): String? {
        if (raw.isNullOrEmpty()) return null
        if (raw.toByteArray(Charsets.UTF_8).size > MAX_URL_BYTES) return null
        if (isRustWhitespace(raw.first()) || isRustWhitespace(raw.last())) return null
        if (raw.contains('\\')) return null
        if (raw.codePoints().anyMatch(Character::isISOControl)) return null
        val colon = raw.indexOf(':')
        if (colon <= 0) return null
        val rawScheme = raw.substring(0, colon)
        if (!SCHEME_PATTERN.matches(rawScheme)) return null
        val scheme = rawScheme.lowercase(Locale.ROOT)
        if (scheme in FORBIDDEN_SCHEMES) return null
        val uri = runCatching { URI(raw) }.getOrNull() ?: return null
        if (uri.scheme?.equals(rawScheme, ignoreCase = true) != true) return null
        if ((scheme == "http" || scheme == "https") && !hasHttpHost(uri, raw.substring(colon + 1))) {
            return null
        }
        if (allowedSchemes != null && allowedSchemes.none { it.equals(scheme, ignoreCase = true) }) {
            return null
        }
        return raw
    }
}

/** Thin Activity shell over [ImpastoRuntime] + [ImpastoWindow] + [ImpastoSurface] + [ImpastoScriptContext]. */
open class ImpastoActivity : FragmentActivity() {
    protected var impastoRuntime: ImpastoRuntime? = null
        private set
    protected var impastoWindow: ImpastoWindow? = null
        private set
    protected var impastoSurface: ImpastoSurface? = null
        private set
    protected var impastoScriptContext: ImpastoScriptContext? = null
        private set

    protected open val platformViewFactories: Map<String, PlatformViewFactory> = emptyMap()
    protected open val allowedDeepLinkSchemes: Set<String>? = null
    protected open fun registerPlugins(runtime: ImpastoRuntime) {}

    private var deliveredUrl: String? = null
    private var updateObserver: FileObserver? = null
    private var developmentUpdates: DevelopmentUpdates? = null
    @Volatile private var updateHandle: Long? = null
    private var developmentEnabled = false

    private fun isDebuggable() = applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE != 0

    private fun sanitizeIncomingIntent(source: Intent): Pair<Intent, String?> {
        val rawData = source.dataString
        val sanitizedUrl = LaunchIntentPolicy.sanitizeDeepLink(
            rawData,
            allowedDeepLinkSchemes,
        )
        if (rawData != null && sanitizedUrl == null) {
            return Intent(source).apply { setDataAndType(null, source.type) } to null
        }
        if (sanitizedUrl != null) {
            return Intent(source).apply { setDataAndType(Uri.parse(sanitizedUrl), source.type) } to sanitizedUrl
        }
        return source to null
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        val rawIntent = intent
        val (safeIntent, launchUrl) = rawIntent?.let(::sanitizeIncomingIntent) ?: (null to null)
        if (safeIntent != null && safeIntent !== rawIntent) {
            setIntent(safeIntent)
        }
        val activeIntent = safeIntent ?: rawIntent
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
        )
        val debuggable = isDebuggable()
        val requestedRenderer = LaunchIntentPolicy.debugOnlyExtra(
            debuggable,
            activeIntent?.getStringExtra("impasto.renderer"),
        )
        val backend = ImpastoGraphicsBackend.entries.firstOrNull { it.wireName == requestedRenderer }
            ?: ImpastoGraphicsBackend.AUTO
        deliveredUrl = launchUrl

        @Suppress("DEPRECATION")
        val retainedScript = lastCustomNonConfigurationInstance as? ImpastoScriptContext

        developmentEnabled = if (debuggable) {
            val session = runCatching { File(filesDir, "impasto-debug/session").readLines() }.getOrNull()
            val token = session?.getOrNull(0)
            token != null && TOKEN.matches(token) &&
                NativeBridge.nativePrepareDevelopment(token, cacheDir.path, session?.getOrNull(1) == "1")
        } else {
            false
        }

        val runtime = ImpastoRuntime.default(
            applicationContext,
            ImpastoRuntimeConfig(graphicsBackend = backend),
        )
        impastoRuntime = runtime
        registerPlugins(runtime)

        val window = ImpastoWindow.forActivity(
            this,
            this,
            runtime,
            ImpastoWindowConfig(backDispatcher = onBackPressedDispatcher),
        )
        impastoWindow = window

        val surface = window.createSurface(
            ImpastoSurfaceConfig(
                restorationId = "main",
                platformViewFactories = platformViewFactories,
                onFirstFrameSubmitted = {
                    reportFullyDrawn()
                    startDevelopment()
                },
                onExit = ::finish,
            ),
        )
        impastoSurface = surface

        val effectiveLaunchUrl = launchUrl.takeUnless {
            retainedScript != null && it == savedInstanceState?.getString(DELIVERED_URL)
        }
        val requestedScript = LaunchIntentPolicy.debugOnlyExtra(
            debuggable,
            activeIntent?.getStringExtra("script"),
        )
        val script = retainedScript ?: runtime.createScriptContext(
            ImpastoScriptContextConfig(
                script = requestedScript,
                launchUrl = effectiveLaunchUrl,
            ),
        )
        impastoScriptContext = script
        script.prepare { result ->
            if (result.isFailure) {
                if (!isFinishing && !isDestroyed) finish()
                return@prepare
            }
            val currentSurface = impastoSurface
            if (isDestroyed || isFinishing || currentSurface !== surface || impastoScriptContext !== script) {
                return@prepare
            }
            val generation = currentSurface.attachScript(
                script,
                restoreFromSurfaceState = retainedScript == null,
            )
            if (generation == 0L) {
                Log.e("Impasto", "Failed to attach prepared ImpastoScriptContext to surface")
                finish()
                return@prepare
            }
            if (retainedScript != null && effectiveLaunchUrl != null) {
                window.openUrl(effectiveLaunchUrl)
            }
        }

        setContentView(surface.view)
    }

    override fun onNewIntent(intent: Intent) {
        val rawData = intent.dataString
        val (safeIntent, incomingUrl) = sanitizeIncomingIntent(intent)
        super.onNewIntent(safeIntent)
        deliveredUrl = incomingUrl
        setIntent(safeIntent)
        if (rawData != null && incomingUrl == null) {
            return
        }
        impastoWindow?.let { win ->
            if (!win.dispatchNewIntent(safeIntent) && incomingUrl != null) {
                win.openUrl(incomingUrl)
            }
        }
    }

    @Deprecated("Use the Activity Result API for new plugins")
    @Suppress("DEPRECATION")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (impastoWindow?.dispatchActivityResult(requestCode, resultCode, data) != true) {
            super.onActivityResult(requestCode, resultCode, data)
        }
    }

    @Deprecated("Use the Activity Result API for new plugins")
    @Suppress("DEPRECATION")
    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<String>,
        grantResults: IntArray,
    ) {
        if (impastoWindow?.dispatchRequestPermissionsResult(requestCode, permissions, grantResults) != true) {
            super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        }
    }

    @Suppress("DEPRECATION")
    private fun startDevelopment() {
        if (!developmentEnabled || updateHandle != null) return
        val handle = impastoSurface?.handle ?: return
        if (handle == 0L) return
        updateHandle = handle
        val port = NativeBridge.nativeStartDevelopment(handle, packageName)
        if (port != 0) {
            developmentUpdates = try {
                DevelopmentUpdates(packageName, port)
            } catch (error: IOException) {
                Log.w("Impasto", "Could not open the ADB development socket", error)
                null
            }
        }
        val directory = File(filesDir, "impasto-debug")
        fun submit(path: String) {
            if (!path.startsWith("request-")) return
            val revision = path.removePrefix("request-").toLongOrNull() ?: return
            updateHandle?.let { NativeBridge.nativeDevelopmentFile(it, revision) }
        }
        updateObserver = object : FileObserver(directory.path, FileObserver.MOVED_TO) {
            override fun onEvent(event: Int, path: String?) {
                if (path != null) submit(path)
            }
        }.also { it.startWatching() }
        directory.list()?.forEach(::submit)
    }

    override fun onSaveInstanceState(outState: Bundle) {
        outState.putString(DELIVERED_URL, deliveredUrl)
        super.onSaveInstanceState(outState)
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        impastoWindow?.configurationChanged()
    }

    @Suppress("DEPRECATION")
    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        impastoRuntime?.trimMemory(ImpastoMemoryPressureLevel.fromAndroidTrimLevel(level))
    }

    @Deprecated("Android dispatches memory pressure through onTrimMemory")
    @Suppress("DEPRECATION")
    override fun onLowMemory() {
        super.onLowMemory()
        impastoRuntime?.trimMemory(ImpastoMemoryPressureLevel.CRITICAL)
    }

    @Deprecated("Activity retains the script context across configuration changes")
    override fun onRetainCustomNonConfigurationInstance(): Any? {
        val surface = impastoSurface ?: return null
        val detached = surface.detachScript(keepSnapshot = true) ?: return null
        impastoScriptContext = null
        return detached
    }

    override fun onDestroy() {
        val handle = updateHandle
        updateHandle = null
        developmentUpdates?.close()
        if (handle != null) NativeBridge.nativeStopDevelopment(handle)
        developmentUpdates = null
        updateObserver?.stopWatching()
        updateObserver = null
        impastoSurface?.close()
        impastoSurface = null
        impastoWindow?.close()
        impastoWindow = null
        impastoScriptContext?.close()
        impastoScriptContext = null
        impastoRuntime = null
        super.onDestroy()
    }

    private companion object {
        val TOKEN = Regex("[a-f0-9]{64}")
        const val DELIVERED_URL = "dev.impasto.delivered_url"
    }
}
