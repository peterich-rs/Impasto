package dev.impasto.gradle

import dev.impasto.gradle.model.PlanContractLoader
import org.gradle.api.Plugin
import org.gradle.api.initialization.Settings
import java.io.File

/**
 * Settings plugin (`dev.impasto.plugin-loader`) that deterministically includes `:impasto-host`
 * and every Android module declared in `.impasto/views/android/settings-modules.json`.
 *
 * Performs zero network IO, never mutates lockfiles, and never falls back to hardcoded plugin lists.
 */
class ImpastoPluginLoaderPlugin : Plugin<Settings> {
    override fun apply(settings: Settings) {
        val appRoot = settings.providers.gradleProperty("impastoAppRoot").orNull
            ?.takeIf(String::isNotBlank)
            ?.let(::File)
            ?: settings.settingsDir.parentFile

        val sdkRoot = PlanContractLoader.resolveSdkRoot(
            androidDir = settings.settingsDir,
            gradlePropertyOverride = settings.providers.gradleProperty("impastoSdk").orNull,
        )

        val hostDir = sdkRoot.resolve("crates/embedder/android/host")
        require(hostDir.isDirectory) {
            "Impasto Android host project is missing at ${hostDir.path}"
        }
        settings.include(":impasto-host")
        settings.project(":impasto-host").projectDir = hostDir

        val manifest = PlanContractLoader.loadSettingsManifest(appRoot)
        for (module in manifest.modules) {
            val gradleName = module.gradleModule ?: continue
            val projectPath = ":$gradleName"
            val moduleDir = PlanContractLoader.resolveModuleDir(appRoot, module.path)
            settings.include(projectPath)
            settings.project(projectPath).projectDir = moduleDir
        }
    }
}
