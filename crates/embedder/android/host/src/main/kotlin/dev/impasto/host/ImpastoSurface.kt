package dev.impasto.host

import android.os.Bundle
import android.os.Looper
import androidx.lifecycle.LifecycleOwner
import androidx.savedstate.SavedStateRegistry
import androidx.savedstate.SavedStateRegistryOwner

/**
 * Embedded viewport and presentation unit strongly owned by one [ImpastoWindow].
 *
 * Manages an [ImpastoView], native swapchain surface, two-tier snapshot buffer,
 * surface state store, platform views, external textures, and orthogonal script attachment.
 */
class ImpastoSurface internal constructor(
    val window: ImpastoWindow,
    owner: LifecycleOwner,
    config: ImpastoSurfaceConfig,
) : AutoCloseable {
    val runtime: ImpastoRuntime = window.runtime
    private val savedState: SavedStateRegistry? = (owner as? SavedStateRegistryOwner)?.savedStateRegistry
    private val restorationKey: String? = config.restorationId?.let { "dev.impasto.ui.$it" }

    val view: ImpastoView
    private var attachedScript: ImpastoScriptContext? = null

    @Volatile
    internal var handle: Long = 0L
        private set

    init {
        check(Looper.myLooper() == Looper.getMainLooper())
        require(restorationKey == null || savedState != null) {
            "A restorationId requires a SavedStateRegistryOwner"
        }
        val restored = config.restoredState
            ?: restorationKey?.let { savedState?.consumeRestoredStateForKey(it)?.getString("snapshot") }

        view = ImpastoView(
            window = window,
            firstFrameSubmitted = config.onFirstFrameSubmitted,
            exit = config.onExit,
            platformViewFactories = config.platformViewFactories,
        )
        val density = window.activity.resources.displayMetrics.density
        handle = NativeBridge.nativeCreateSurface(
            window = window.handle,
            view = view,
            x = 0f,
            y = 0f,
            width = 0f,
            height = 0f,
            density = density,
            backdropArgb = config.backdropArgb,
            sharedStateGroup = config.sharedStateGroup?.handle ?: 0L,
            restoredState = restored,
        )
        check(handle != 0L) { "Failed to create native ImpastoSurface" }
        view.attach(handle)

        if (restorationKey != null && savedState != null) {
            try {
                savedState.registerSavedStateProvider(restorationKey) {
                    Bundle().apply {
                        putString("snapshot", exportState())
                    }
                }
            } catch (error: IllegalArgumentException) {
                view.release()
                NativeBridge.nativeCloseSurface(handle)
                handle = 0L
                throw error
            }
        }
    }

    val currentScript: ImpastoScriptContext? get() = attachedScript

    val snapshotTier: ImpastoSnapshotTier
        get() = if (handle == 0L) {
            ImpastoSnapshotTier.NONE
        } else {
            ImpastoSnapshotTier.fromWire(NativeBridge.nativeSurfaceSnapshotTier(handle))
        }

    fun attachScript(
        context: ImpastoScriptContext,
        restoreFromSurfaceState: Boolean = true,
    ): Long {
        check(Looper.myLooper() == Looper.getMainLooper())
        val h = handle
        val s = context.handle
        if (h == 0L || s == 0L) return 0L
        val generation = NativeBridge.nativeSurfaceAttachScript(h, s, restoreFromSurfaceState)
        if (generation != 0L) {
            attachedScript = context
        }
        return generation
    }

    fun detachScript(keepSnapshot: Boolean = true): ImpastoScriptContext? {
        check(Looper.myLooper() == Looper.getMainLooper())
        val h = handle
        if (h == 0L) return null
        val detachedHandle = NativeBridge.nativeSurfaceDetachScript(h, keepSnapshot)
        if (detachedHandle != 0L) {
            // Release the extra Rust-side Arc handle returned by JNI since Kotlin holds `attachedScript`.
            NativeBridge.nativeCloseScriptContext(detachedHandle)
        }
        val previous = attachedScript
        attachedScript = null
        return previous
    }

    fun evictScript(keepSnapshot: Boolean = true) {
        check(Looper.myLooper() == Looper.getMainLooper())
        val h = handle
        if (h == 0L) return
        NativeBridge.nativeSurfaceEvictScript(h, keepSnapshot)
        val evicted = attachedScript
        attachedScript = null
        evicted?.close()
    }

    fun exportState(): String? {
        val h = handle
        return if (h == 0L) null else NativeBridge.nativeSurfaceExportState(h)
    }

    fun importState(snapshot: String?) {
        val h = handle
        if (h != 0L) NativeBridge.nativeSurfaceImportState(h, snapshot)
    }

    fun requestFocus() {
        val h = handle
        if (h != 0L) NativeBridge.nativeSurfaceRequestFocus(h)
    }

    fun invalidate() {
        val h = handle
        if (h != 0L) NativeBridge.nativeSurfaceInvalidate(h)
    }

    fun registerPlatformView(kind: String, factory: PlatformViewFactory): Boolean =
        view.registerPlatformView(kind, factory)

    fun unregisterPlatformView(kind: String) = view.unregisterPlatformView(kind)

    fun openExternalTexture(
        name: String,
        width: Int,
        height: Int,
        format: ExternalTexture.Format = ExternalTexture.Format.RGBA,
        rotationDeg: Int = 0,
        flipX: Boolean = false,
        flipY: Boolean = false,
        pixelAspectRatio: Float = 1f,
    ): ExternalTexture = view.openExternalTexture(
        name, width, height, format, rotationDeg, flipX, flipY, pixelAspectRatio,
    )

    override fun close() {
        check(Looper.myLooper() == Looper.getMainLooper())
        val h = handle
        if (h == 0L) return
        if (restorationKey != null) savedState?.unregisterSavedStateProvider(restorationKey)
        handle = 0L
        attachedScript = null
        view.release()
        window.unregisterSurface(this)
        NativeBridge.nativeCloseSurface(h)
    }
}
