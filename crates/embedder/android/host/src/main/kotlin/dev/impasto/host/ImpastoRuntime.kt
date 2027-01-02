package dev.impasto.host

import android.app.Activity
import android.content.ComponentCallbacks2
import android.content.Context
import android.content.Intent
import android.os.Environment
import android.os.Handler
import android.os.Looper
import androidx.activity.OnBackPressedDispatcher
import androidx.annotation.Keep
import androidx.lifecycle.LifecycleOwner
import org.json.JSONObject

enum class ImpastoGraphicsBackend(internal val wireName: String) {
    AUTO("auto"),
    VULKAN("vulkan"),
    GLES("gles"),
}

sealed interface ImpastoScriptExecutionPolicy {
    data object MainInteractive : ImpastoScriptExecutionPolicy
    data class BackgroundPool(val maxLanes: Int = 1) : ImpastoScriptExecutionPolicy
}

sealed interface ImpastoScriptEvictionPolicy {
    data object Never : ImpastoScriptEvictionPolicy
    data class Lru(val maxBackgroundContexts: Int = 0) : ImpastoScriptEvictionPolicy
}

enum class ImpastoMemoryPressureLevel(internal val wireCode: Int) {
    MODERATE(0),
    BACKGROUND(1),
    CRITICAL(2);

    companion object {
        @Suppress("DEPRECATION")
        fun fromAndroidTrimLevel(level: Int): ImpastoMemoryPressureLevel = when {
            level >= ComponentCallbacks2.TRIM_MEMORY_COMPLETE -> CRITICAL
            level >= ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN -> BACKGROUND
            level in ComponentCallbacks2.TRIM_MEMORY_RUNNING_CRITICAL until ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN ->
                CRITICAL
            else -> MODERATE
        }
    }
}

enum class ImpastoSnapshotTier(internal val wireCode: Int) {
    NONE(0),
    GPU_IMAGE(1),
    BITMAP_05X(2),
    BACKDROP_ONLY(3);

    internal companion object {
        fun fromWire(code: Int): ImpastoSnapshotTier =
            entries.firstOrNull { it.wireCode == code } ?: NONE
    }
}

enum class ImpastoScriptContextState(internal val wireCode: Int) {
    CREATED(0),
    PREPARING(1),
    READY(2),
    ATTACHED(3),
    DETACHED(4),
    FAILED(5),
    DISPOSED(6);

    internal companion object {
        fun fromWire(code: Int): ImpastoScriptContextState =
            entries.firstOrNull { it.wireCode == code } ?: DISPOSED
    }
}

data class ImpastoRuntimeConfig(
    val executionPolicy: ImpastoScriptExecutionPolicy = ImpastoScriptExecutionPolicy.MainInteractive,
    val evictionPolicy: ImpastoScriptEvictionPolicy = ImpastoScriptEvictionPolicy.Never,
    val graphicsBackend: ImpastoGraphicsBackend = ImpastoGraphicsBackend.AUTO,
    val documentDir: String? = null,
    val cacheDir: String? = null,
    val downloadsDir: String? = null,
)

data class ImpastoWindowConfig(
    val backDispatcher: OnBackPressedDispatcher? = null,
)

data class ImpastoSurfaceConfig(
    val backdropArgb: Int = 0,
    val sharedStateGroup: SharedStateGroup? = null,
    val restoredState: String? = null,
    val restorationId: String? = null,
    val platformViewFactories: Map<String, PlatformViewFactory> = emptyMap(),
    val onFirstFrameSubmitted: () -> Unit = {},
    val onExit: () -> Unit = {},
)

data class ImpastoScriptContextConfig(
    val script: String? = null,
    val launchUrl: String? = null,
    val sharedStateGroup: SharedStateGroup? = null,
)

