package dev.impasto.host

import android.app.Activity
import org.json.JSONObject

/** A one-shot call from a Rust module to an installed platform plugin. */
class ImpastoNativeRequest internal constructor(
    val id: Long,
    val operation: String,
    val payload: String,
    val runtime: ImpastoRuntime,
    val window: ImpastoWindow?,
) {
    val activity: Activity? get() = window?.activity ?: runtime.activeActivity
    val view: ImpastoView? get() = window?.primaryView ?: runtime.activeView

    val isPending: Boolean
        get() = window?.isNativeRequestPending(id) ?: runtime.isNativeRequestPending(id)

    fun resolve(payload: String? = null): Boolean =
        window?.completeNativeRequest(id, payload, null)
            ?: runtime.completeNativeRequest(id, payload, null)

    fun fail(message: String): Boolean =
        window?.completeNativeRequest(id, null, message)
            ?: runtime.completeNativeRequest(id, null, message)

    fun resolveJson(value: Any?): Boolean = resolve(
        if (value is String) JSONObject.quote(value) else value?.toString() ?: "null",
    )

    fun fail(code: String, message: String): Boolean =
        fail(JSONObject().put("code", code).put("message", message).toString())
}
