@file:OptIn(kotlinx.serialization.ExperimentalSerializationApi::class)

package dev.impasto.gradle.model

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import java.io.File
import java.util.Properties

const val CONTRACT_SCHEMA_VERSION = 1

val ImpastoJson: Json = Json {
    ignoreUnknownKeys = true
    explicitNulls = false
    encodeDefaults = true
    prettyPrint = true
}

@Serializable
enum class ScriptMode {
    @SerialName("development")
    DEVELOPMENT,

    @SerialName("debug")
    DEBUG,

    @SerialName("release")
    RELEASE,
    ;

    fun cliValue(): String = when (this) {
        DEVELOPMENT -> "development"
        DEBUG -> "debug"
        RELEASE -> "release"
    }
}

@Serializable
enum class TargetPlatform {
    @SerialName("android")
    ANDROID,

    @SerialName("ios")
    IOS,

    @SerialName("macos")
    MACOS,
}

@Serializable
data class ArtifactSpec(
    val platform: String,
    val kind: String? = null,
)

@Serializable
data class PlanRefPath(
    val planId: String,
    val path: String,
    val planDigest: String,
)

@Serializable
data class IncludedModuleSpec(
    val packageId: String,
    val name: String,
    val path: String,
    val gradleModule: String? = null,
    @SerialName("package")
    val packageName: String? = null,
    val pluginClass: String? = null,
    val generated: Boolean = false,
)

@Serializable
data class SettingsModulesManifest(
    val schemaVersion: Int,
    val planId: String,
    val sdkFingerprint: String? = null,
    val modules: List<IncludedModuleSpec>,
)

@Serializable
data class AndroidPlanView(
    val schemaVersion: Int,
    val planId: String,
    val configDigest: String,
    val sdkFingerprint: String,
    val flavor: String? = null,
    val scriptMode: ScriptMode,
    val modules: List<IncludedModuleSpec>,
    val permissions: Set<String> = emptySet(),
    val permissionsModule: IncludedModuleSpec? = null,
    val brandingModule: IncludedModuleSpec? = null,
    val registrationOrder: List<String> = emptyList(),
)

@Serializable
data class DarwinPlanView(
    val schemaVersion: Int,
    val planId: String,
    val configDigest: String,
    val sdkFingerprint: String,
    val target: TargetPlatform,
    val flavor: String? = null,
    val scriptMode: ScriptMode,
    val swiftPackageDir: String,
    val modules: List<IncludedModuleSpec>,
    val usageDescriptionKeys: Set<String> = emptySet(),
    val requiredEntitlements: Set<String> = emptySet(),
    val backgroundModes: Set<String> = emptySet(),
    val registrationOrder: List<String> = emptyList(),
)

@Serializable
data class LocalBinding(
    val schemaVersion: Int,
    val sdkRoot: String,
    val cliPath: String,
    val appRoot: String,
    val planPath: String,
    val target: TargetPlatform,
    val boundAtDigest: String,
)

@Serializable
data class ProducedFile(
    val path: String,
    val role: String,
    val sha256: String,
    val sizeBytes: Long,
)

@Serializable
data class FrameworkOutputs(
    val schemaVersion: Int,
    val planId: String,
    val scriptMode: ScriptMode,
    val target: TargetPlatform,
    val packagedScript: String,
    val installedContract: String,
    val assetsDir: String,
    val nativeLibs: List<ProducedFile> = emptyList(),
    val linkerFlags: List<String> = emptyList(),
    val depfile: String? = null,
    val files: List<ProducedFile> = emptyList(),
)

@Serializable
data class ArtifactReceipt(
    val schemaVersion: Int,
    val planId: String,
    val target: TargetPlatform,
    val artifact: ArtifactSpec,
    val scriptMode: ScriptMode,
    val applicationId: String,
    val flavor: String? = null,
    val archs: List<String> = emptyList(),
    val signed: Boolean,
    val packagedScript: String,
    val installedContract: String,
    val symbolsPath: String? = null,
    val outputs: List<ProducedFile> = emptyList(),
)

@Serializable
data class CompatManifest(
    val schemaVersion: Int,
    val cliVersion: String,
    val planSchemaVersion: Int,
    val templateVersion: Int,
    val rustMsrv: String,
    val java: JavaCompat,
    val gradle: VersionRange,
    val agp: AgpCompat,
    val kotlin: VersionRange,
    val android: AndroidCompat,
    val apple: AppleCompat,
)

@Serializable
data class JavaCompat(val min: Int, val recommended: Int)

@Serializable
data class VersionRange(val min: String, val recommended: String)

@Serializable
data class AgpCompat(val min: String, val maxExclusive: String, val recommended: String)

@Serializable
data class AndroidCompat(
    val compileSdk: Int,
    val targetSdk: Int,
    val minSdk: Int,
    val ndk: String,
)

@Serializable
data class AppleCompat(
    val xcodeMin: String,
    val iosMin: String,
    val macosMin: String,
    val swiftTools: String,
)

