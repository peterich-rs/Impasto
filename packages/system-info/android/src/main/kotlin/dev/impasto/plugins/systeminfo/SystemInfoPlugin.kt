package dev.impasto.plugins.systeminfo

import android.app.ActivityManager
import android.content.Context
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.os.Build
import android.os.PowerManager
import android.os.StatFs
import dev.impasto.host.ImpastoRuntime
import org.json.JSONObject
import java.util.Locale
import java.util.TimeZone

object SystemInfoPlugin {
    private const val name = "@impasto/system-info"

    fun register(runtime: ImpastoRuntime) {
        val context = runtime.applicationContext
        runtime.registerNativePlugin(name) { request ->
            when (request.operation) {
                "$name/appInfo" -> request.resolveJson(app(context))
                "$name/deviceInfo" -> request.resolveJson(device(context))
                "$name/runtimeInfo" -> request.resolveJson(runtime(context))
                else -> request.fail("Unknown system information operation")
            }
        }
    }

    @Suppress("DEPRECATION")
    private fun app(context: Context): JSONObject {
        val manager = context.packageManager
        val name = context.packageName
        val info = if (Build.VERSION.SDK_INT >= 33) manager.getPackageInfo(name, PackageManager.PackageInfoFlags.of(0))
            else manager.getPackageInfo(name, 0)
        val build = if (Build.VERSION.SDK_INT >= 28) info.longVersionCode else info.versionCode.toLong()
        val installer = try {
            if (Build.VERSION.SDK_INT >= 30) manager.getInstallSourceInfo(name).installingPackageName
            else manager.getInstallerPackageName(name)
        } catch (_: PackageManager.NameNotFoundException) { null }
        val store = if (emulator()) "simulator" else when (installer) {
            "com.android.vending" -> "googlePlay"
            "com.amazon.venezia" -> "amazon"
            "com.huawei.appmarket" -> "huawei"
            "com.xiaomi.market" -> "xiaomi"
            null, "com.android.packageinstaller", "com.google.android.packageinstaller" -> "sideload"
            else -> "unknown"
        }
        return JSONObject().put("appName", context.applicationInfo.loadLabel(manager).toString())
            .put("packageName", name).put("version", info.versionName ?: "").put("buildNumber", build.toString())
            .put("installerStore", store).put("isDebug", context.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE != 0)
    }

    private fun emulator(): Boolean = Build.FINGERPRINT.startsWith("generic") ||
        Build.HARDWARE.contains("ranchu") || Build.HARDWARE.contains("goldfish") ||
        Build.PRODUCT.startsWith("sdk") || Build.MODEL.contains("sdk_gphone", ignoreCase = true)

    private fun device(context: Context): JSONObject {
        val memory = ActivityManager.MemoryInfo()
        context.getSystemService(ActivityManager::class.java)?.getMemoryInfo(memory)
        return JSONObject().put("platform", "android").put("osVersion", Build.VERSION.RELEASE).put("osBuild", Build.DISPLAY)
            .put("sdkInt", Build.VERSION.SDK_INT).put("model", Build.MODEL).put("brand", Build.BRAND)
            .put("manufacturer", Build.MANUFACTURER).put("architecture", Build.SUPPORTED_ABIS.firstOrNull().orEmpty())
            .put("isPhysicalDevice", !emulator()).put("processorCount", Runtime.getRuntime().availableProcessors())
            .put("totalMemoryBytes", memory.totalMem).put("locale", Locale.getDefault().toLanguageTag())
            .put("timeZone", TimeZone.getDefault().id)
    }

    private fun runtime(context: Context): JSONObject {
        val disk = StatFs(context.filesDir.absolutePath)
        return JSONObject().put("freeDiskBytes", disk.availableBytes).put("totalDiskBytes", disk.totalBytes)
            .put("isLowPowerMode", context.getSystemService(PowerManager::class.java)?.isPowerSaveMode == true)
    }
}
