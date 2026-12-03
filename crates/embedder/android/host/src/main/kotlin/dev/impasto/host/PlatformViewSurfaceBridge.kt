package dev.impasto.host

import android.graphics.Canvas
import android.graphics.Matrix
import android.graphics.PorterDuff
import android.util.Log
import android.view.MotionEvent
import android.view.View

/**
 * Coordinates composition mode, bounded ExternalTexture rendering, and mapped touch handoff
 * for a single Android PlatformView instance. The mode is chosen once at creation so WebView
 * and media views are never recreated when occluded by framework overlays or dialogs.
 */
internal class PlatformViewSurfaceBridge(
    private val nodeId: Long,
    val mode: CompositionMode,
    private val openTexture: (name: String, width: Int, height: Int) -> ExternalTexture,
) {
    enum class CompositionMode {
        RECT_OVERLAY,
        SCENE_COMPOSITED,
    }

    private var texture: ExternalTexture? = null
    private var textureWidth = 0
    private var textureHeight = 0
    private var rejectedSize: Pair<Int, Int>? = null
    private var lastTouch: MotionEvent? = null

    fun ensureSurface(width: Int, height: Int): ExternalTexture? {
        if (mode != CompositionMode.SCENE_COMPOSITED || width <= 0 || height <= 0) {
            return null
        }
        if (texture != null && textureWidth == width && textureHeight == height) {
            return texture
        }
        texture?.close()
        texture = null
        val opened = try {
            openTexture("platform-view-$nodeId", width, height)
        } catch (error: RuntimeException) {
            val size = width to height
            if (rejectedSize != size) {
                rejectedSize = size
                Log.w("Impasto", "Cannot allocate platform view texture ${width}x$height", error)
            }
            return null
        }
        rejectedSize = null
        texture = opened
        textureWidth = width
        textureHeight = height
        return opened
    }

    fun renderToTexture(width: Int, height: Int, draw: (Canvas) -> Unit) {
        val target = ensureSurface(width, height) ?: return
        val surface = target.surface
        if (!surface.isValid) return
        val canvas: Canvas = try {
            surface.lockHardwareCanvas()
        } catch (_: RuntimeException) {
            return
        }
        try {
            canvas.drawColor(0, PorterDuff.Mode.CLEAR)
            draw(canvas)
        } finally {
            surface.unlockCanvasAndPost(canvas)
        }
    }

    fun dispatchMappedTouch(
        target: View,
        event: MotionEvent,
        inverse: Matrix,
        acceptsPoint: (Float, Float) -> Boolean,
    ): Boolean {
        val action = event.actionMasked
        if (action == MotionEvent.ACTION_DOWN) {
            sendSingleCancel(target)
            val x = event.x
            val y = event.y
            if (!acceptsPoint(x, y)) {
                return false
            }
            val point = floatArrayOf(x, y)
            inverse.mapPoints(point)
            if (point[0] < 0f || point[1] < 0f || point[0] >= target.width || point[1] >= target.height) {
                return false
            }
        } else if (lastTouch == null) {
            return false
        }
        val mapped = MotionEvent.obtain(event)
        mapped.transform(inverse)
        return try {
            val handled = target.dispatchTouchEvent(mapped)
            lastTouch?.recycle()
            lastTouch = if ((handled || action != MotionEvent.ACTION_DOWN) &&
                action != MotionEvent.ACTION_UP && action != MotionEvent.ACTION_CANCEL
            ) MotionEvent.obtain(mapped) else null
            handled || action != MotionEvent.ACTION_DOWN
        } finally {
            mapped.recycle()
        }
    }

    fun cancelIfCovered(target: View, inverse: Matrix, acceptsPoint: (Float, Float) -> Boolean) {
        val previous = lastTouch ?: return
        val forward = Matrix()
        if (!inverse.invert(forward)) return
        val point = floatArrayOf(previous.x, previous.y)
        forward.mapPoints(point)
        if (!acceptsPoint(point[0], point[1])) {
            sendSingleCancel(target)
        }
    }

    fun sendSingleCancel(target: View) {
        val cancel = lastTouch ?: return
        lastTouch = null
        try {
            cancel.action = MotionEvent.ACTION_CANCEL
            target.dispatchTouchEvent(cancel)
        } finally {
            cancel.recycle()
        }
    }

    fun close() {
        texture?.close()
        texture = null
        textureWidth = 0
        textureHeight = 0
    }
}
