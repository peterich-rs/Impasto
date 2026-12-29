package dev.impasto.gallery

import dev.impasto.host.ImpastoActivity
import dev.impasto.host.ImpastoRuntime
import dev.impasto.runner.GeneratedPluginRegistrant

class MainActivity : ImpastoActivity() {
    override fun registerPlugins(runtime: ImpastoRuntime) {
        GeneratedPluginRegistrant.register(runtime)
    }
}
