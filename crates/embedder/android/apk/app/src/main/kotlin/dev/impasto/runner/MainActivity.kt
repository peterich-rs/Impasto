package dev.impasto.runner

import dev.impasto.host.ImpastoActivity
import dev.impasto.host.ImpastoRuntime
import dev.impasto.plugins.biometrics.BiometricsPlugin
import dev.impasto.plugins.imagepicker.ImagePickerPlugin
import dev.impasto.plugins.geolocator.GeolocatorPlugin
import dev.impasto.plugins.notifications.NotificationsPlugin
import dev.impasto.plugins.clipboard.ClipboardPlugin
import dev.impasto.plugins.connectivity.ConnectivityPlugin
import dev.impasto.plugins.filesystem.FileSystemPlugin
import dev.impasto.plugins.haptics.HapticsPlugin
import dev.impasto.plugins.linking.LinkingPlugin
import dev.impasto.plugins.permissions.PermissionsPlugin
import dev.impasto.plugins.share.SharePlugin
import dev.impasto.plugins.storage.StoragePlugin
import dev.impasto.plugins.systeminfo.SystemInfoPlugin

class MainActivity : ImpastoActivity() {
    override fun registerPlugins(runtime: ImpastoRuntime) {
        BiometricsPlugin.register(runtime)
        ImagePickerPlugin.register(runtime)
        GeolocatorPlugin.register(runtime)
        NotificationsPlugin.register(runtime)
        ClipboardPlugin.register(runtime)
        ConnectivityPlugin.register(runtime)
        FileSystemPlugin.register(runtime)
        HapticsPlugin.register(runtime)
        LinkingPlugin.register(runtime)
        PermissionsPlugin.register(runtime)
        SharePlugin.register(runtime)
        StoragePlugin.register(runtime)
        SystemInfoPlugin.register(runtime)
    }
}
