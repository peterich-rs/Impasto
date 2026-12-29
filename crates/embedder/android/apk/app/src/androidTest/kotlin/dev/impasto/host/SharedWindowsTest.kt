package dev.impasto.host

import android.app.Dialog
import android.content.Intent
import android.os.SystemClock
import android.view.ViewGroup
import android.widget.FrameLayout
import androidx.test.core.app.ActivityScenario
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class SharedWindowsTest {
    @Test
    fun twoWindowsShareApplicationValuesAndKeepIndependentViewports() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val intent = Intent(context, ImpastoActivity::class.java).putExtra("script", "host-test/editor.js")
        ActivityScenario.launch<ImpastoActivity>(intent).use { scenario ->
            lateinit var runtime: ImpastoRuntime
            lateinit var group: SharedStateGroup
            lateinit var firstWindow: ImpastoWindow
            lateinit var secondWindow: ImpastoWindow
            lateinit var first: ImpastoSurface
            lateinit var second: ImpastoSurface
            lateinit var dialog: Dialog
            scenario.onActivity { activity ->
                runtime = ImpastoRuntime.create(
                    activity.applicationContext,
                    ImpastoRuntimeConfig(graphicsBackend = ImpastoGraphicsBackend.GLES),
                )
                group = runtime.createSharedStateGroup()
                firstWindow = runtime.createWindow(activity, activity)
                secondWindow = runtime.createWindow(activity, activity)
                first = firstWindow.createSurface(ImpastoSurfaceConfig(sharedStateGroup = group))
                second = secondWindow.createSurface(ImpastoSurfaceConfig(sharedStateGroup = group))
                val firstScript = runtime.createScriptContext(
                    ImpastoScriptContextConfig(
                        script = "host-test/window-state.js",
                        sharedStateGroup = group,
                    ),
                )
                val secondScript = runtime.createScriptContext(
                    ImpastoScriptContextConfig(
                        script = "host-test/window-state.js",
                        sharedStateGroup = group,
                    ),
                )
                firstScript.prepare { result ->
                    assertTrue(result.isSuccess)
                    assertNotEquals(0L, first.attachScript(firstScript))
                }
                secondScript.prepare { result ->
                    assertTrue(result.isSuccess)
                    assertNotEquals(0L, second.attachScript(secondScript))
                }
                activity.addContentView(first.view, FrameLayout.LayoutParams(480, 420))
                dialog = Dialog(activity).apply {
                    setContentView(second.view)
                    show()
                    window?.setLayout(640, 500)
                }
            }
            try {
                val firstWidth = await(first) { it.has("width") }.getString("width")
                val secondWidth = await(second) { it.has("width") }.getString("width")
                assertNotEquals(firstWidth, secondWidth)
                scenario.onActivity { NativeBridge.nativeBackGesture(first.view.handle, 3, 0f) }
                assertEquals(firstWidth, await(first) { it.optString("shared") == "1" }.getString("width"))
                assertEquals(secondWidth, await(second) { it.optString("shared") == "1" }.getString("width"))
                scenario.onActivity {
                    (first.view.parent as ViewGroup).removeView(first.view)
                    first.close()
                    dialog.window?.setLayout(560, 500)
                    NativeBridge.nativeBackGesture(second.view.handle, 3, 0f)
                }
                val resized = await(second) {
                    it.optString("shared") == "2" && it.optString("width") != secondWidth
                }
                assertTrue(resized.getString("width").toFloat() < secondWidth.toFloat())
            } finally {
                scenario.onActivity {
                    dialog.dismiss()
                    runtime.close()
                }
            }
        }
    }

    private fun await(surface: ImpastoSurface, condition: (JSONObject) -> Boolean): JSONObject {
        val deadline = SystemClock.uptimeMillis() + 10_000
        var last = JSONObject()
        while (SystemClock.uptimeMillis() < deadline) {
            surface.exportState()?.let {
                last = JSONObject(it.substringAfter('\n'))
            }
            if (condition(last)) return last
            SystemClock.sleep(25)
        }
        throw AssertionError("Unexpected window snapshot: $last")
    }
}
