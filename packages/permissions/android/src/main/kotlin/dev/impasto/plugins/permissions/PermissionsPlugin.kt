package dev.impasto.plugins.permissions

import android.app.Activity
import androidx.activity.result.ActivityResultRegistryOwner
import dev.impasto.host.ImpastoRuntime
import org.json.JSONArray
import org.json.JSONObject

/** Android permission operations routed through the active Activity. */
object PermissionsPlugin {
    private const val NAME = "@impasto/permissions"

    fun register(runtime: ImpastoRuntime, enabled: Set<String>? = null) {
        var pendingState = runtime.takeRetainedPluginState(NAME) as? Permissions.Pending
        var boundActivity: Activity? = null
        var permissions: Permissions? = null

        fun bind(activity: Activity?): Permissions? {
            if (activity === boundActivity && permissions != null) return permissions
            permissions?.let { current ->
                pendingState = current.unbind()
            }
            boundActivity = activity
            permissions = activity?.let { act ->
                Permissions(
                    act,
                    (act as? ActivityResultRegistryOwner)?.activityResultRegistry,
                    pendingState.also { pendingState = null },
                    enabled,
                    runtime::isNativeRequestPending,
                ) { id, statuses, error ->
                    runtime.completeNativeRequest(
                        id,
                        statuses?.let { JSONArray(it.toList()).toString() },
                        error?.encode(),
                    )
                }
            }
            return permissions
        }

        bind(runtime.activeActivity)
        val listener = runtime.addWindowLifecycleListener { window, attached ->
            if (attached) bind(window.activity)
            else if (boundActivity === window.activity) {
                pendingState = permissions?.unbind()
                permissions = null
                boundActivity = null
            }
        }

        runtime.registerNativePlugin(
            NAME,
            hasPendingState = { permissions?.hasPendingRequest == true || pendingState != null },
            detach = { retain ->
                listener.close()
                val res = if (retain) {
                    permissions?.unbind() ?: pendingState
                } else {
                    permissions?.close()
                    null
                }
                permissions = null
                boundActivity = null
                pendingState = null
                res
            },
        ) { request ->
            val current = bind(request.activity)
            if (current == null) {
                request.fail(PermissionFailure("host-unavailable", "No attached Activity can inspect permissions").encode())
                return@registerNativePlugin
            }
            val capabilities = current.capabilities
            try {
                when (request.operation) {
                    "$NAME/status" -> request.resolve(capabilities.status(request.payload))
                    "$NAME/rationale" -> request.resolve(capabilities.rationale(request.payload).toString())
                    "$NAME/service" -> request.resolve(capabilities.service(request.payload))
                    "$NAME/settings" -> request.resolve(capabilities.openSettings(request.payload).toString())
                    "$NAME/limitedPicker" -> request.resolve("false")
                    "$NAME/request" -> {
                        val names = JSONObject(request.payload).getJSONArray("names")
                        current.request(request.id, List(names.length()) { names.getString(it) })
                    }
                    else -> request.fail("Unknown permission operation")
                }
            } catch (failure: PermissionFailure) {
                request.fail(failure.encode())
            }
        }
    }

    private fun PermissionFailure.encode(): String =
        JSONObject().put("code", code).put("message", message).toString()
}
