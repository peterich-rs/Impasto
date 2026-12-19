package dev.impasto.host

import android.content.Context
import android.graphics.Canvas
import android.graphics.Matrix
import android.graphics.Path
import android.graphics.Region
import android.graphics.Rect
import android.graphics.RectF
import android.util.Log
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.widget.FrameLayout
import dev.impasto.host.PlatformViewSurfaceBridge.CompositionMode
import java.util.concurrent.ConcurrentHashMap
import kotlin.math.roundToInt

/** Creates a native view on the main thread when a matching scene node is mounted. */
fun interface PlatformViewFactory {
    fun create(context: Context): View

    /** Opts into scene-composited offscreen rendering when the host supports it. */
    fun prefersSceneCompositing(): Boolean = false

    /** Releases resources owned by the view after it leaves the hierarchy. */
    fun dispose(view: View) {}
}

internal class PlatformViewLayer(
    context: Context,
    initial: Map<String, PlatformViewFactory>,
    private val openTexture: (name: String, width: Int, height: Int) -> ExternalTexture,
    private val supportsHardwareTextures: () -> Boolean,
) : FrameLayout(context) {
    private class Mounted(
        val kind: String,
        val factory: PlatformViewFactory,
        val view: View,
        val clip: FrameLayout,
        val bridge: PlatformViewSurfaceBridge,
        var occluders: List<Rect> = emptyList(),
        var clipRect: Rect = Rect(),
        var clips: List<PlatformClip> = emptyList(),
        var interactive: Boolean = true,
        val inverse: Matrix = Matrix(),
    )

    private val factories = initial.toMutableMap()
    private val compositableKinds = ConcurrentHashMap.newKeySet<String>().apply {
        addAll(initial.filterValues { it.prefersSceneCompositing() }.keys)
    }
    private val mounted = mutableMapOf<Long, Mounted>()
    private val failed = mutableMapOf<Long, String>()
    private var paintOrder = longArrayOf()
    private var ownsCompositedTouch = false

    private class OverlaySlot(context: Context) : FrameLayout(context) {
        lateinit var slot: Mounted

        override fun dispatchDraw(canvas: Canvas) {
            val saved = canvas.save()
            val dx = (scrollX - left).toFloat()
            val dy = (scrollY - top).toFloat()
            canvas.translate(dx, dy)
            slot.clips.forEach { canvas.clipPath(it.path) }
            slot.occluders.forEach { canvas.clipOutRect(it) }
            canvas.translate(-dx, -dy)
            super.dispatchDraw(canvas)
            canvas.restoreToCount(saved)
        }

        override fun dispatchTouchEvent(event: MotionEvent): Boolean {
            if (event.actionMasked == MotionEvent.ACTION_DOWN &&
                !acceptsPoint(slot, event.x + left, event.y + top)
            ) return false
            return super.dispatchTouchEvent(event)
        }

        override fun dispatchHoverEvent(event: MotionEvent): Boolean =
            acceptsPoint(slot, event.x + left, event.y + top) && super.dispatchHoverEvent(event)
    }

    private class CompositedSlot(
        context: Context,
        private val view: View,
        private val bridge: PlatformViewSurfaceBridge,
    ) : FrameLayout(context) {
        init {
            clipChildren = false
            clipToPadding = false
        }

        private var framePending = false
        private val frame = Runnable {
            framePending = false
            if (isShown && isAttachedToWindow) {
                bridge.renderToTexture(view.width, view.height) { canvas ->
                    super.dispatchDraw(canvas)
                }
            }
        }

        override fun dispatchDraw(canvas: Canvas) {}

        override fun dispatchTouchEvent(event: MotionEvent): Boolean = false

        override fun onLayout(changed: Boolean, l: Int, t: Int, r: Int, b: Int) {
            super.onLayout(changed, l, t, r, b)
            scheduleFrame()
        }

        override fun onDescendantInvalidated(child: View, target: View) {
            super.onDescendantInvalidated(child, target)
            scheduleFrame()
        }

        override fun onVisibilityAggregated(isVisible: Boolean) {
            super.onVisibilityAggregated(isVisible)
            if (isVisible) scheduleFrame()
        }

        override fun onDetachedFromWindow() {
            removeCallbacks(frame)
            framePending = false
            super.onDetachedFromWindow()
        }

        private fun scheduleFrame() {
            if (framePending || !isShown) return
            framePending = true
            postOnAnimation(frame)
        }
    }

    fun canSceneComposite(kind: String): Boolean =
        kind in compositableKinds && supportsHardwareTextures()

    fun register(kind: String, factory: PlatformViewFactory): Boolean {
        if (kind.isEmpty() || kind in factories) return false
        factories[kind] = factory
        if (factory.prefersSceneCompositing()) compositableKinds.add(kind)
        return true
    }

    fun unregister(kind: String) {
        factories.remove(kind)
        compositableKinds.remove(kind)
        mounted.filterValues { it.kind == kind }.keys.toList().forEach(::remove)
        failed.entries.removeAll { it.value == kind }
    }

    init {
        importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
        clipChildren = true
    }

    fun update(
        ids: LongArray,
        kinds: Array<String>,
        geometry: FloatArray,
        occluders: FloatArray,
        occluderCounts: IntArray,
        clips: FloatArray,
        clipCounts: IntArray,
        density: Float,
    ) {
        paintOrder = ids
        val live = ids.toSet()
        for (id in mounted.keys.toList()) {
            if (id !in live) remove(id)
        }
        failed.keys.retainAll(live)

        var occluderFloatOffset = 0
        var clipOffset = 0
        ids.forEachIndexed { index, id ->
            val kind = kinds[index]
            if (mounted[id]?.kind != kind) remove(id)
            val occCount = if (index < occluderCounts.size) occluderCounts[index] else 0
            val slotOccluders = ArrayList<Rect>(occCount)
            for (i in 0 until occCount) {
                if (occluderFloatOffset + 3 < occluders.size) {
                    slotOccluders.add(pixels(occluders, occluderFloatOffset, density))
                }
                occluderFloatOffset += 4
            }

            val slotClips = ArrayList<PlatformClip>(clipCounts[index])
            repeat(clipCounts[index]) {
                val (clip, next) = readClip(clips, clipOffset, density)
                slotClips.add(clip)
                clipOffset = next
            }

            val slot = mounted[id] ?: mount(id, kind) ?: return@forEachIndexed
            slot.occluders = slotOccluders
            slot.clips = slotClips
            slot.clip.invalidate()

            val base = index * 18
            slot.interactive = geometry[base + 17] != 0f
            val rect = pixels(geometry, base, density)
            val clip = pixels(geometry, base + 4, density)
            val composited = slot.bridge.mode == CompositionMode.SCENE_COMPOSITED
            val visible = (composited || geometry[base + 16] != 0f) &&
                clip.intersect(0, 0, width, height) && !rect.isEmpty
            slot.clipRect = if (visible) clip else Rect()
            slot.clip.visibility = if (visible) VISIBLE else INVISIBLE
            if (!visible) {
                slot.bridge.sendSingleCancel(slot.view)
                return@forEachIndexed
            }
            if (composited) {
                val forward = Matrix().apply {
                    setValues(floatArrayOf(
                        geometry[base + 10], geometry[base + 12], geometry[base + 14] * density,
                        geometry[base + 11], geometry[base + 13], geometry[base + 15] * density,
                        0f, 0f, 1f,
                    ))
                }
                forward.invert(slot.inverse)
                slot.bridge.cancelIfCovered(slot.view, slot.inverse) { x, y -> acceptsPoint(slot, x, y) }
                val covers = slotOccluders.any { it.contains(clip) }
                slot.clip.importantForAccessibility = if (covers) {
                    IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS
                } else {
                    IMPORTANT_FOR_ACCESSIBILITY_NO
                }
                if (covers && slot.view.hasFocus()) slot.view.clearFocus()
            } else {
                slot.view.pivotX = 0f
                slot.view.pivotY = 0f
                slot.view.scaleX = geometry[base + 10]
                slot.view.scaleY = geometry[base + 13]
            }

            val outer = slot.clip.layoutParams as LayoutParams
            if (outer.width != clip.width() || outer.height != clip.height() ||
                outer.leftMargin != clip.left || outer.topMargin != clip.top
            ) {
                outer.width = clip.width()
                outer.height = clip.height()
                outer.leftMargin = clip.left
                outer.topMargin = clip.top
                slot.clip.layoutParams = outer
            }
            val inner = slot.view.layoutParams
            val localWidth = (geometry[base + 8] * density).roundToInt()
            val localHeight = (geometry[base + 9] * density).roundToInt()
            if (inner.width != localWidth || inner.height != localHeight) {
                inner.width = localWidth
                inner.height = localHeight
                slot.view.layoutParams = inner
            }
            if (composited) {
                slot.clip.scrollTo(0, 0)
            } else {
                slot.clip.scrollTo(clip.left - rect.left, clip.top - rect.top)
            }
        }
        val order = ids.asSequence().mapNotNull { mounted[it]?.clip }.toList()
        if (order.indices.any { getChildAt(it) !== order[it] }) {
            order.forEach { it.bringToFront() }
        }
    }

    internal fun dispatchSceneCompositedTouch(event: MotionEvent): Boolean {
        val action = event.actionMasked
        if (action != MotionEvent.ACTION_DOWN && !ownsCompositedTouch) return false
        var handled = false
        for (index in paintOrder.indices.reversed()) {
            val slot = mounted[paintOrder[index]] ?: continue
            if (slot.bridge.mode != CompositionMode.SCENE_COMPOSITED) continue
            if (slot.clipRect.isEmpty || !slot.interactive) continue
            if (slot.bridge.dispatchMappedTouch(slot.view, event, slot.inverse) { x, y -> acceptsPoint(slot, x, y) }) {
                handled = true
                break
            }
        }
        val consumed = if (action == MotionEvent.ACTION_DOWN) handled else ownsCompositedTouch
        ownsCompositedTouch = consumed && action != MotionEvent.ACTION_UP && action != MotionEvent.ACTION_CANCEL
        return consumed
    }

    fun containsPoint(x: Float, y: Float): Boolean = mounted.values.any { slot ->
        if (!acceptsPoint(slot, x, y)) false
        else if (slot.bridge.mode == CompositionMode.RECT_OVERLAY) true
        else {
            val local = floatArrayOf(x, y)
            slot.inverse.mapPoints(local)
            local[0] >= 0f && local[1] >= 0f && local[0] < slot.view.width && local[1] < slot.view.height
        }
    }

    private companion object {
        fun acceptsPoint(slot: Mounted, x: Float, y: Float): Boolean =
            slot.interactive && slot.clip.visibility == VISIBLE &&
                x >= slot.clipRect.left && x < slot.clipRect.right &&
                y >= slot.clipRect.top && y < slot.clipRect.bottom &&
                slot.clips.all { it.contains(x, y) } &&
                slot.occluders.none { it.contains(x.toInt(), y.toInt()) }
    }

    fun clear() {
        ownsCompositedTouch = false
        mounted.keys.toList().forEach(::remove)
        failed.clear()
    }

    fun cancelCompositedTouch() {
        mounted.values.forEach { it.bridge.sendSingleCancel(it.view) }
    }

    private fun mount(id: Long, kind: String): Mounted? {
        if (failed[id] == kind) return null
        val factory = factories[kind] ?: return null
        val mode = if (canSceneComposite(kind)) {
            CompositionMode.SCENE_COMPOSITED
        } else {
            CompositionMode.RECT_OVERLAY
        }
        return try {
            val view = factory.create(context)
            check(view.parent == null) { "Platform view factories must return a detached View" }
            val bridge = PlatformViewSurfaceBridge(id, mode, openTexture)
            val clip = if (mode == CompositionMode.SCENE_COMPOSITED) CompositedSlot(context, view, bridge)
                else OverlaySlot(context)
            clip.importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
            clip.addView(view, LayoutParams(0, 0, Gravity.TOP or Gravity.LEFT))
            addView(clip, LayoutParams(0, 0, Gravity.TOP or Gravity.LEFT))
            Mounted(kind, factory, view, clip, bridge).also {
                mounted[id] = it
                if (clip is OverlaySlot) clip.slot = it
            }
        } catch (error: RuntimeException) {
            failed[id] = kind
            Log.e("Impasto", "Could not mount platform view $kind", error)
            null
        }
    }

    private fun remove(id: Long) {
        val slot = mounted.remove(id) ?: return
        slot.bridge.sendSingleCancel(slot.view)
        slot.bridge.close()
        removeView(slot.clip)
        slot.clip.removeView(slot.view)
        try {
            slot.factory.dispose(slot.view)
        } catch (error: RuntimeException) {
            Log.e("Impasto", "Could not dispose platform view ${slot.kind}", error)
        }
    }

    private fun pixels(values: FloatArray, index: Int, density: Float) = Rect(
        (values[index] * density).roundToInt(),
        (values[index + 1] * density).roundToInt(),
        ((values[index] + values[index + 2]) * density).roundToInt(),
        ((values[index + 1] + values[index + 3]) * density).roundToInt(),
    )
}

