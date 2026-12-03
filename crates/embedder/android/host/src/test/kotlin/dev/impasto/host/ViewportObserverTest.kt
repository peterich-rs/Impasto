package dev.impasto.host

import org.junit.Assert.assertEquals
import org.junit.Test

class ViewportObserverTest {
    @Test
    fun edgeToEdgePreservesFullImeBottomOnLegacyApis() {
        assertEquals(
            840,
            ViewportObserver.adjustLegacyImeBottom(
                rawImeBottom = 840,
                decorHeight = 2400,
                viewBottomInWindow = 2400,
            ),
        )
    }

    @Test
    fun adjustResizeFullShrinkPreventsDoubleShrink() {
        // When adjustResize already shrank the content container by 840px (2400 -> 1560),
        // reporting 840px again would shrink engine layout twice.
        assertEquals(
            0,
            ViewportObserver.adjustLegacyImeBottom(
                rawImeBottom = 840,
                decorHeight = 2400,
                viewBottomInWindow = 1560,
            ),
        )
    }

    @Test
    fun adjustResizePartialShrinkSubtractsOnlyWindowShrinkageAndClampsAtZero() {
        assertEquals(
            140,
            ViewportObserver.adjustLegacyImeBottom(
                rawImeBottom = 840,
                decorHeight = 2400,
                viewBottomInWindow = 1700,
            ),
        )
        assertEquals(
            0,
            ViewportObserver.adjustLegacyImeBottom(
                rawImeBottom = 600,
                decorHeight = 2400,
                viewBottomInWindow = 1500,
            ),
        )
    }
}
