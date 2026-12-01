package dev.impasto.plugins.audio

import dev.impasto.host.ImpastoHost
import dev.impasto.plugins.mediasession.MediaPlayback

object AudioPlugin {
    fun register(host: ImpastoHost) {
        MediaPlayback(host, "@impasto/audio")
    }
}