sealed class VariantPlanState {
    data class Ready(
        val planDir: File,
        val planJsonFile: File,
        val view: AndroidPlanView,
        val generatedKotlinDir: File,
        val mode: String,
        val flavor: String?,
    ) : VariantPlanState()

    data class Unprepared(
        val variantName: String,
        val mode: String,
        val flavor: String?,
        val expectedViewFile: File,
        val reason: String,
        val prepareCommand: String,
    ) : VariantPlanState()
}

object PlanContractLoader {
    fun readLocalProperties(androidDir: File): Properties {
        val props = Properties()
        val file = androidDir.resolve("local.properties")
        if (file.isFile) {
            file.reader(Charsets.UTF_8).use { props.load(it) }
        }
        return props
    }

    fun resolveSdkRoot(androidDir: File, gradlePropertyOverride: String? = null): File {
        val local = readLocalProperties(androidDir)
        val raw = gradlePropertyOverride?.takeIf(String::isNotBlank)
            ?: local.getProperty("impasto.sdk")?.takeIf(String::isNotBlank)
            ?: System.getenv("IMPASTO_SDK")?.takeIf(String::isNotBlank)
            ?: error(
                "Missing Impasto SDK location. Run `impasto sync --platform android` " +
                    "or set `impasto.sdk` in ${androidDir.resolve("local.properties").path}.",
            )
        val dir = File(raw).let { if (it.isAbsolute) it else androidDir.resolve(it) }.canonicalFile
        require(dir.isDirectory) {
            "Impasto SDK directory does not exist: ${dir.path}"
        }
        return dir
    }

    fun resolveCliExecutable(
        androidDir: File,
        gradlePropertyOverride: String? = null,
    ): String {
        val local = readLocalProperties(androidDir)
        return gradlePropertyOverride?.takeIf(String::isNotBlank)
            ?: local.getProperty("impasto.cli")?.takeIf(String::isNotBlank)
            ?: System.getenv("IMPASTO_CLI")?.takeIf(String::isNotBlank)
            ?: "impasto"
    }

    fun loadCompatManifest(sdkRoot: File): CompatManifest {
        val compatFile = sdkRoot.resolve("crates/cli/compat.json")
        require(compatFile.isFile) {
            "Missing Impasto compatibility manifest at ${compatFile.path}"
        }
        val manifest = ImpastoJson.decodeFromString(CompatManifest.serializer(), compatFile.readText())
        require(manifest.schemaVersion == CONTRACT_SCHEMA_VERSION) {
            "Unsupported compat.json schemaVersion ${manifest.schemaVersion} in ${compatFile.path} " +
                "(expected $CONTRACT_SCHEMA_VERSION)"
        }
        return manifest
    }

    fun loadSettingsManifest(appRoot: File): SettingsModulesManifest {
        val manifestFile = appRoot.resolve(".impasto/views/android/settings-modules.json")
        require(manifestFile.isFile) {
            "Missing Impasto settings manifest at ${manifestFile.path}. " +
                "Run `impasto sync --platform android` first."
        }
        val manifest = ImpastoJson.decodeFromString(
            SettingsModulesManifest.serializer(),
            manifestFile.readText(),
        )
        require(manifest.schemaVersion == CONTRACT_SCHEMA_VERSION) {
            "Unsupported settings-modules.json schemaVersion ${manifest.schemaVersion} " +
                "in ${manifestFile.path} (expected $CONTRACT_SCHEMA_VERSION)"
        }
        manifest.sdkFingerprint?.let { fp ->
            require(fp.isNotBlank()) {
                "Invalid empty sdkFingerprint in ${manifestFile.path}"
            }
        }
        val seen = mutableSetOf<String>()
        for (module in manifest.modules) {
            val gradleName = module.gradleModule ?: continue
            require(seen.add(gradleName)) {
                "Duplicate Gradle module ':$gradleName' in ${manifestFile.path}"
            }
            val moduleDir = resolveModuleDir(appRoot, module.path)
            require(moduleDir.isDirectory) {
                "Module directory for ':$gradleName' does not exist: ${moduleDir.path}"
            }
        }
        return manifest
    }

    fun resolveModuleDir(appRoot: File, rawPath: String): File {
        val candidate = File(rawPath)
        return if (candidate.isAbsolute) candidate else appRoot.resolve(candidate)
    }

    fun buildPrepareCommand(mode: String, flavor: String?): String = buildString {
        append("impasto sync")
        if (mode == "release") {
            append(" --release")
        }
        append(" --platform android")
        if (!flavor.isNullOrBlank()) {
            append(" --flavor ")
            append(flavor)
        }
    }

