package dev.impasto.host

import android.os.Bundle
import android.util.Log
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.widget.FrameLayout
import androidx.fragment.app.Fragment

/**
 * Mounts one [ImpastoSurface] + [ImpastoScriptContext] for the lifetime of a Fragment's view.
 * Multiple [ImpastoFragment]s hosted in the same Activity automatically share one [ImpastoWindow].
 */
open class ImpastoFragment : Fragment() {
    protected var impastoRuntime: ImpastoRuntime? = null
        private set
    protected var impastoWindow: ImpastoWindow? = null
        private set
    protected var impastoSurface: ImpastoSurface? = null
        private set
    protected var impastoScriptContext: ImpastoScriptContext? = null
        private set

    protected open val script: String? = null
    protected open val restorationId: String? = null
    protected open val platformViewFactories: Map<String, PlatformViewFactory> = emptyMap()
    protected open fun registerPlugins(runtime: ImpastoRuntime) {}

    override fun onCreateView(inflater: LayoutInflater, container: ViewGroup?, state: Bundle?): View =
        FrameLayout(inflater.context)

    override fun onViewCreated(view: View, savedInstanceState: Bundle?) {
        super.onViewCreated(view, savedInstanceState)
        val activity = requireActivity()
        val runtime = ImpastoRuntime.default(activity.applicationContext)
        impastoRuntime = runtime
        registerPlugins(runtime)

        val window = ImpastoWindow.forActivity(
            activity,
            activity,
            runtime,
            ImpastoWindowConfig(backDispatcher = activity.onBackPressedDispatcher),
        )
        impastoWindow = window

        val surface = window.createSurface(
            ImpastoSurfaceConfig(
                restorationId = restorationId,
                platformViewFactories = platformViewFactories,
            ),
        )
        impastoSurface = surface

        val scriptContext = runtime.createScriptContext(ImpastoScriptContextConfig(script = script))
        impastoScriptContext = scriptContext
        scriptContext.prepare { result ->
            if (result.isFailure) {
                Log.e("Impasto", "ImpastoFragment failed to prepare script", result.exceptionOrNull())
                return@prepare
            }
            val currentSurface = impastoSurface
            if (currentSurface !== surface || impastoScriptContext !== scriptContext) {
                return@prepare
            }
            val generation = currentSurface.attachScript(scriptContext, restoreFromSurfaceState = true)
            if (generation == 0L) {
                Log.e("Impasto", "ImpastoFragment failed to attach prepared script")
            }
        }

        (view as FrameLayout).addView(
            surface.view,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            ),
        )
    }

    override fun onDestroyView() {
        impastoSurface?.close()
        impastoSurface = null
        impastoScriptContext?.close()
        impastoScriptContext = null
        impastoWindow = null
        impastoRuntime = null
        super.onDestroyView()
    }
}