/** A clip in scene pixels. Round rects retain their exact hit geometry. */
private class PlatformClip(
    val path: Path,
    private val inverse: Matrix,
    private val width: Float,
    private val height: Float,
    private val radius: Float,
    private val region: Region?,
) {
    fun contains(x: Float, y: Float): Boolean {
        if (region != null) return region.contains(kotlin.math.floor(x).toInt(), kotlin.math.floor(y).toInt())
        val point = floatArrayOf(x, y)
        inverse.mapPoints(point)
        val (px, py) = point
        if (px < 0f || py < 0f || px >= width || py >= height) return false
        val dx = px - px.coerceIn(radius, width - radius)
        val dy = py - py.coerceIn(radius, height - radius)
        return dx * dx + dy * dy <= radius * radius
    }
}

private fun readClip(values: FloatArray, offset: Int, density: Float): Pair<PlatformClip, Int> {
    val width = values[offset] * density
    val height = values[offset + 1] * density
    val radius = values[offset + 2].coerceIn(0f, minOf(values[offset], values[offset + 1]) / 2f) * density
    val matrix = Matrix().apply {
        setValues(floatArrayOf(
            values[offset + 3], values[offset + 5], values[offset + 7] * density,
            values[offset + 4], values[offset + 6], values[offset + 8] * density,
            0f, 0f, 1f,
        ))
    }
    val verbCount = values[offset + 9].toInt()
    var cursor = offset + 10
    val path = Path()
    if (verbCount == 0) {
        path.addRoundRect(0f, 0f, width, height, radius, radius, Path.Direction.CW)
    }
    repeat(verbCount) {
        fun point(index: Int) = values[cursor + index] * density
        when (values[cursor].toInt()) {
            0 -> path.moveTo(point(1), point(2))
            1 -> path.lineTo(point(1), point(2))
            2 -> path.quadTo(point(1), point(2), point(3), point(4))
            3 -> path.cubicTo(point(1), point(2), point(3), point(4), point(5), point(6))
            4 -> path.close()
        }
        cursor += 7
    }
    path.transform(matrix)
    val inverse = Matrix()
    matrix.invert(inverse)
    val region = if (verbCount == 0) null else {
        val bounds = RectF()
        path.computeBounds(bounds, true)
        val pixels = Rect()
        bounds.roundOut(pixels)
        Region().apply { setPath(path, Region(pixels)) }
    }
    return PlatformClip(path, inverse, width, height, radius, region) to cursor
}
