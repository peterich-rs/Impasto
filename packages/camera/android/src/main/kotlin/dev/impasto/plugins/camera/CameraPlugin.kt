package dev.impasto.plugins.camera

import dev.impasto.host.ImpastoHost

object CameraPlugin {
    fun register(host: ImpastoHost) {
        CameraBridge.install(host)
    }
}
