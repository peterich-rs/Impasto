package dev.impasto.runner

import dev.impasto.host.ImpastoActivity
import dev.impasto.host.ImpastoRuntime

class MainActivity : ImpastoActivity() {
    override fun registerPlugins(runtime: ImpastoRuntime) {
        GeneratedPluginRegistrant.register(runtime)
    }
}
