package dev.impasto.host

import android.content.res.AssetManager
import android.view.Surface
import androidx.annotation.Keep

/** JNI entry points for the 4-object Android host runtime. */
@Keep
internal object NativeBridge {
    init {
        System.loadLibrary("impasto")
    }

    // ---- Runtime ----

    external fun nativeCreateRuntime(
        callback: Any,
        assets: AssetManager,
        documentDir: String?,
        cacheDir: String?,
        downloadsDir: String?,
        renderer: String?,
        executionPolicy: Int,
        maxLanes: Int,
        evictionPolicy: Int,
        maxBackgroundContexts: Int,
    ): Long

    external fun nativeRuntimeTrimMemory(runtime: Long, level: Int)
    external fun nativeRuntimeOpenUrl(runtime: Long, url: String?): Boolean
    external fun nativeRuntimePlatformPending(runtime: Long, request: Long): Boolean
    external fun nativeRuntimePlatformResult(
        runtime: Long,
        request: Long,
        payload: String?,
        error: String?,
    ): Boolean

    external fun nativeRuntimePlatformEvent(runtime: Long, topic: String, payload: String): Boolean
    external fun nativeCloseRuntime(runtime: Long)

    // ---- SharedStateGroup ----

    external fun nativeCreateSharedStateGroup(runtime: Long): Long
    external fun nativeCloseSharedStateGroup(group: Long)

    // ---- Window ----

    external fun nativeCreateWindow(
        runtime: Long,
        callback: Any,
        locale: String,
        textScale: Float,
        dark: Boolean,
        reduceMotion: Boolean,
        boldText: Boolean,
        highContrast: Boolean,
    ): Long

    external fun nativeWindowAttachCallback(window: Long, callback: Any): Boolean
    external fun nativeWindowReleaseCallback(window: Long, keepPluginState: Boolean)
    external fun nativeWindowLifecycle(window: Long, state: Int)
    external fun nativeWindowFocus(window: Long, focused: Boolean)
    external fun nativeWindowSettings(
        window: Long,
        locale: String,
        textScale: Float,
        dark: Boolean,
        reduceMotion: Boolean,
        boldText: Boolean,
        highContrast: Boolean,
    )

    external fun nativeWindowDisplay(
        window: Long,
        displayId: Int,
        refreshRate: Float,
        density: Float,
        features: IntArray,
    )

    external fun nativeWindowPowerSource(window: Long, externalPower: Boolean)
    external fun nativeWindowOpenUrl(window: Long, url: String?)
    external fun nativeWindowBack(window: Long): Boolean
    external fun nativeWindowBackGesture(window: Long, phase: Int, value: Float): Boolean
    external fun nativeWindowOnVsync(
        window: Long,
        token: Long,
        frameTimeNanos: Long,
        targetNanos: Long,
        intervalNanos: Long,
    ): Long

    external fun nativeWindowPlatformPending(window: Long, request: Long): Boolean
    external fun nativeWindowPlatformResult(
        window: Long,
        request: Long,
        payload: String?,
        error: String?,
    ): Boolean

    external fun nativeWindowPlatformEvent(window: Long, topic: String, payload: String): Boolean
    external fun nativeCloseWindow(window: Long)

    // ---- Surface ----

    external fun nativeCreateSurface(
        window: Long,
        view: ImpastoView?,
        x: Float,
        y: Float,
        width: Float,
        height: Float,
        density: Float,
        backdropArgb: Int,
        sharedStateGroup: Long,
        restoredState: String?,
    ): Long

    external fun nativeSurfaceAttachView(surface: Long, view: ImpastoView?): Boolean
    external fun nativeSurfaceDetachView(surface: Long)
    external fun nativeSurfaceAttachScript(
        surface: Long,
        script: Long,
        restoreFromSurfaceState: Boolean,
    ): Long

    external fun nativeSurfaceDetachScript(surface: Long, keepSnapshot: Boolean): Boolean
    external fun nativeSurfaceEvictScript(surface: Long, keepSnapshot: Boolean): Long
    external fun nativeSurfaceExportState(surface: Long): String?
    external fun nativeSurfaceImportState(surface: Long, snapshot: String?)
    external fun nativeSurfaceSnapshotTier(surface: Long): Int
    external fun nativeSurfaceRequestFocus(surface: Long)
    external fun nativeSurfaceInvalidate(surface: Long)
    external fun nativeCloseSurface(surface: Long)

