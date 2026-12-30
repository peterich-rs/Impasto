package dev.impasto.host

import androidx.test.platform.app.InstrumentationRegistry

internal fun testRenderers(): List<ImpastoGraphicsBackend> =
    when (InstrumentationRegistry.getArguments().getString("impastoTestVulkan", "true")) {
        "true" -> listOf(ImpastoGraphicsBackend.VULKAN, ImpastoGraphicsBackend.GLES)
        "false" -> listOf(ImpastoGraphicsBackend.GLES)
        else -> error("impastoTestVulkan must be true or false")
    }
