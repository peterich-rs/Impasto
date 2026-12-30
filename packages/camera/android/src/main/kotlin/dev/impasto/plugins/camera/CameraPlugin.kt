package dev.impasto.plugins.camera

import dev.impasto.host.ImpastoRuntime

object CameraPlugin {
    fun register(runtime: ImpastoRuntime) {
        CameraBridge.install(runtime)
    }
}
