package dev.impasto.plugins.filesystem

import android.app.Activity
import androidx.activity.result.ActivityResultRegistryOwner
import dev.impasto.host.ImpastoRuntime
import org.json.JSONObject

/** Imports files and presents document dialogs through the attached Activity. */
object FileSystemPlugin {
    private const val name = "@impasto/file-system"

    fun register(runtime: ImpastoRuntime) {
        val state = runtime.takeRetainedPluginState(name) as? DocumentPicker.State ?: DocumentPicker.State()
        var boundActivity: Activity? = null
        var picker: DocumentPicker? = null

        fun bind(activity: Activity?): DocumentPicker? {
            if (activity === boundActivity && picker != null) return picker
            picker?.detach(retain = true)
            boundActivity = activity
            picker = (activity as? ActivityResultRegistryOwner)?.activityResultRegistry?.let { registry ->
                DocumentPicker(activity, registry, state) { id, value, failure ->
                    val error = failure?.let {
                        val code = when (it) {
                            is DocumentPicker.Cancelled -> "cancelled"
                            is SecurityException -> "permission-denied"
                            else -> "io"
                        }
                        JSONObject().put("code", code).put("message", it.message ?: "Document operation failed").toString()
                    }
                    runtime.completeNativeRequest(id, value?.toString(), error)
                }
            }
            return picker
        }

        bind(runtime.activeActivity)
        val listener = runtime.addWindowLifecycleListener { window, attached ->
            if (attached) bind(window.activity)
            else if (boundActivity === window.activity) {
                picker?.detach(retain = true)
                picker = null
                boundActivity = null
            }
        }

        runtime.registerNativePlugin(
            name,
            hasPendingState = { state.pending != null },
            detach = { retain ->
                listener.close()
                val res = picker?.detach(retain)
                picker = null
                boundActivity = null
                res
            },
        ) { request ->
            val action = request.operation.substringAfterLast('/')
            val current = bind(request.activity)
            if (current == null) request.fail("host-unavailable", "The window has no Activity Result registry")
            else if (action in setOf("pickFiles", "pickDirectory", "saveFile")) current.open(request, action)
            else request.fail("Unknown document operation")
        }
    }
}
