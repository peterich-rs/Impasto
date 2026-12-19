package dev.impasto.host

import dev.impasto.host.WindowLifecycle.State
import org.junit.Assert.assertEquals
import org.junit.Test

class WindowLifecycleTest {
    @Test
    fun detachBeforeActivityStatePublishesHidden() {
        val published = mutableListOf<State>()
        val lifecycle = WindowLifecycle(focused = true, initiallyAttached = true) { published += it }

        lifecycle.attachmentChanged(false)
        assertEquals(listOf(State.HIDDEN), published)

        // Activity arriving while still detached must stay HIDDEN without duplicate publish.
        lifecycle.activityChanged(State.RESUMED)
        assertEquals(listOf(State.HIDDEN), published)

        // Reattaching publishes the current activity state.
        lifecycle.attachmentChanged(true)
        assertEquals(listOf(State.HIDDEN, State.RESUMED), published)
    }

    @Test
    fun focusRefinesResumedActivityOnlyWhenAttached() {
        val published = mutableListOf<State>()
        val lifecycle = WindowLifecycle(focused = false, initiallyAttached = true) { published += it }

        lifecycle.activityChanged(State.RESUMED)
        assertEquals(listOf(State.INACTIVE), published)

        lifecycle.focusChanged(true)
        assertEquals(listOf(State.INACTIVE, State.RESUMED), published)

        lifecycle.attachmentChanged(false)
        assertEquals(listOf(State.INACTIVE, State.RESUMED, State.HIDDEN), published)
    }
}
