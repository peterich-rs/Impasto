package dev.impasto.gallery

import dev.impasto.host.ImpastoActivity
import dev.impasto.host.ImpastoHost
import dev.impasto.runner.GeneratedPluginRegistrant

class MainActivity : ImpastoActivity() {
    override fun registerPlugins(host: ImpastoHost) {
        GeneratedPluginRegistrant.register(host)
    }
}
