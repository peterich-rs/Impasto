package @ANDROID_NAMESPACE@

import dev.impasto.host.ImpastoActivity
import dev.impasto.host.ImpastoHost
@REGISTRANT_IMPORT@class MainActivity : ImpastoActivity() {
    override fun registerPlugins(host: ImpastoHost) {
        GeneratedPluginRegistrant.register(host)
    }
}
