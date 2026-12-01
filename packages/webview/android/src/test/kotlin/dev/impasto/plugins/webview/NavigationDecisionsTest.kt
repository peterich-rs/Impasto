package dev.impasto.plugins.webview

import org.junit.Assert.*
import org.junit.Test

class NavigationDecisionsTest {
    @Test
    fun onlyMainFrameGetCanBeDeferred() {
        assertTrue(NavigationDecisions.canDefer("GET", true, true))
        assertFalse(NavigationDecisions.canDefer("POST", true, true))
        assertFalse(NavigationDecisions.canDefer("GET", false, true))
        assertFalse(NavigationDecisions.canDefer("GET", true, false))
    }

    @Test
    fun lateRepliesCannotResumeTimedOutOrSupersededRequests() {
        val decisions = NavigationDecisions()
        val results = mutableListOf<Boolean>()
        val superseded = decisions.request { results.add(it) }
        val timedOut = decisions.request { results.add(it) }
        decisions.resolve(superseded, true)
        decisions.resolve(timedOut, false)
        decisions.resolve(timedOut, true)
        val allowed = decisions.request { results.add(it) }
        decisions.resolve(allowed, true)
        decisions.cancel()
        assertEquals(listOf(false, false, true), results)
    }
}
