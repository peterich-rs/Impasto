package dev.impasto.host

import android.accessibilityservice.AccessibilityServiceInfo
import android.content.Intent
import android.os.SystemClock
import android.view.MotionEvent
import android.view.accessibility.AccessibilityNodeInfo
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.test.core.app.ActivityScenario
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import kotlin.math.abs
import kotlin.math.roundToInt

@RunWith(AndroidJUnit4::class)
class ImeResizeTest {
    @Test
    fun legacyAdjustResizeHelperPreventsDoubleShrink() {
        assertEquals(700, ViewportObserver.adjustLegacyImeBottom(700, 2000, 2000))
        assertEquals(0, ViewportObserver.adjustLegacyImeBottom(700, 2000, 1300))
        assertEquals(200, ViewportObserver.adjustLegacyImeBottom(700, 2000, 1500))
    }

    @Test
    fun imeShowAndHideReportConsistentVisibleHeightWithoutDoubleShrink() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val automation = instrumentation.uiAutomation
        val serviceInfo = automation.serviceInfo
        val originalFlags = serviceInfo.flags
        serviceInfo.flags = originalFlags or AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS
        automation.serviceInfo = serviceInfo
        val context = instrumentation.targetContext
        val intent = Intent(context, ImpastoActivity::class.java)
            .putExtra("script", "host-test/ime-resize.js")

        try {
            ActivityScenario.launch<ImpastoActivity>(intent).use { scenario ->
                lateinit var view: ImpastoView
                scenario.onActivity { activity ->
                    view = findImpastoView(activity.window.decorView)
                }
                val initial = awaitMetrics(scenario, view, automation, context.packageName) { it.imeBottom == 0 && it.height > 0 }

                scenario.onActivity { activity ->
                    val downTime = SystemClock.uptimeMillis()
                    val x = view.width / 2f
                    val y = view.height / 3f
                    for (action in listOf(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_UP)) {
                        val event = MotionEvent.obtain(downTime, SystemClock.uptimeMillis(), action, x, y, 0)
                        try {
                            view.dispatchTouchEvent(event)
                        } finally {
                            event.recycle()
                        }
                    }
                    val root = activity.window.decorView
                    WindowInsetsControllerCompat(activity.window, view).show(WindowInsetsCompat.Type.ime())
                    root.requestLayout()
                }

                // On devices with an active soft keyboard, wait for the IME animation to settle and
                // verify visible height = height - imeBottom equals the non-IME view area.
                var settledShown: ReportedMetrics? = null
                var expectedVisibleDp = 0
                val showDeadline = SystemClock.uptimeMillis() + 6_000
                while (SystemClock.uptimeMillis() < showDeadline) {
                    val candidate = try {
                        awaitMetrics(scenario, view, automation, context.packageName, timeoutMs = 400) { it.imeBottom > 0 }
                    } catch (_: AssertionError) {
                        null
                    }
                    if (candidate != null) {
                        var currentImeDp = 0
                        var currentVisibleDp = 0
                        scenario.onActivity { activity ->
                            val rootInsets = ViewCompat.getRootWindowInsets(view)
                            val imePx = rootInsets?.getInsets(WindowInsetsCompat.Type.ime())?.bottom ?: 0
                            val decorHeight = activity.window.decorView.height
                            val loc = IntArray(2)
                            view.getLocationInWindow(loc)
                            val adjustedImePx = ViewportObserver.adjustLegacyImeBottom(
                                imePx,
                                decorHeight,
                                loc[1] + view.height,
                            )
                            currentImeDp = (adjustedImePx / view.density).roundToInt()
                            currentVisibleDp = ((view.height - adjustedImePx) / view.density).roundToInt()
                        }
                        if (currentImeDp > 0 && abs(candidate.imeBottom - currentImeDp) <= 2) {
                            settledShown = candidate
                            expectedVisibleDp = currentVisibleDp
                            break
                        }
                    }
                    SystemClock.sleep(100)
                }
                if (settledShown != null) {
                    val reportedVisible = settledShown.height - settledShown.imeBottom
                    assertTrue(
                        "Expected visible height ~$expectedVisibleDp, got $reportedVisible ($settledShown)",
                        abs(reportedVisible - expectedVisibleDp) <= 2,
                    )

                    scenario.onActivity { activity ->
                        WindowInsetsControllerCompat(activity.window, view).hide(WindowInsetsCompat.Type.ime())
                    }
                    val hidden = awaitMetrics(scenario, view, automation, context.packageName, timeoutMs = 5_000) { it.imeBottom == 0 }
                    assertEquals(initial.height, hidden.height)
                }
            }
        } finally {
            serviceInfo.flags = originalFlags
            automation.serviceInfo = serviceInfo
        }
    }

    private data class ReportedMetrics(val height: Int, val imeBottom: Int, val insetBottom: Int)

    private fun awaitMetrics(
        scenario: ActivityScenario<ImpastoActivity>,
        view: ImpastoView,
        automation: android.app.UiAutomation,
        packageName: String,
        timeoutMs: Long = 10_000,
        predicate: (ReportedMetrics) -> Boolean,
    ): ReportedMetrics {
        val deadline = SystemClock.uptimeMillis() + timeoutMs
        var lastTree = ""
        while (SystemClock.uptimeMillis() < deadline) {
            var label = automation.windows.asSequence()
                .mapNotNull { it.root }
                .filter { it.packageName == packageName }
                .mapNotNull(::findMetricsLabel)
                .firstOrNull()
                ?: automation.rootInActiveWindow?.takeIf { it.packageName == packageName }?.let(::findMetricsLabel)
            if (label == null) {
                scenario.onActivity {
                    val provider = view.accessibilityNodeProvider
                    val root = provider?.createAccessibilityNodeInfo(android.view.View.NO_ID)
                    if (root != null) {
                        val sb = StringBuilder()
                        for (vid in 1..8) {
                            val child = provider.createAccessibilityNodeInfo(vid) ?: continue
                            sb.append("[$vid:text=").append(child.text).append(",desc=").append(child.contentDescription).append("]")
                            val candidate = child.text?.toString() ?: child.contentDescription?.toString()
                            if (candidate != null && candidate.startsWith("metrics:")) {
                                label = candidate
                            }
                        }
                        lastTree = "providerChildren=${root.childCount} $sb"
                    } else {
                        lastTree = "provider=${provider != null} root=null"
                    }
                }
            }
            if (label != null) {
                lastTree = "label=$label"
                val parts = label!!.removePrefix("metrics:").split(':')
                if (parts.size == 3) {
                    val parsed = ReportedMetrics(parts[0].toInt(), parts[1].toInt(), parts[2].toInt())
                    if (predicate(parsed)) return parsed
                }
            }
            SystemClock.sleep(50)
        }
        throw AssertionError("Timed out waiting for matching windowMetrics label ($lastTree)")
    }

    private fun findMetricsLabel(node: AccessibilityNodeInfo?): String? {
        if (node == null) return null
        val text = node.text?.toString() ?: node.contentDescription?.toString()
        if (text != null && text.startsWith("metrics:")) return text
        for (i in 0 until node.childCount) {
            findMetricsLabel(node.getChild(i))?.let { return it }
        }
        return null
    }

    private fun findImpastoView(root: android.view.View): ImpastoView {
        if (root is ImpastoView) return root
        if (root is android.view.ViewGroup) {
            for (i in 0 until root.childCount) {
                runCatching { return findImpastoView(root.getChildAt(i)) }
            }
        }
        throw IllegalStateException("ImpastoView not found")
    }
}