/** Echo-free shared state channel across multiple windows / surfaces / scripts. */
class SharedStateGroup internal constructor(
    internal val runtime: ImpastoRuntime,
    internal var handle: Long,
) : AutoCloseable {
    override fun close() {
        check(Looper.myLooper() == Looper.getMainLooper())
        val h = handle
        if (h == 0L) return
        handle = 0L
        runtime.unregisterSharedStateGroup(this)
        NativeBridge.nativeCloseSharedStateGroup(h)
    }
}

/** Independent QuickJS + UI tree execution context that can prepare without a Window/Surface. */
class ImpastoScriptContext internal constructor(
    internal val runtime: ImpastoRuntime,
    config: ImpastoScriptContextConfig,
) : AutoCloseable {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val readyListeners = mutableListOf<(Result<Unit>) -> Unit>()
    private var prepared = false
    private var readyResult: Result<Unit>? = null

    @Keep
    private inner class Callback {
        fun onScriptReady(status: Int) {
            mainHandler.post {
                if (handle == 0L) return@post
                val result = if (status == 0) {
                    Result.success(Unit)
                } else {
                    Result.failure(IllegalStateException("Impasto script failed to prepare (status=$status)"))
                }
                readyResult = result
                val listeners = readyListeners.toList()
                readyListeners.clear()
                for (listener in listeners) {
                    listener(result)
                }
            }
        }
    }

    internal var handle: Long = NativeBridge.nativeCreateScriptContext(
        runtime.handle,
        Callback(),
        config.script,
        config.launchUrl,
        config.sharedStateGroup?.handle ?: 0L,
    )
        private set

    init {
        check(handle != 0L) { "Failed to create native ImpastoScriptContext" }
    }

    val state: ImpastoScriptContextState
        get() = if (handle == 0L) {
            ImpastoScriptContextState.DISPOSED
        } else {
            ImpastoScriptContextState.fromWire(NativeBridge.nativeScriptState(handle))
        }

    fun prepare(onReady: ((Result<Unit>) -> Unit)? = null) {
        check(Looper.myLooper() == Looper.getMainLooper())
        if (handle == 0L) {
            onReady?.invoke(Result.failure(IllegalStateException("ImpastoScriptContext is closed")))
            return
        }
        val finished = readyResult
        if (finished != null) {
            onReady?.invoke(finished)
            return
        }
        if (onReady != null) {
            readyListeners += onReady
        }
        if (!prepared) {
            prepared = true
            NativeBridge.nativePrepareScriptContext(handle)
        }
    }

    fun runGc() {
        val h = handle
        if (h != 0L) NativeBridge.nativeRunScriptGc(h)
    }

    override fun close() {
        check(Looper.myLooper() == Looper.getMainLooper())
        val h = handle
        if (h == 0L) return
        handle = 0L
        runtime.unregisterScriptContext(this)
        val listeners = readyListeners.toList()
        readyListeners.clear()
        val error = Result.failure<Unit>(IllegalStateException("ImpastoScriptContext closed"))
        for (listener in listeners) {
            listener(error)
        }
        NativeBridge.nativeCloseScriptContext(h)
    }
}

