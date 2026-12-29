package dev.impasto.plugins.audio

import dev.impasto.host.ImpastoRuntime
import dev.impasto.plugins.mediasession.MediaPlayback

object AudioPlugin {
    fun register(runtime: ImpastoRuntime) {
        MediaPlayback(runtime, "@impasto/audio")
    }
}