    fun tryLoadVariantPlan(
        appRoot: File,
        variantName: String,
        mode: String,
        flavor: String?,
        explicitPlanPath: String? = null,
    ): VariantPlanState {
        val prepareCommand = buildPrepareCommand(mode, flavor)
        val flavorDir = flavor?.takeIf(String::isNotBlank) ?: "default"
        val defaultViewFile = appRoot.resolve(".impasto/views/android/$flavorDir/$mode.json")

        if (!explicitPlanPath.isNullOrBlank()) {
            val candidate = File(explicitPlanPath).let {
                if (it.isAbsolute) it else appRoot.resolve(it)
            }
            val loaded = loadPlanFromCandidate(appRoot, candidate)
            if (loaded != null) {
                val (planDir, planJsonFile, view) = loaded
                val matchesMode = planDir.name.contains("-$mode-") ||
                    (mode == "release" && view.scriptMode == ScriptMode.RELEASE) ||
                    (mode == "debug" && view.scriptMode != ScriptMode.RELEASE)
                val matchesFlavor = view.flavor == flavor?.takeIf(String::isNotBlank)
                if (matchesMode && matchesFlavor) {
                    val kotlinDir = planDir.resolve("android/kotlin")
                    return VariantPlanState.Ready(
                        planDir = planDir,
                        planJsonFile = planJsonFile,
                        view = view,
                        generatedKotlinDir = kotlinDir,
                        mode = mode,
                        flavor = flavor,
                    )
                }
            }
        }

        if (!defaultViewFile.isFile) {
            return VariantPlanState.Unprepared(
                variantName = variantName,
                mode = mode,
                flavor = flavor,
                expectedViewFile = defaultViewFile,
                reason = "Missing Android plan view at ${defaultViewFile.path}",
                prepareCommand = prepareCommand,
            )
        }

        val ref = try {
            ImpastoJson.decodeFromString(PlanRefPath.serializer(), defaultViewFile.readText())
        } catch (err: Exception) {
            return VariantPlanState.Unprepared(
                variantName = variantName,
                mode = mode,
                flavor = flavor,
                expectedViewFile = defaultViewFile,
                reason = "Invalid plan view JSON at ${defaultViewFile.path}: ${err.message}",
                prepareCommand = prepareCommand,
            )
        }

        val planDir = appRoot.resolve(".impasto/plans/${ref.planId}")
        val viewFile = planDir.resolve("android-view.json")
        val planJsonFile = planDir.resolve("plan.json")
        if (!viewFile.isFile || !planJsonFile.isFile) {
            return VariantPlanState.Unprepared(
                variantName = variantName,
                mode = mode,
                flavor = flavor,
                expectedViewFile = defaultViewFile,
                reason = "Plan '${ref.planId}' is incomplete or missing under ${planDir.path}",
                prepareCommand = prepareCommand,
            )
        }

        val view = try {
            ImpastoJson.decodeFromString(AndroidPlanView.serializer(), viewFile.readText())
        } catch (err: Exception) {
            return VariantPlanState.Unprepared(
                variantName = variantName,
                mode = mode,
                flavor = flavor,
                expectedViewFile = defaultViewFile,
                reason = "Invalid android-view.json at ${viewFile.path}: ${err.message}",
                prepareCommand = prepareCommand,
            )
        }

        require(view.schemaVersion == CONTRACT_SCHEMA_VERSION) {
            "Unsupported android-view.json schemaVersion ${view.schemaVersion} in ${viewFile.path} " +
                "(expected $CONTRACT_SCHEMA_VERSION)"
        }

        val kotlinDir = planDir.resolve("android/kotlin")
        if (!kotlinDir.isDirectory) {
            return VariantPlanState.Unprepared(
                variantName = variantName,
                mode = mode,
                flavor = flavor,
                expectedViewFile = defaultViewFile,
                reason = "Missing generated Kotlin directory at ${kotlinDir.path}",
                prepareCommand = prepareCommand,
            )
        }

        return VariantPlanState.Ready(
            planDir = planDir,
            planJsonFile = planJsonFile,
            view = view,
            generatedKotlinDir = kotlinDir,
            mode = mode,
            flavor = flavor,
        )
    }

    private fun loadPlanFromCandidate(
        appRoot: File,
        candidate: File,
    ): Triple<File, File, AndroidPlanView>? {
        val planDir = when {
            candidate.isDirectory -> candidate
            candidate.name == "plan.json" || candidate.name == "android-view.json" -> candidate.parentFile
            candidate.isFile -> {
                val ref = runCatching {
                    ImpastoJson.decodeFromString(PlanRefPath.serializer(), candidate.readText())
                }.getOrNull() ?: return null
                appRoot.resolve(".impasto/plans/${ref.planId}")
            }
            else -> return null
        } ?: return null
        val planJsonFile = planDir.resolve("plan.json")
        val viewFile = planDir.resolve("android-view.json")
        if (!planJsonFile.isFile || !viewFile.isFile) {
            return null
        }
        val view = runCatching {
            ImpastoJson.decodeFromString(AndroidPlanView.serializer(), viewFile.readText())
        }.getOrNull() ?: return null
        require(view.schemaVersion == CONTRACT_SCHEMA_VERSION) {
            "Unsupported android-view.json schemaVersion ${view.schemaVersion} in ${viewFile.path}"
        }
        return Triple(planDir, planJsonFile, view)
    }

    fun readPropertiesIfPresent(file: File): Properties {
        val props = Properties()
        if (file.isFile) {
            file.reader(Charsets.UTF_8).use { props.load(it) }
        }
        return props
    }
}