    external fun nativeIsCurrentSurface(surface: Long, layerId: Long): Boolean
    external fun nativeSurfaceCreated(surface: Long, androidSurface: Surface): Boolean
    external fun nativeSurfaceChanged(surface: Long, width: Int, height: Int)
    external fun nativeSurfaceDestroyed(surface: Long)
    external fun nativeSurfaceMetrics(
        surface: Long,
        xPx: Float,
        yPx: Float,
        width: Int,
        height: Int,
        density: Float,
        padLeft: Int,
        padTop: Int,
        padRight: Int,
        padBottom: Int,
        imeLeft: Int,
        imeTop: Int,
        imeRight: Int,
        imeBottom: Int,
        gestureLeft: Int,
        gestureTop: Int,
        gestureRight: Int,
        gestureBottom: Int,
    )

    // ---- ScriptContext ----

    external fun nativeCreateScriptContext(
        runtime: Long,
        callback: Any,
        script: String?,
        launchUrl: String?,
        sharedStateGroup: Long,
    ): Long

    external fun nativePrepareScriptContext(script: Long)
    external fun nativeRunScriptGc(script: Long)
    external fun nativeScriptState(script: Long): Int
    external fun nativeCloseScriptContext(script: Long)

    // ---- Development ----

    external fun nativePrepareDevelopment(token: String, caches: String, verbose: Boolean): Boolean
    external fun nativeStartDevelopment(surface: Long, packageName: String): Int
    external fun nativeStopDevelopment(surface: Long)
    external fun nativeDevelopmentFile(surface: Long, revision: Long)

    // ---- Textures ----

    external fun nativeSupportsHardwareTextures(surface: Long): Boolean
    external fun nativeTextureGeometry(surface: Long, name: String, bits: Int, aspect: Float)
    external fun nativeTextureRejected(surface: Long)
    external fun nativeHardwareTexture(
        surface: Long,
        name: String,
        width: Int,
        height: Int,
        lease: Any,
        bits: Int,
        aspect: Float,
    ): Boolean

    external fun nativeExternalTexture(
        surface: Long,
        name: String,
        width: Int,
        height: Int,
        pixels: ByteArray?,
        bits: Int,
        aspect: Float,
    )

    // ---- Input / IME / A11y ----

    external fun nativeBack(surface: Long)
    external fun nativeBackGesture(surface: Long, phase: Int, value: Float)
    external fun nativePointer(
        surface: Long,
        phase: Int,
        pointerId: Long,
        x: Float,
        y: Float,
        timeMs: Long,
        kind: Int,
        button: Int,
        buttons: Int,
        modifiers: Int,
        wheelX: Float,
        wheelY: Float,
        density: Float,
        history: DoubleArray?,
        historyCount: Int,
    )

    external fun nativeZoom(
        surface: Long,
        scale: Float,
        x: Float,
        y: Float,
        timeMs: Long,
        density: Float,
    )

    external fun nativeKey(surface: Long, action: Int, keyCode: Int, meta: Int, unicode: Int)
    external fun nativeContext(surface: Long, kind: Int)
    external fun nativeDismissIme(surface: Long)
    external fun nativeSync(
        surface: Long,
        client: Long,
        sequence: Long,
        text: String,
        selStart: Int,
        selEnd: Int,
        compStart: Int,
        compEnd: Int,
    )

    external fun nativeAction(surface: Long)
    external fun nativeImeAction(surface: Long, client: Long, action: Int)
    external fun nativeAccept(
        surface: Long,
        op: Int,
        client: Long,
        text: String,
        selStart: Int,
        selEnd: Int,
        compStart: Int,
        compEnd: Int,
    ): Boolean

    external fun nativeSemanticsEnabled(surface: Long, enabled: Boolean, autofill: Boolean)
    external fun nativeActivate(surface: Long, id: Long)
    external fun nativeScroll(surface: Long, id: Long, forward: Boolean)
    external fun nativeSetText(surface: Long, id: Long, text: String)
    external fun nativeAutofill(surface: Long, id: Long, text: String)
    external fun nativeSetSelection(surface: Long, id: Long, start: Int, end: Int)
}