/** Process-embeddable Impasto runtime owning shared raster, fonts, images, plugins, and lanes. */
class ImpastoRuntime private constructor(
    val applicationContext: Context,
    config: ImpastoRuntimeConfig,
) : AutoCloseable {
    fun interface ActivityResultListener {
        fun onResult(requestCode: Int, resultCode: Int, data: Intent?): Boolean
    }

    fun interface RequestPermissionsResultListener {
        fun onResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray): Boolean
    }

    fun interface NewIntentListener {
        fun onNewIntent(intent: Intent): Boolean
    }

    fun interface WindowLifecycleListener {
        fun onWindowChanged(window: ImpastoWindow, attached: Boolean)
    }

    private class NativePlugin(
        val handle: (ImpastoNativeRequest) -> Unit,
        val hasPendingState: () -> Boolean,
        val detach: (Boolean) -> Any?,
    )

    private val mainHandler = Handler(Looper.getMainLooper())
    private val windows = linkedSetOf<ImpastoWindow>()
    private val scripts = linkedSetOf<ImpastoScriptContext>()
    private val sharedStateGroups = linkedSetOf<SharedStateGroup>()
    private val nativePlugins = linkedMapOf<String, NativePlugin>()
    private val retainedPluginState = linkedMapOf<String, Any>()
    private val platformViewFactories = linkedMapOf<String, PlatformViewFactory>()
    private val activityResults = linkedSetOf<ActivityResultListener>()
    private val permissionResults = linkedSetOf<RequestPermissionsResultListener>()
    private val newIntents = linkedSetOf<NewIntentListener>()
    private val windowListeners = linkedSetOf<WindowLifecycleListener>()

    var activeWindow: ImpastoWindow? = null
        private set

    val activeActivity: Activity?
        get() = activeWindow?.activity ?: windows.firstOrNull()?.activity

    val activeView: ImpastoView?
        get() = activeWindow?.primaryView ?: windows.firstOrNull()?.primaryView

    internal val hasRetainablePluginState: Boolean
        get() = nativePlugins.values.any { it.hasPendingState() }

    @Keep
    private inner class Callback {
        fun dispatchNativeRequest(id: Long, operation: String, payload: String): Boolean {
            val owner = handle
            return owner != 0L && mainHandler.post {
                if (handle == owner) {
                    dispatchNativeRequest(id, operation, payload, window = null)
                } else {
                    NativeBridge.nativeRuntimePlatformResult(owner, id, null, "ImpastoRuntime is closed")
                }
            }
        }
    }

    @Volatile
    internal var handle: Long = 0L
        private set

    val isClosed: Boolean get() = handle == 0L

    init {
        check(Looper.myLooper() == Looper.getMainLooper())
        val (execCode, maxLanes) = when (val policy = config.executionPolicy) {
            ImpastoScriptExecutionPolicy.MainInteractive -> 0 to 1
            is ImpastoScriptExecutionPolicy.BackgroundPool -> 1 to policy.maxLanes.coerceAtLeast(1)
        }
        val (evictCode, maxBg) = when (val policy = config.evictionPolicy) {
            ImpastoScriptEvictionPolicy.Never -> 0 to 0
            is ImpastoScriptEvictionPolicy.Lru -> 1 to policy.maxBackgroundContexts.coerceAtLeast(0)
        }
        val docDir = config.documentDir ?: applicationContext.filesDir.absolutePath
        val cacheDir = config.cacheDir ?: applicationContext.cacheDir.absolutePath
        val downloadsDir = config.downloadsDir
            ?: applicationContext.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS)?.absolutePath
        handle = NativeBridge.nativeCreateRuntime(
            Callback(),
            applicationContext.assets,
            docDir,
            cacheDir,
            downloadsDir,
            config.graphicsBackend.wireName,
            execCode,
            maxLanes,
            evictCode,
            maxBg,
        )
        check(handle != 0L) { "Failed to create native ImpastoRuntime" }
    }

    fun createSharedStateGroup(): SharedStateGroup {
        check(Looper.myLooper() == Looper.getMainLooper() && handle != 0L)
        val groupHandle = NativeBridge.nativeCreateSharedStateGroup(handle)
        check(groupHandle != 0L) { "Failed to create native SharedStateGroup" }
        return SharedStateGroup(this, groupHandle).also { sharedStateGroups += it }
    }

    fun createWindow(
        activity: Activity,
        owner: LifecycleOwner,
        config: ImpastoWindowConfig = ImpastoWindowConfig(),
    ): ImpastoWindow {
        check(Looper.myLooper() == Looper.getMainLooper() && handle != 0L)
        val win = ImpastoWindow(this, activity, owner, config)
        windows += win
        if (activeWindow == null) activeWindow = win
        for (listener in windowListeners.toList()) {
            listener.onWindowChanged(win, true)
        }
        return win
    }

    fun createScriptContext(
        config: ImpastoScriptContextConfig = ImpastoScriptContextConfig(),
    ): ImpastoScriptContext {
        check(Looper.myLooper() == Looper.getMainLooper() && handle != 0L)
        return ImpastoScriptContext(this, config).also { scripts += it }
    }

    fun openUrl(url: String): Boolean {
        val safeUrl = LaunchIntentPolicy.sanitizeDeepLink(url) ?: return false
        val h = handle
        return h != 0L && NativeBridge.nativeRuntimeOpenUrl(h, safeUrl)
    }

    fun trimMemory(level: ImpastoMemoryPressureLevel) {
        val h = handle
        if (h != 0L) NativeBridge.nativeRuntimeTrimMemory(h, level.wireCode)
    }

    fun hasNativePlugin(name: String): Boolean = name in nativePlugins

    fun registerNativePlugin(
        name: String,
        hasPendingState: () -> Boolean = { false },
        detach: (Boolean) -> Any? = { null },
        handle: (ImpastoNativeRequest) -> Unit,
    ) {
        check(Looper.myLooper() == Looper.getMainLooper())
        check(this.handle != 0L) { "ImpastoRuntime is closed" }
        if (name in nativePlugins) return
        nativePlugins[name] = NativePlugin(handle, hasPendingState, detach)
    }

    fun registerPlatformViewFactory(kind: String, factory: PlatformViewFactory) {
        check(Looper.myLooper() == Looper.getMainLooper())
        platformViewFactories[kind] = factory
        for (win in windows) {
            win.registerPlatformViewFactory(kind, factory)
        }
    }

    fun unregisterPlatformViewFactory(kind: String) {
        check(Looper.myLooper() == Looper.getMainLooper())
        platformViewFactories.remove(kind)
        for (win in windows) {
            win.unregisterPlatformViewFactory(kind)
        }
    }

    internal fun snapshotPlatformViewFactories(): Map<String, PlatformViewFactory> =
        platformViewFactories.toMap()

    fun takeRetainedPluginState(name: String): Any? = retainedPluginState.remove(name)

    fun addActivityResultListener(listener: ActivityResultListener): AutoCloseable =
        listen(activityResults, listener)

    fun addRequestPermissionsResultListener(listener: RequestPermissionsResultListener): AutoCloseable =
        listen(permissionResults, listener)

    fun addNewIntentListener(listener: NewIntentListener): AutoCloseable =
        listen(newIntents, listener)

    fun addWindowLifecycleListener(listener: WindowLifecycleListener): AutoCloseable =
        listen(windowListeners, listener)

    private fun <T> listen(listeners: MutableSet<T>, listener: T): AutoCloseable {
        check(Looper.myLooper() == Looper.getMainLooper())
        check(handle != 0L) { "ImpastoRuntime is closed" }
        listeners.add(listener)
        return AutoCloseable {
            check(Looper.myLooper() == Looper.getMainLooper())
            listeners.remove(listener)
        }
    }

    internal fun dispatchActivityResult(requestCode: Int, resultCode: Int, data: Intent?): Boolean =
        activityResults.toList().any { it.onResult(requestCode, resultCode, data) }

    internal fun dispatchRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray,
    ): Boolean = permissionResults.toList().any { it.onResult(requestCode, permissions, grantResults) }

    internal fun dispatchNewIntent(intent: Intent): Boolean =
        newIntents.toList().any { it.onNewIntent(intent) }

    fun isNativeRequestPending(id: Long): Boolean {
        val h = handle
        if (h != 0L && NativeBridge.nativeRuntimePlatformPending(h, id)) return true
        return windows.any { it.isNativeRequestPending(id) }
    }

    fun completeNativeRequest(id: Long, payload: String? = null, error: String? = null): Boolean {
        val h = handle
        if (h != 0L && NativeBridge.nativeRuntimePlatformResult(h, id, payload, error)) return true
        return windows.any { it.completeNativeRequest(id, payload, error) }
    }

    fun emitPluginEvent(topic: String, payload: String): Boolean {
        val h = handle
        val deliveredRuntime = h != 0L && NativeBridge.nativeRuntimePlatformEvent(h, topic, payload)
        var deliveredWindow = false
        for (win in windows.toList()) {
            if (win.emitPluginEvent(topic, payload)) {
                deliveredWindow = true
            }
        }
        return deliveredRuntime || deliveredWindow
    }

    internal fun dispatchNativeRequest(
        id: Long,
        operation: String,
        payload: String,
        window: ImpastoWindow?,
    ) {
        val pending = window?.isNativeRequestPending(id) ?: isNativeRequestPending(id)
        if (!pending) return
        val request = ImpastoNativeRequest(id, operation, payload, this, window)
        try {
            val namespace =
                if (operation == "@impasto/events/start" || operation == "@impasto/events/stop") {
                    JSONObject(payload).optString("topic").substringBeforeLast('/')
                } else {
                    operation.substringBeforeLast('/')
                }
            val plugin = nativePlugins[namespace]
            if (plugin == null) {
                request.fail("No platform plugin handles $operation")
            } else {
                plugin.handle(request)
            }
        } catch (error: Exception) {
            request.fail("Platform request failed (${error.javaClass.simpleName})")
        }
    }

    internal fun markWindowActive(window: ImpastoWindow) {
        if (window in windows) activeWindow = window
    }

    internal fun unregisterWindow(window: ImpastoWindow) {
        if (!windows.remove(window)) return
        if (activeWindow === window) {
            activeWindow = windows.firstOrNull()
        }
        for (listener in windowListeners.toList()) {
            listener.onWindowChanged(window, false)
        }
    }

    internal fun unregisterScriptContext(script: ImpastoScriptContext) {
        scripts.remove(script)
    }

    internal fun unregisterSharedStateGroup(group: SharedStateGroup) {
        sharedStateGroups.remove(group)
    }

    override fun close() {
        check(Looper.myLooper() == Looper.getMainLooper())
        val h = handle
        if (h == 0L) return
        // Strict reverse teardown: Windows (with Surfaces) -> ScriptContexts -> SharedStateGroups -> Plugins -> Runtime
        for (win in windows.toList()) win.close()
        windows.clear()
        activeWindow = null
        for (script in scripts.toList()) script.close()
        scripts.clear()
        for (group in sharedStateGroups.toList()) group.close()
        sharedStateGroups.clear()
        val plugins = nativePlugins.toMap()
        nativePlugins.clear()
        for ((_, plugin) in plugins) {
            (plugin.detach(false) as? AutoCloseable)?.close()
        }
        for (state in retainedPluginState.values.filterIsInstance<AutoCloseable>()) {
            state.close()
        }
        retainedPluginState.clear()
        platformViewFactories.clear()
        activityResults.clear()
        permissionResults.clear()
        newIntents.clear()
        windowListeners.clear()
        handle = 0L
        if (sharedDefault === this) {
            sharedDefault = null
        }
        NativeBridge.nativeCloseRuntime(h)
    }

    companion object {
        private var sharedDefault: ImpastoRuntime? = null

        fun create(
            context: Context,
            config: ImpastoRuntimeConfig = ImpastoRuntimeConfig(),
        ): ImpastoRuntime = ImpastoRuntime(context.applicationContext, config)

        fun default(
            context: Context,
            config: ImpastoRuntimeConfig = ImpastoRuntimeConfig(),
        ): ImpastoRuntime {
            check(Looper.myLooper() == Looper.getMainLooper())
            val existing = sharedDefault
            if (existing != null && !existing.isClosed) {
                return existing
            }
            return create(context, config).also { sharedDefault = it }
        }
    }
}
