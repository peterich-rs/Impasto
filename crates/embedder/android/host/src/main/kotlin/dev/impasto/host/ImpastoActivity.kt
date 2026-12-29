package dev.impasto.host

import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.res.Configuration
import android.graphics.Color
import android.os.Bundle
import android.os.FileObserver
import android.util.Log
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.fragment.app.FragmentActivity
import java.io.File
import java.io.IOException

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
    protected open fun registerPlugins(runtime: ImpastoRuntime) {}

    private var deliveredUrl: String? = null
    private var updateObserver: FileObserver? = null
    private var developmentUpdates: DevelopmentUpdates? = null
    @Volatile private var updateHandle: Long? = null
    private var developmentEnabled = false

    private fun isDebuggable() = applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE != 0

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
        )
        val requestedRenderer = if (isDebuggable()) {
            intent?.getStringExtra("impasto.renderer")
        } else {
            null
        }
        val backend = ImpastoGraphicsBackend.entries.firstOrNull { it.wireName == requestedRenderer }
            ?: ImpastoGraphicsBackend.AUTO
        val launchUrl = intent?.dataString
        deliveredUrl = launchUrl

        @Suppress("DEPRECATION")
        val retainedScript = lastCustomNonConfigurationInstance as? ImpastoScriptContext

        developmentEnabled = if (isDebuggable()) {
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
        val script = retainedScript ?: runtime.createScriptContext(
            ImpastoScriptContextConfig(
                script = intent?.getStringExtra("script"),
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
        super.onNewIntent(intent)
        setIntent(intent)
        deliveredUrl = intent.dataString
        impastoWindow?.let { win ->
            if (!win.dispatchNewIntent(intent)) win.openUrl(intent.dataString)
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
