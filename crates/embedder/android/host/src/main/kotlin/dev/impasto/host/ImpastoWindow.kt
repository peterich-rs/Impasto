package dev.impasto.host

import android.app.Activity
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.database.ContentObserver
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.view.View
import androidx.activity.BackEventCompat
import androidx.activity.OnBackPressedCallback
import androidx.activity.OnBackPressedDispatcher
import androidx.annotation.Keep
import androidx.core.os.ConfigurationCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import dev.impasto.host.WindowLifecycle.State

/**
 * OS window owner bound 1:1 to an Android [Activity].
 *
 * Hosts the single window-level [FrameScheduler], [WindowBack] arbiter, [WindowLifecycle]
 * state machine, and system settings observer shared across all child [ImpastoSurface]s.
 */
class ImpastoWindow internal constructor(
    val runtime: ImpastoRuntime,
    val activity: Activity,
    private val owner: LifecycleOwner,
    config: ImpastoWindowConfig,
) : DefaultLifecycleObserver, AutoCloseable {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val resolver = activity.contentResolver
    private val surfaces = linkedSetOf<ImpastoSurface>()
    private val activityResults = linkedSetOf<ImpastoRuntime.ActivityResultListener>()
    private val permissionResults = linkedSetOf<ImpastoRuntime.RequestPermissionsResultListener>()
    private val newIntents = linkedSetOf<ImpastoRuntime.NewIntentListener>()
    private val frames = FrameScheduler(this)
    private var observingSettings = false
    private var attachedSurfaceCount = 0
    private var backEnabled = false
    private var currentLifecycle = State.HIDDEN

    @Volatile
    internal var handle: Long = 0L
        private set

    val primaryView: ImpastoView?
        get() = surfaces.firstOrNull()?.view

    val lifecycle: State get() = currentLifecycle

    @Keep
    private inner class Callback {
        fun getActivity(): Activity = activity
        fun getContext(): Context = activity

        fun readClipboard(): String =
            activity.getSystemService(ClipboardManager::class.java)?.primaryClip
                ?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.text?.toString().orEmpty()

        fun scheduleFrame(order: Long, token: Long, rate: Int) {
            onMain {
                if (handle != 0L && frames.update(order, token) && token != 0L) {
                    for (surface in surfaces) {
                        surface.view.requestFrameRate(rate)
                    }
                }
            }
        }

        fun setBackEnabled(enabled: Boolean) {
            onMain {
                backEnabled = enabled
                backCallback?.setAvailable(enabled)
            }
        }

        fun dispatchBackFallback() {
            onMain {
                backCallback?.dispatchFallback()
            }
        }

        fun dispatchNativeRequest(id: Long, operation: String, payload: String): Boolean {
            val ownerHandle = handle
            return ownerHandle != 0L && mainHandler.post {
                if (handle == ownerHandle) {
                    runtime.dispatchNativeRequest(id, operation, payload, window = this@ImpastoWindow)
                } else {
                    NativeBridge.nativeWindowPlatformResult(
                        ownerHandle, id, null, "Platform window is detached",
                    )
                }
            }
        }
    }

    private val windowLifecycle = WindowLifecycle(false, initiallyAttached = false) { state ->
        currentLifecycle = state
        val h = handle
        if (h != 0L) {
            val wire = when (state) {
                State.RESUMED -> 1
                State.INACTIVE -> 2
                State.HIDDEN -> 0
            }
            NativeBridge.nativeWindowLifecycle(h, wire)
        }
    }

    private val settingsObserver = object : ContentObserver(Handler(Looper.getMainLooper())) {
        override fun onChange(selfChange: Boolean) = publishSettings()
    }

    private val backCallback = config.backDispatcher?.let { dispatcher ->
        WindowBack(this, dispatcher).also { dispatcher.addCallback(owner, it) }
    }

    init {
        check(Looper.myLooper() == Looper.getMainLooper())
        check(owner.lifecycle.currentState != Lifecycle.State.DESTROYED)
        val settings = readSettings(activity)
        handle = NativeBridge.nativeCreateWindow(
            runtime.handle,
            Callback(),
            settings.locale,
            settings.textScale,
            settings.dark,
            settings.reduceMotion,
            settings.boldText,
            settings.highContrast,
        )
        check(handle != 0L) { "Failed to create native ImpastoWindow" }
        owner.lifecycle.addObserver(this)
        when (owner.lifecycle.currentState) {
            Lifecycle.State.RESUMED -> {
                onStart(owner)
                onResume(owner)
            }
            Lifecycle.State.STARTED -> onStart(owner)
            else -> {}
        }
    }

    fun createSurface(config: ImpastoSurfaceConfig = ImpastoSurfaceConfig()): ImpastoSurface {
        check(Looper.myLooper() == Looper.getMainLooper() && handle != 0L)
        val mergedFactories = runtime.snapshotPlatformViewFactories() + config.platformViewFactories
        val surface = ImpastoSurface(this, owner, config.copy(platformViewFactories = mergedFactories))
        surfaces += surface
        return surface
    }

    fun setLifecycle(state: State) {
        windowLifecycle.activityChanged(state)
    }

    fun setFocus(focused: Boolean) {
        if (focused) runtime.markWindowActive(this)
        windowLifecycle.focusChanged(focused)
        val h = handle
        if (h != 0L) NativeBridge.nativeWindowFocus(h, focused)
    }

    fun setPowerSource(externalPower: Boolean) {
        val h = handle
        if (h != 0L) NativeBridge.nativeWindowPowerSource(h, externalPower)
    }

    fun openUrl(url: String?) {
        val safeUrl = LaunchIntentPolicy.sanitizeDeepLink(url) ?: return
        val h = handle
        if (h != 0L) NativeBridge.nativeWindowOpenUrl(h, safeUrl)
    }

    fun back(): Boolean {
        val h = handle
        return h != 0L && NativeBridge.nativeWindowBack(h)
    }

    fun configurationChanged() {
        publishSettings()
        for (surface in surfaces) {
            surface.view.refreshViewport()
        }
    }

    fun addActivityResultListener(listener: ImpastoRuntime.ActivityResultListener): AutoCloseable =
        listen(activityResults, listener)

    fun addRequestPermissionsResultListener(
        listener: ImpastoRuntime.RequestPermissionsResultListener,
    ): AutoCloseable = listen(permissionResults, listener)

    fun addNewIntentListener(listener: ImpastoRuntime.NewIntentListener): AutoCloseable =
        listen(newIntents, listener)

    private fun <T> listen(listeners: MutableSet<T>, listener: T): AutoCloseable {
        check(Looper.myLooper() == Looper.getMainLooper())
        check(handle != 0L) { "ImpastoWindow is closed" }
        listeners.add(listener)
        return AutoCloseable {
            check(Looper.myLooper() == Looper.getMainLooper())
            listeners.remove(listener)
        }
    }

    fun dispatchActivityResult(requestCode: Int, resultCode: Int, data: Intent?): Boolean =
        activityResults.toList().any { it.onResult(requestCode, resultCode, data) } ||
            runtime.dispatchActivityResult(requestCode, resultCode, data)

    fun dispatchRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray,
    ): Boolean =
        permissionResults.toList().any { it.onResult(requestCode, permissions, grantResults) } ||
            runtime.dispatchRequestPermissionsResult(requestCode, permissions, grantResults)

    fun dispatchNewIntent(intent: Intent): Boolean =
        newIntents.toList().any { it.onNewIntent(intent) } ||
            runtime.dispatchNewIntent(intent)

    internal fun isNativeRequestPending(id: Long): Boolean {
        val h = handle
        return h != 0L && NativeBridge.nativeWindowPlatformPending(h, id)
    }

    internal fun completeNativeRequest(id: Long, payload: String? = null, error: String? = null): Boolean {
        val h = handle
        return h != 0L && NativeBridge.nativeWindowPlatformResult(h, id, payload, error)
    }

    internal fun emitPluginEvent(topic: String, payload: String): Boolean {
        val h = handle
        return h != 0L && NativeBridge.nativeWindowPlatformEvent(h, topic, payload)
    }

    internal fun primeTouch() {
        frames.primeTouch()
    }

    internal fun onSurfaceAttachmentChanged(attached: Boolean) {
        attachedSurfaceCount = (attachedSurfaceCount + if (attached) 1 else -1).coerceAtLeast(0)
        val anyAttached = attachedSurfaceCount > 0
        windowLifecycle.attachmentChanged(anyAttached)
        backCallback?.setAttached(anyAttached)
        if (anyAttached) frames.resume() else frames.pause()
    }

    internal fun onSurfaceWindowFocusChanged(focused: Boolean) {
        setFocus(focused)
    }

    internal fun registerPlatformViewFactory(kind: String, factory: PlatformViewFactory) {
        for (surface in surfaces) {
            surface.registerPlatformView(kind, factory)
        }
    }

    internal fun unregisterPlatformViewFactory(kind: String) {
        for (surface in surfaces) {
            surface.unregisterPlatformView(kind)
        }
    }

    internal fun unregisterSurface(surface: ImpastoSurface) {
        surfaces.remove(surface)
    }

    internal fun isImeVisible(): Boolean {
        val root = primaryView ?: activity.window?.decorView ?: return false
        return ViewCompat.getRootWindowInsets(root)?.isVisible(WindowInsetsCompat.Type.ime()) == true
    }

    override fun onStart(owner: LifecycleOwner) {
        windowLifecycle.activityChanged(State.INACTIVE)
        for (surface in surfaces) surface.view.visibility = View.VISIBLE
        if (!observingSettings) {
            resolver.registerContentObserver(
                Settings.Global.getUriFor(Settings.Global.ANIMATOR_DURATION_SCALE),
                false,
                settingsObserver,
            )
            resolver.registerContentObserver(
                Settings.Secure.getUriFor(HIGH_CONTRAST),
                false,
                settingsObserver,
            )
            observingSettings = true
        }
        publishSettings()
    }

    override fun onResume(owner: LifecycleOwner) {
        runtime.markWindowActive(this)
        windowLifecycle.activityChanged(State.RESUMED)
    }

    override fun onPause(owner: LifecycleOwner) {
        backCallback?.handleOnBackCancelled()
        windowLifecycle.activityChanged(State.INACTIVE)
    }

    override fun onStop(owner: LifecycleOwner) {
        windowLifecycle.activityChanged(State.HIDDEN)
        for (surface in surfaces) surface.view.visibility = View.INVISIBLE
        stopObservingSettings()
    }

    override fun onDestroy(owner: LifecycleOwner) = close()

    override fun close() {
        check(Looper.myLooper() == Looper.getMainLooper())
        val h = handle
        if (h == 0L) return
        val decor = activity.window?.decorView
        if (decor?.getTag(R.id.impasto_window_tag) === this) {
            decor.setTag(R.id.impasto_window_tag, null)
        }
        for (surface in surfaces.toList()) surface.close()
        surfaces.clear()
        activityResults.clear()
        permissionResults.clear()
        newIntents.clear()
        frames.cancel()
        owner.lifecycle.removeObserver(this)
        backCallback?.handleOnBackCancelled()
        backCallback?.remove()
        stopObservingSettings()
        handle = 0L
        runtime.unregisterWindow(this)
        NativeBridge.nativeCloseWindow(h)
    }

    private fun stopObservingSettings() {
        if (!observingSettings) return
        observingSettings = false
        resolver.unregisterContentObserver(settingsObserver)
    }

    private fun publishSettings() {
        val h = handle
        if (h == 0L) return
        val settings = readSettings(activity)
        NativeBridge.nativeWindowSettings(
            h, settings.locale, settings.textScale, settings.dark,
            settings.reduceMotion, settings.boldText, settings.highContrast,
        )
    }

    private fun onMain(action: () -> Unit) {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            if (handle != 0L) action()
        } else {
            mainHandler.post { if (handle != 0L) action() }
        }
    }

    private data class PlatformSettings(
        val locale: String,
        val textScale: Float,
        val dark: Boolean,
        val reduceMotion: Boolean,
        val boldText: Boolean,
        val highContrast: Boolean,
    )

    companion object {
        private const val HIGH_CONTRAST = "high_text_contrast_enabled"

        /**
         * Returns the shared [ImpastoWindow] bound to [activity] via its `decorView` tag,
         * creating one on first call so multiple [ImpastoFragment]s in the same Activity
         * automatically share a single OS window arbiter.
         */
        fun forActivity(
            activity: Activity,
            owner: LifecycleOwner,
            runtime: ImpastoRuntime,
            config: ImpastoWindowConfig = ImpastoWindowConfig(),
        ): ImpastoWindow {
            check(Looper.myLooper() == Looper.getMainLooper())
            val decor = activity.window?.decorView
            val existing = decor?.getTag(R.id.impasto_window_tag) as? ImpastoWindow
            if (existing != null && existing.handle != 0L && existing.runtime === runtime) {
                return existing
            }
            val created = runtime.createWindow(activity, owner, config)
            decor?.setTag(R.id.impasto_window_tag, created)
            return created
        }

        private fun readSettings(activity: Activity): PlatformSettings {
            val config = activity.resources.configuration
            val resolver = activity.contentResolver
            return PlatformSettings(
                locale = ConfigurationCompat.getLocales(config)[0]?.toLanguageTag().orEmpty(),
                textScale = config.fontScale,
                dark = config.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES,
                reduceMotion = Settings.Global.getFloat(
                    resolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f,
                ) == 0f,
                boldText = Build.VERSION.SDK_INT >= 31 && config.fontWeightAdjustment >= 300,
                highContrast = Settings.Secure.getInt(resolver, HIGH_CONTRAST, 0) == 1,
            )
        }
    }
}

