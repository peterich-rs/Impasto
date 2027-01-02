package dev.impasto.host

import android.content.ComponentCallbacks2
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class MemoryPressureTest {
    @Suppress("DEPRECATION")
    @Test
    fun trimLevelsPreserveRunningVsBackgroundOrdering() {
        assertEquals(
            ImpastoMemoryPressureLevel.MODERATE,
            ImpastoMemoryPressureLevel.fromAndroidTrimLevel(ComponentCallbacks2.TRIM_MEMORY_RUNNING_MODERATE),
        )
        assertEquals(
            ImpastoMemoryPressureLevel.MODERATE,
            ImpastoMemoryPressureLevel.fromAndroidTrimLevel(ComponentCallbacks2.TRIM_MEMORY_RUNNING_LOW),
        )
        assertEquals(
            ImpastoMemoryPressureLevel.CRITICAL,
            ImpastoMemoryPressureLevel.fromAndroidTrimLevel(ComponentCallbacks2.TRIM_MEMORY_RUNNING_CRITICAL),
        )
        assertEquals(
            ImpastoMemoryPressureLevel.BACKGROUND,
            ImpastoMemoryPressureLevel.fromAndroidTrimLevel(ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN),
        )
        assertEquals(
            ImpastoMemoryPressureLevel.BACKGROUND,
            ImpastoMemoryPressureLevel.fromAndroidTrimLevel(ComponentCallbacks2.TRIM_MEMORY_BACKGROUND),
        )
        assertEquals(
            ImpastoMemoryPressureLevel.BACKGROUND,
            ImpastoMemoryPressureLevel.fromAndroidTrimLevel(ComponentCallbacks2.TRIM_MEMORY_MODERATE),
        )
        assertEquals(
            ImpastoMemoryPressureLevel.CRITICAL,
            ImpastoMemoryPressureLevel.fromAndroidTrimLevel(ComponentCallbacks2.TRIM_MEMORY_COMPLETE),
        )
    }

    @Test
    fun releaseBuildsIgnoreDebugIntentExtrasAndValidateDeepLinks() {
        assertNull(LaunchIntentPolicy.debugOnlyExtra(debuggable = false, value = "evil.js"))
        assertEquals("dev.js", LaunchIntentPolicy.debugOnlyExtra(debuggable = true, value = "dev.js"))

        assertEquals(
            "https://example.com/item?id=1",
            LaunchIntentPolicy.sanitizeDeepLink("https://example.com/item?id=1"),
        )
        assertEquals("myapp://open/1", LaunchIntentPolicy.sanitizeDeepLink("myapp://open/1"))
        assertEquals(
            "myapp://open/1",
            LaunchIntentPolicy.sanitizeDeepLink("myapp://open/1", allowedSchemes = setOf("https", "MyApp")),
        )
        assertNull(LaunchIntentPolicy.sanitizeDeepLink(""))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("   "))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink(" https://example.com/item?id=1 "))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("\nhttps://example.com/item"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("https://example.com/item\r"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("\thttps://example.com/item"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("file:///data/local/tmp/x"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("content://provider/1"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("javascript:alert(1)"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("data:text/html,hi"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("vbscript:msgbox(1)"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("blob:https://example.com/1"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("about:blank"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("intent://scan#Intent;end"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("android-app://com.example/http/example.com"))
        assertNull(
            LaunchIntentPolicy.sanitizeDeepLink(
                "android-app://com.example/http/example.com",
                allowedSchemes = setOf("android-app"),
            ),
        )
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("https://example.com/\r\nheader"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("https://"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("https:///path"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("https:/path"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("https://:8080/path"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("https://user@/path"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("https://[]/path"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("https://\\example.com/path"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("https://example.org\\path"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("myapp://open\\item"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("https://example.org:bad/"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("https://example.org:99999/"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("https://[not-ipv6]/"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("https://[::1::2]/"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("https://exa mple.com/"))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink("no-scheme"))
        assertEquals(
            "https://[::1]:8443/detail",
            LaunchIntentPolicy.sanitizeDeepLink("https://[::1]:8443/detail"),
        )
        assertEquals(
            "https://例子.测试/路径?q=%E4%B8%AD%E6%96%87",
            LaunchIntentPolicy.sanitizeDeepLink("https://例子.测试/路径?q=%E4%B8%AD%E6%96%87"),
        )
        assertEquals(
            "myapp://open/detail?ref=a%20b",
            LaunchIntentPolicy.sanitizeDeepLink("myapp://open/detail?ref=a%20b"),
        )

        val prefix = "https://example.com/"
        val len4096 = prefix + "a".repeat(4096 - prefix.length)
        assertEquals(len4096, LaunchIntentPolicy.sanitizeDeepLink(len4096))
        val len8192 = prefix + "a".repeat(LaunchIntentPolicy.MAX_URL_BYTES - prefix.length)
        assertEquals(len8192, LaunchIntentPolicy.sanitizeDeepLink(len8192))
        val len8193 = prefix + "a".repeat(LaunchIntentPolicy.MAX_URL_BYTES + 1 - prefix.length)
        assertNull(LaunchIntentPolicy.sanitizeDeepLink(len8193))
        val mb8192 = prefix + "中".repeat((LaunchIntentPolicy.MAX_URL_BYTES - prefix.length) / 3)
        assertEquals(mb8192, LaunchIntentPolicy.sanitizeDeepLink(mb8192))
        assertNull(LaunchIntentPolicy.sanitizeDeepLink(mb8192 + "a"))

        assertNull(
            LaunchIntentPolicy.sanitizeDeepLink("http://example.com", allowedSchemes = setOf("https")),
        )
        assertEquals(
            "https://example.com",
            LaunchIntentPolicy.sanitizeDeepLink("https://example.com", allowedSchemes = setOf("https")),
        )
    }
}
