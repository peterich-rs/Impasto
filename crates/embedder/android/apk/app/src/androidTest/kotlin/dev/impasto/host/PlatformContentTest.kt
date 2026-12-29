package dev.impasto.host

import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Color
import android.media.ImageWriter
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import android.view.Choreographer
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.PixelCopy
import android.view.SurfaceView
import android.view.View
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import android.webkit.WebView
import android.widget.EditText
import android.widget.FrameLayout
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.junit.runners.Parameterized
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

@RunWith(Parameterized::class)
class PlatformContentTest(private val renderer: ImpastoGraphicsBackend) {
    companion object {
        @JvmStatic
        @Parameterized.Parameters(name = "{0}")
        fun renderers() = testRenderers()
    }

    @Test
    fun compositedWebViewKeepsItsContentAndRespectsAnImpastoOverlay() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val script = "host-test/composited-webview.js"
        val intent = Intent(context, ImpastoActivity::class.java)
            .putExtra("script", "host-test/platform-views.js")
            .putExtra("impasto.renderer", "gles")
        ActivityScenario.launch<ImpastoActivity>(intent).use { scenario ->
            lateinit var runtime: ImpastoRuntime
            lateinit var surface: ImpastoSurface
            lateinit var web: WebView
            val presented = CountDownLatch(1)
            val loaded = CountDownLatch(1)
            scenario.onActivity { activity ->
                activity.findViewById<ViewGroup>(android.R.id.content).removeAllViews()
                val factory = object : PlatformViewFactory {
                    @android.annotation.SuppressLint("SetJavaScriptEnabled")
                    override fun create(context: android.content.Context) = WebView(context).also { view ->
                        web = view
                        view.settings.javaScriptEnabled = true
                        view.webViewClient = object : android.webkit.WebViewClient() {
                            override fun onPageFinished(view: WebView, url: String) {
                                loaded.countDown()
                            }
                        }
                        view.loadDataWithBaseURL(null, """
                            <meta name="viewport" content="width=device-width,initial-scale=1">
                            <body style="margin:0;background:blue;height:100vh"
                                onclick="window.clicks=(window.clicks||0)+1;document.body.style.background='lime'">
                                <input id="editor" aria-label="Web editor" style="position:absolute;left:112px;top:0;width:44px;height:90vh;box-sizing:border-box" onclick="event.stopPropagation()">
                            </body>
                        """.trimIndent(), "text/html", "UTF-8", null)
                    }
                    override fun prefersSceneCompositing() = true
                    override fun dispose(view: View) { (view as WebView).destroy() }
                }
                runtime = ImpastoRuntime.create(
                    activity.applicationContext,
                    ImpastoRuntimeConfig(graphicsBackend = renderer),
                )
                val window = runtime.createWindow(activity, activity)
                surface = window.createSurface(
                    ImpastoSurfaceConfig(
                        platformViewFactories = mapOf("web" to factory),
                        onFirstFrameSubmitted = presented::countDown,
                    ),
                )
                val scriptCtx = runtime.createScriptContext(ImpastoScriptContextConfig(script = script))
                scriptCtx.prepare {
                    if (it.isFailure) throw AssertionError("WebView fixture failed to start: ${it.exceptionOrNull()}")
                    assertTrue(surface.attachScript(scriptCtx) != 0L)
                }
                activity.setContentView(surface.view)
            }
            try {
                assertTrue(presented.await(10, TimeUnit.SECONDS))
                val supported = surface.view.canSceneComposite("web")
                assumeTrue("Renderer cannot import hardware buffers", supported)
                assertTrue(loaded.await(10, TimeUnit.SECONDS))
                awaitColor(scenario, surface.view, 96, "blue WebView") {
                    Color.blue(it) > 230 && Color.red(it) < 30
                }
                awaitColor(scenario, surface.view, 32, "WebView through the red overlay") {
                    Color.red(it) > 90 && Color.blue(it) > 90 && Color.green(it) < 30
                }
                scenario.onActivity { tap(surface.view, 32) }
                awaitColor(scenario, surface.view, 96, "blue WebView after covered tap") {
                    Color.blue(it) > 230 && Color.red(it) < 30
                }
                scenario.onActivity { tap(surface.view, 96) }
                awaitColor(scenario, surface.view, 96, "green WebView after uncovered tap") {
                    Color.green(it) > 230 && Color.blue(it) < 30
                }
                scenario.onActivity {
                    assertTrue(web.isAttachedToWindow)
                }
                assertEquals("1", evaluate(scenario, web, "window.clicks"))

                scenario.onActivity { tap(surface.view, 130) }
                await { evaluate(scenario, web, "document.activeElement.id") == "\"editor\"" }
                await {
                    var committed = false
                    scenario.onActivity {
                        val connection = web.onCreateInputConnection(EditorInfo())
                        committed = web.hasFocus() && connection?.commitText("Impasto", 1) == true
                    }
                    committed
                }
                await { evaluate(scenario, web, "document.getElementById('editor').value") == "\"Impasto\"" }
            } finally {
                scenario.onActivity { runtime.close() }
            }
        }
    }

    @Test
    fun glesWebViewUsesRectOverlayFallbackAndHandlesTouch() {
        assumeTrue("GLES fallback test runs only on GLES renderer", renderer == ImpastoGraphicsBackend.GLES)
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val intent = Intent(context, ImpastoActivity::class.java)
            .putExtra("script", "host-test/platform-views.js")
            .putExtra("impasto.renderer", "gles")
        ActivityScenario.launch<ImpastoActivity>(intent).use { scenario ->
            lateinit var runtime: ImpastoRuntime
            lateinit var surface: ImpastoSurface
            lateinit var web: WebView
            val presented = CountDownLatch(1)
            val loaded = CountDownLatch(1)
            scenario.onActivity { activity ->
                activity.findViewById<ViewGroup>(android.R.id.content).removeAllViews()
                val factory = object : PlatformViewFactory {
                    @android.annotation.SuppressLint("SetJavaScriptEnabled")
                    override fun create(context: android.content.Context) = WebView(context).also { view ->
                        web = view
                        view.settings.javaScriptEnabled = true
                        view.webViewClient = object : android.webkit.WebViewClient() {
                            override fun onPageFinished(view: WebView, url: String) = loaded.countDown()
                        }
                        view.loadDataWithBaseURL(null, """
                            <body style="margin:0;background:blue;height:100vh"
                                onclick="window.overlayClicks=(window.overlayClicks||0)+1">
                            </body>
                        """.trimIndent(), "text/html", "UTF-8", null)
                    }
                    override fun prefersSceneCompositing() = true
                    override fun dispose(view: View) { (view as WebView).destroy() }
                }
                runtime = ImpastoRuntime.create(
                    activity.applicationContext,
                    ImpastoRuntimeConfig(graphicsBackend = renderer),
                )
                val window = runtime.createWindow(activity, activity)
                surface = window.createSurface(
                    ImpastoSurfaceConfig(
                        platformViewFactories = mapOf("web" to factory),
                        onFirstFrameSubmitted = presented::countDown,
                    ),
                )
                val scriptCtx = runtime.createScriptContext(
                    ImpastoScriptContextConfig(script = "host-test/composited-webview.js"),
                )
                scriptCtx.prepare {
                    if (it.isFailure) throw AssertionError("GLES WebView fixture failed: ${it.exceptionOrNull()}")
                    assertTrue(surface.attachScript(scriptCtx) != 0L)
                }
                activity.setContentView(surface.view)
            }
            try {
                assertTrue(presented.await(10, TimeUnit.SECONDS))
                assertFalse("GLES must fall back to RECT_OVERLAY", surface.view.canSceneComposite("web"))
                assertTrue(loaded.await(10, TimeUnit.SECONDS))
                await {
                    var ready = false
                    scenario.onActivity { ready = web.isAttachedToWindow && web.width > 0 && web.height > 0 }
                    ready
                }
                scenario.onActivity { tapAt(surface.view, 96f, 80f) }
                await { evaluate(scenario, web, "window.overlayClicks") == "1" }
            } finally {
                scenario.onActivity { runtime.close() }
            }
        }
    }

    @Test
    fun compositedWebViewCoversPartialClipRoundedTouchTransformImeAndOcclusionMatrix() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val intent = Intent(context, ImpastoActivity::class.java)
            .putExtra("script", "host-test/platform-views.js")
            .putExtra("impasto.renderer", "gles")
        ActivityScenario.launch<ImpastoActivity>(intent).use { scenario ->
            lateinit var runtime: ImpastoRuntime
            lateinit var surface: ImpastoSurface
            lateinit var quadWeb: WebView
            lateinit var roundWeb: WebView
            lateinit var xformWeb: WebView
            lateinit var mainWeb: WebView
            val presented = CountDownLatch(1)
            val allLoaded = CountDownLatch(4)
            scenario.onActivity { activity ->
                activity.findViewById<ViewGroup>(android.R.id.content).removeAllViews()
                fun makeWeb(html: String, onCreated: (WebView) -> Unit) = object : PlatformViewFactory {
                    @android.annotation.SuppressLint("SetJavaScriptEnabled")
                    override fun create(context: android.content.Context) = WebView(context).also { view ->
                        onCreated(view)
                        view.settings.javaScriptEnabled = true
                        view.webViewClient = object : android.webkit.WebViewClient() {
                            override fun onPageFinished(v: WebView, url: String) = allLoaded.countDown()
                        }
                        view.loadDataWithBaseURL(null, html, "text/html", "UTF-8", null)
                    }
                    override fun prefersSceneCompositing() = true
                    override fun dispose(view: View) { (view as WebView).destroy() }
                }
                val factories = mapOf(
                    "webQuad" to makeWeb("""
                        <meta name="viewport" content="width=device-width,initial-scale=1">
                        <body style="margin:0;width:200px;height:200px;position:relative;overflow:hidden">
                          <div style="position:absolute;left:0;top:0;width:100px;height:100px;background:#ff0000"></div>
                          <div style="position:absolute;left:100px;top:0;width:100px;height:100px;background:#00ff00"></div>
                          <div style="position:absolute;left:0;top:100px;width:100px;height:100px;background:#0000ff"></div>
                          <div style="position:absolute;left:100px;top:100px;width:100px;height:100px;background:#ffff00"></div>
                        </body>
                    """.trimIndent()) { quadWeb = it },
                    "webRound" to makeWeb("""
                        <meta name="viewport" content="width=device-width,initial-scale=1">
                        <body style="margin:0;width:140px;height:140px;background:#0000ff"
                            onclick="window.roundClicks=(window.roundClicks||0)+1"></body>
                    """.trimIndent()) { roundWeb = it },
                    "webXform" to makeWeb("""
                        <meta name="viewport" content="width=device-width,initial-scale=1">
                        <body style="margin:0;width:120px;height:120px;background:#ff0000"
                            onclick="window.xformClicks=(window.xformClicks||0)+1"></body>
                    """.trimIndent()) { xformWeb = it },
                    "webMain" to makeWeb("""
                        <meta name="viewport" content="width=device-width,initial-scale=1">
                        <body style="margin:0;background:#112244;height:600px"
                            onpointerdown="window.downs=(window.downs||0)+1"
                            onpointercancel="window.cancels=(window.cancels||0)+1">
                          <input id="inp" style="position:absolute;left:8px;top:8px;width:140px;height:36px">
                          <textarea id="ta" style="position:absolute;left:8px;top:52px;width:140px;height:44px"></textarea>
                          <canvas id="gl" width="80" height="40" style="position:absolute;left:8px;top:104px"></canvas>
                          <script>
                            const gl = document.getElementById('gl').getContext('webgl2') || document.getElementById('gl').getContext('webgl');
                            window.hasWebGl = !!gl;
                            if (gl) { gl.clearColor(0, 1, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT); }
                          </script>
                        </body>
                    """.trimIndent()) { mainWeb = it },
                )
                runtime = ImpastoRuntime.create(
                    activity.applicationContext,
                    ImpastoRuntimeConfig(graphicsBackend = renderer),
                )
                val window = runtime.createWindow(activity, activity)
                surface = window.createSurface(
                    ImpastoSurfaceConfig(
                        platformViewFactories = factories,
                        onFirstFrameSubmitted = presented::countDown,
                    ),
                )
                val scriptCtx = runtime.createScriptContext(
                    ImpastoScriptContextConfig(script = "host-test/composited-webview-matrix.js"),
                )
                scriptCtx.prepare {
                    if (it.isFailure) throw AssertionError("Matrix fixture failed: ${it.exceptionOrNull()}")
                    assertTrue(surface.attachScript(scriptCtx) != 0L)
                }
                activity.setContentView(surface.view)
            }
            try {
                assertTrue(presented.await(10, TimeUnit.SECONDS))
                assumeTrue("Renderer cannot import hardware buffers", surface.view.canSceneComposite("webQuad"))
                assertTrue(allLoaded.await(10, TimeUnit.SECONDS))

                // 1. Partial top-left clip: (50, 50) must show bottom-right YELLOW (#ffff00) quadrant without offset drift.
                awaitColorAt(scenario, surface.view, 50f, 50f, "partial top-left clipped bottom-right yellow quadrant") {
                    Color.red(it) > 220 && Color.green(it) > 220 && Color.blue(it) < 35
                }

                // 2. Rounded corner clipping: (4, 114) outside r=48 is magenta (#ff00ff), tap passes through to cyan (#00ffff).
                awaitColorAt(scenario, surface.view, 4f, 114f, "rounded corner outside clip shows magenta background") {
                    Color.red(it) > 220 && Color.green(it) < 35 && Color.blue(it) > 220
                }
                scenario.onActivity { tapAt(surface.view, 4f, 114f) }
                awaitColorAt(scenario, surface.view, 4f, 114f, "rounded corner tap turns background cyan") {
                    Color.red(it) < 35 && Color.green(it) > 220 && Color.blue(it) > 220
                }
                assertEquals("null", evaluate(scenario, roundWeb, "window.roundClicks"))
                scenario.onActivity { tapAt(surface.view, 70f, 180f) }
                await { evaluate(scenario, roundWeb, "window.roundClicks") == "1" }

                // 3. Opacity 0.5 + scale 0.75: edge (205, 15) is unclipped white, center (260, 70) is blended pink & clickable.
                awaitColorAt(scenario, surface.view, 205f, 15f, "scaled outer corner is white") {
                    Color.red(it) > 235 && Color.green(it) > 235 && Color.blue(it) > 235
                }
                awaitColorAt(scenario, surface.view, 260f, 70f, "opacity 0.5 red over white blends to salmon") {
                    Color.red(it) > 220 && Color.green(it) in 80..220 && Color.blue(it) in 80..220
                }
                scenario.onActivity { tapAt(surface.view, 260f, 70f) }
                await { evaluate(scenario, xformWeb, "window.xformClicks") == "1" }

                // 4. WebView <input> + <textarea> CJK IME composition & commit + focus round-trip with Impasto field.
                scenario.onActivity { tapAt(surface.view, 50f, 296f) }
                await { evaluate(scenario, mainWeb, "document.activeElement.id") == "\"inp\"" }
                await {
                    var ok = false
                    scenario.onActivity {
                        val ic = mainWeb.onCreateInputConnection(EditorInfo())
                        ok = mainWeb.hasFocus() &&
                            ic?.setComposingText("ni", 1) == true &&
                            ic.commitText("你好Impasto", 1)
                    }
                    ok
                }
                await { evaluate(scenario, mainWeb, "document.getElementById('inp').value") == "\"你好Impasto\"" }

                scenario.onActivity { tapAt(surface.view, 50f, 340f) }
                await { evaluate(scenario, mainWeb, "document.activeElement.id") == "\"ta\"" }
                // Round-trip focus to Impasto field at (260, 294) -> turns green (#00ff00), then back to WebView.
                scenario.onActivity { tapAt(surface.view, 260f, 294f) }
                awaitColorAt(scenario, surface.view, 260f, 294f, "Impasto field focused turns green") {
                    Color.green(it) > 220 && Color.red(it) < 35
                }
                scenario.onActivity { assertFalse(mainWeb.hasFocus()) }
                scenario.onActivity { tapAt(surface.view, 50f, 296f) }
                awaitColorAt(scenario, surface.view, 260f, 294f, "Impasto field blurred restores dark gray") {
                    Color.green(it) < 90 && Color.red(it) < 90
                }

                // 5. Check WebGL canvas probe + scroll WebView content.
                val webGl = evaluate(scenario, mainWeb, "window.hasWebGl")
                val glColor = evaluate(scenario, mainWeb, """
                    (() => {
                      const c = document.getElementById('gl');
                      const g = c.getContext('webgl2') || c.getContext('webgl');
                      if (!g) return 'none';
                      const px = new Uint8Array(4);
                      g.readPixels(10, 10, 1, 1, g.RGBA, g.UNSIGNED_BYTE, px);
                      return Array.from(px).join(',');
                    })()
                """.trimIndent())
                // WebGL rendered inside WebView canvas; log PixelCopy color at canvas region (40, 390) before scrolling.
                val canvasPx = sampleAt(scenario, surface.view, 40f, 390f)
                Log.i("ImpastoMatrix", "WebGL present=$webGl glReadPixels=$glColor scenePixel=${canvasPx?.let { Integer.toHexString(it) }}")
                scenario.onActivity { mainWeb.scrollTo(0, 60) }
                await { evaluate(scenario, mainWeb, "window.scrollY > 0") == "true" }

                // 6. Mid-gesture cancelIfCovered + accessibility hide when overlay covers mainWeb.
                evaluate(scenario, mainWeb, "window.downs = 0; window.cancels = 0; true")
                scenario.onActivity { tapAt(surface.view, 260f, 408f) }
                scenario.onActivity {
                    val down = MotionEvent.obtain(SystemClock.uptimeMillis(), SystemClock.uptimeMillis(), MotionEvent.ACTION_DOWN, 120f * surface.view.density, 390f * surface.view.density, 0)
                    surface.view.dispatchTouchEvent(down)
                    down.recycle()
                }
                await { evaluate(scenario, mainWeb, "window.downs") == "1" }
                await {
                    var hiddenForA11y = false
                    scenario.onActivity {
                        val slotClip = mainWeb.parent as? View
                        hiddenForA11y = slotClip?.importantForAccessibility == View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS &&
                            !mainWeb.hasFocus()
                    }
                    hiddenForA11y
                }
                await { evaluate(scenario, mainWeb, "window.cancels") == "1" }

                // 7. Sample Choreographer frame intervals on Pixel 9 across 20 frames.
                val intervalsNs = mutableListOf<Long>()
                val doneFrames = CountDownLatch(1)
                scenario.onActivity {
                    var lastNs = 0L
                    var count = 0
                    val cb = object : Choreographer.FrameCallback {
                        override fun doFrame(frameTimeNanos: Long) {
                            if (lastNs != 0L) intervalsNs += (frameTimeNanos - lastNs)
                            lastNs = frameTimeNanos
                            if (++count < 21) Choreographer.getInstance().postFrameCallback(this)
                            else doneFrames.countDown()
                        }
                    }
                    Choreographer.getInstance().postFrameCallback(cb)
                }
                assertTrue(doneFrames.await(3, TimeUnit.SECONDS))
                val sortedMs = intervalsNs.map { it / 1_000_000.0 }.sorted()
                val p50 = sortedMs[sortedMs.size / 2]
                val p95 = sortedMs[(sortedMs.size * 95) / 100]
                Log.i("ImpastoMatrix", "Pixel9 frame intervals ms: p50=${"%.2f".format(p50)} p95=${"%.2f".format(p95)} samples=${sortedMs.size}")
            } finally {
                scenario.onActivity { runtime.close() }
            }
        }
    }

    private fun evaluate(scenario: ActivityScenario<ImpastoActivity>, web: WebView, script: String): String? {
        val result = java.util.concurrent.ArrayBlockingQueue<String>(1)
        scenario.onActivity { web.evaluateJavascript(script) { result.offer(it) } }
        return result.poll(2, TimeUnit.SECONDS)
    }

    private fun tap(view: ImpastoView, x: Int) = tapAt(view, x.toFloat(), 80f)

    private fun tapAt(view: ImpastoView, x: Float, y: Float) {
        val whenDown = SystemClock.uptimeMillis()
        for (action in listOf(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_UP)) {
            val event = MotionEvent.obtain(whenDown, SystemClock.uptimeMillis(), action, x * view.density, y * view.density, 0)
            try {
                view.dispatchTouchEvent(event)
            } finally {
                event.recycle()
            }
        }
    }

    private fun awaitColor(
        scenario: ActivityScenario<ImpastoActivity>,
        view: ImpastoView,
        x: Int,
        description: String,
        matches: (Int) -> Boolean,
    ) = awaitColorAt(scenario, view, x.toFloat(), 80f, description, matches)

    private fun awaitColorAt(
        scenario: ActivityScenario<ImpastoActivity>,
        view: ImpastoView,
        x: Float,
        y: Float,
        description: String,
        matches: (Int) -> Boolean,
    ) {
        var last: Int? = null
        try {
            await { sampleAt(scenario, view, x, y).also { last = it }?.let(matches) == true }
        } catch (error: AssertionError) {
            throw AssertionError("Expected $description at ($x, $y), got ${last?.let { Integer.toHexString(it) }}", error)
        }
    }

    private fun sampleAt(
        scenario: ActivityScenario<ImpastoActivity>,
        view: ImpastoView,
        x: Float,
        y: Float,
    ): Int? {
        val done = CountDownLatch(1)
        var result: Int? = null
        scenario.onActivity {
            val surface = view.getChildAt(0) as SurfaceView
            val bitmap = Bitmap.createBitmap(surface.width, surface.height, Bitmap.Config.ARGB_8888)
            PixelCopy.request(surface, bitmap, { status ->
                if (status == PixelCopy.SUCCESS) {
                    result = bitmap.getPixel((x * view.density).toInt(), (y * view.density).toInt())
                }
                bitmap.recycle()
                done.countDown()
            }, Handler(Looper.getMainLooper()))
        }
        return if (done.await(2, TimeUnit.SECONDS)) result else null
    }

    @Test
    fun sceneMountsANativeEditorAndReplacesProducerFrames() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val intent = Intent(context, ImpastoActivity::class.java)
            .putExtra("script", "host-test/platform-views.js")
            .putExtra("impasto.renderer", "gles")
        ActivityScenario.launch<ImpastoActivity>(intent).use { scenario ->
            lateinit var runtime: ImpastoRuntime
            lateinit var surface: ImpastoSurface
            lateinit var stream: ExternalTexture
            val presented = CountDownLatch(1)
            val destroyed = CountDownLatch(1)
            scenario.onActivity { activity ->
                val root = activity.findViewById<ViewGroup>(android.R.id.content)
                root.removeAllViews()
                val editor = object : PlatformViewFactory {
                    override fun create(context: android.content.Context) = EditText(context)
                    override fun dispose(view: View) { destroyed.countDown() }
                }
                runtime = ImpastoRuntime.create(
                    activity.applicationContext,
                    ImpastoRuntimeConfig(graphicsBackend = renderer),
                )
                val window = runtime.createWindow(activity, activity)
                surface = window.createSurface(
                    ImpastoSurfaceConfig(
                        platformViewFactories = mapOf("edit" to editor),
                        onFirstFrameSubmitted = presented::countDown,
                    ),
                )
                val scriptCtx = runtime.createScriptContext(
                    ImpastoScriptContextConfig(script = "host-test/platform-views.js"),
                )
                scriptCtx.prepare {
                    assertTrue(it.isSuccess)
                    assertTrue(surface.attachScript(scriptCtx) != 0L)
                }
                activity.setContentView(surface.view)
                stream = surface.openExternalTexture("camera", 16, 16)
            }
            assertTrue(presented.await(10, TimeUnit.SECONDS))
            await {
                var ready = false
                scenario.onActivity { ready = editor(surface.view)?.width?.let { it > 0 } ?: false }
                ready
            }
            scenario.onActivity {
                val field = requireNotNull(editor(surface.view))
                field.requestFocus()
                val key = KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_A)
                assertTrue(surface.view.dispatchKeyEvent(key))
                assertEquals("a", field.text.toString())
            }
            try {
                for (color in listOf(Color.RED, Color.BLUE)) {
                    val canvas = stream.surface.lockCanvas(null)
                    canvas.drawColor(color)
                    stream.surface.unlockCanvasAndPost(canvas)
                    await { pixel(scenario, surface.view, color) }
                }
                scenario.onActivity {
                    stream.close()
                    stream = surface.openExternalTexture("camera", 16, 16, ExternalTexture.Format.CAMERA_YUV)
                }
                ImageWriter.newInstance(stream.surface, 2).use { writer ->
                    queueYuv(writer, 128, 128, 128)
                    await { pixel(scenario, surface.view, Color.rgb(130, 130, 130), tolerance = 2) }
                    queueYuv(writer, 81, 90, 240)
                    await { pixel(scenario, surface.view, Color.RED, tolerance = 40) }
                    queueYuv(writer, 41, 240, 110)
                    await { pixel(scenario, surface.view, Color.BLUE, tolerance = 40) }
                }
            } finally {
                scenario.onActivity { runtime.close() }
            }
            assertTrue(destroyed.await(2, TimeUnit.SECONDS))
        }
    }

    private fun queueYuv(writer: ImageWriter, y: Int, u: Int, v: Int) {
        val image = writer.dequeueInputImage()
        val values = intArrayOf(y, u, v)
        for ((index, plane) in image.planes.withIndex()) {
            val divisor = if (index == 0) 1 else 2
            val data = plane.buffer
            val start = data.position()
            for (row in 0 until image.height / divisor) {
                for (column in 0 until image.width / divisor) {
                    data.put(start + row * plane.rowStride + column * plane.pixelStride, values[index].toByte())
                }
            }
        }
        writer.queueInputImage(image)
    }

    private fun pixel(scenario: ActivityScenario<ImpastoActivity>, view: ImpastoView, color: Int, tolerance: Int = 0): Boolean {
        val done = CountDownLatch(1)
        var matches = false
        scenario.onActivity {
            val surface = view.getChildAt(0) as SurfaceView
            val bitmap = Bitmap.createBitmap(surface.width, surface.height, Bitmap.Config.ARGB_8888)
            PixelCopy.request(surface, bitmap, { status ->
                // An empty script has no other solid red or blue pixels.
                if (status == PixelCopy.SUCCESS) {
                    val x = (32 * view.density).toInt()
                    for (y in 0 until bitmap.height) {
                        val pixel = bitmap.getPixel(x, y)
                        if (kotlin.math.abs(Color.red(pixel) - Color.red(color)) <= tolerance &&
                            kotlin.math.abs(Color.green(pixel) - Color.green(color)) <= tolerance &&
                            kotlin.math.abs(Color.blue(pixel) - Color.blue(color)) <= tolerance
                        ) {
                            matches = true
                            break
                        }
                    }
                }
                bitmap.recycle()
                done.countDown()
            }, Handler(Looper.getMainLooper()))
        }
        return done.await(2, TimeUnit.SECONDS) && matches
    }

    private fun editor(view: View): EditText? {
        if (view is EditText) return view
        if (view is ViewGroup) {
            for (index in 0 until view.childCount) {
                editor(view.getChildAt(index))?.let { return it }
            }
        }
        return null
    }

    private fun await(condition: () -> Boolean) {
        val deadline = SystemClock.uptimeMillis() + 10_000
        while (SystemClock.uptimeMillis() < deadline) {
            if (condition()) return
            SystemClock.sleep(30)
        }
        throw AssertionError("The scene did not expose the expected Android content")
    }
}