private class WindowBack(
    private val window: ImpastoWindow,
    private val dispatcher: OnBackPressedDispatcher,
) : OnBackPressedCallback(false) {
    private var available = false
    private var attached = false
    private var tracking = false

    fun setAvailable(enabled: Boolean) {
        available = enabled
        if (!tracking) isEnabled = attached && available
    }

    fun setAttached(attached: Boolean) {
        this.attached = attached
        if (!attached) handleOnBackCancelled()
        isEnabled = attached && available
    }

    fun dispatchFallback() {
        if (!attached) return
        isEnabled = false
        try {
            dispatcher.onBackPressed()
        } finally {
            isEnabled = attached && available
        }
    }

    override fun handleOnBackStarted(backEvent: BackEventCompat) {
        if (window.isImeVisible()) return
        tracking = true
        gesture(0, if (backEvent.swipeEdge == BackEventCompat.EDGE_RIGHT) 1f else 0f)
    }

    override fun handleOnBackProgressed(backEvent: BackEventCompat) {
        if (tracking) gesture(1, backEvent.progress)
    }

    override fun handleOnBackCancelled() {
        if (!tracking) return
        tracking = false
        gesture(2)
        isEnabled = attached && available
    }

    override fun handleOnBackPressed() {
        if (tracking) {
            tracking = false
            gesture(3)
            isEnabled = attached && available
        } else {
            val h = window.handle
            if (h != 0L) NativeBridge.nativeWindowBack(h)
        }
    }

    private fun gesture(phase: Int, value: Float = 0f) {
        val h = window.handle
        if (h != 0L) NativeBridge.nativeWindowBackGesture(h, phase, value)
    }
}

/** Window focus refines the state of a resumed Activity, including in multi-window mode. */
class WindowLifecycle internal constructor(
    private var focused: Boolean,
    initiallyAttached: Boolean = true,
    private val publish: (State) -> Unit,
) {
    enum class State { RESUMED, INACTIVE, HIDDEN }

    private var activityState: State? = null
    private var publishedState: State? = null
    private var attached = initiallyAttached

    fun activityChanged(state: State) {
        activityState = state
        update()
    }

    fun focusChanged(focused: Boolean) {
        this.focused = focused
        update()
    }

    fun attachmentChanged(attached: Boolean) {
        this.attached = attached
        update()
    }

    private fun update() {
        val activity = activityState
        val state = when {
            !attached -> State.HIDDEN
            activity == null -> return
            activity == State.RESUMED && !focused -> State.INACTIVE
            else -> activity
        }
        if (state == publishedState) return
        publishedState = state
        publish(state)
    }
}
