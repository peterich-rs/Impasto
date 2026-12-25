package dev.impasto.plugins.webview

import org.json.JSONException
import org.junit.Assert.*
import org.junit.Test

class WebViewPolicyTest {
    @Test
    fun allowsHttpAndHttpsByDefault() {
        WebViewPolicy.validateLoadUrl("https://example.com/path", emptyList())
        WebViewPolicy.validateLoadUrl("http://localhost:8080/test", emptyList())
    }

    @Test
    fun rejectsForbiddenSchemesEvenWithAllowRules() {
        val allowAll =
            listOf(
                NavigationRuleSpec(scheme = "javascript", hostPattern = null, action = "allow"),
                NavigationRuleSpec(scheme = "file", hostPattern = null, action = "allow"),
                NavigationRuleSpec(scheme = "content", hostPattern = null, action = "allow"),
            )
        for (url in listOf("javascript:alert(1)", "file:///data/local/tmp/a", "content://media/1")) {
            val error =
                assertThrows(WebViewFailure::class.java) {
                    WebViewPolicy.validateLoadUrl(url, allowAll)
                }
            assertEquals("invalid-argument", error.code)
        }
    }

    @Test
    fun customSchemesRequireExplicitAllowRule() {
        val blocked =
            assertThrows(WebViewFailure::class.java) {
                WebViewPolicy.validateLoadUrl("myapp://open/item", emptyList())
            }
        assertEquals("invalid-argument", blocked.code)

        val rules =
            listOf(
                NavigationRuleSpec(scheme = "myapp", hostPattern = "open", action = "allow"),
            )
        WebViewPolicy.validateLoadUrl("myapp://open/item", rules)
    }

    @Test
    fun dispatchGuardedMapsExceptionsToStructuredErrorCodes() {
        val recorded = mutableListOf<Pair<String, String>>()
        WebViewPlugin.dispatchGuarded({ code, msg -> recorded.add(code to msg) }) {
            throw JSONException("bad json")
        }
        WebViewPlugin.dispatchGuarded({ code, msg -> recorded.add(code to msg) }) {
            throw IllegalArgumentException("bad arg")
        }
        WebViewPlugin.dispatchGuarded({ code, msg -> recorded.add(code to msg) }) {
            throw WebViewFailure("busy", "in use")
        }
        assertEquals(3, recorded.size)
        assertEquals("invalid-argument", recorded[0].first)
        assertTrue(recorded[0].second.isNotEmpty())
        assertEquals("invalid-argument" to "bad arg", recorded[1])
        assertEquals("busy" to "in use", recorded[2])
    }

    @Test
    fun multiProfileAllowsClearWhileFallbackGuardsMultiWindow() {
        assertFalse(
            WebViewPolicy.shouldBlockSharedClear(
                multiProfileSupported = true,
                activeHostCount = 2,
                totalActiveSessions = 4,
                localSessionCount = 2,
            )
        )
        assertTrue(
            WebViewPolicy.shouldBlockSharedClear(
                multiProfileSupported = false,
                activeHostCount = 2,
                totalActiveSessions = 2,
                localSessionCount = 1,
            )
        )
        assertFalse(
            WebViewPolicy.shouldBlockSharedClear(
                multiProfileSupported = false,
                activeHostCount = 1,
                totalActiveSessions = 2,
                localSessionCount = 2,
            )
        )
    }
}
