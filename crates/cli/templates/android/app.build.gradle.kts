import org.gradle.api.DefaultTask
import org.gradle.api.GradleException
import org.gradle.api.file.DirectoryProperty
import org.gradle.api.provider.MapProperty
import org.gradle.api.provider.Property
import org.gradle.api.services.BuildService
import org.gradle.api.services.BuildServiceParameters
import org.gradle.api.tasks.Input
import org.gradle.api.tasks.Internal
import org.gradle.api.tasks.OutputDirectory
import org.gradle.api.tasks.TaskAction
import org.gradle.process.ExecOperations
import java.io.File
import java.util.Properties
import javax.inject.Inject

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

kotlin {
    jvmToolchain(17)
}

val glue = rootProject.file(providers.gradleProperty("impastoGeneratedDir").getOrElse("../.impasto/android"))
val propsFile = glue.resolve("plugins.properties")
if (!propsFile.isFile) {
    throw GradleException("Missing Impasto configuration at ${propsFile.path}. Run `impasto sync --platform android` first.")
}
val config = Properties()
propsFile.reader().use { config.load(it) }
if (!config.containsKey("framework")) {
    throw GradleException("Missing `framework` property in ${propsFile.path}. Run `impasto sync --platform android` first.")
}

dependencies {
    implementation(project(":impasto-host"))
    config.getProperty("plugin.modules", "").split(',').filter(String::isNotBlank).forEach {
        implementation(project(it))
    }
    implementation("androidx.activity:activity:1.10.1")
    implementation("androidx.core:core:1.15.0")
    implementation("androidx.window:window-java:1.2.0")
}

// One Cargo process at a time. debug and release share target/.
abstract class CargoGate : BuildService<BuildServiceParameters.None>

val cargoGate = gradle.sharedServices.registerIfAbsent("impastoCargo", CargoGate::class.java) {
    maxParallelUsages.set(1)
}

val profileBuild = providers.gradleProperty("impastoProfile").orNull == "true"
val verificationBuild = providers.gradleProperty("impastoVerification").orNull == "true"
val localSigning = profileBuild || providers.gradleProperty("impastoLocalSigning").orNull == "true"
val signing = listOf(
    "IMPASTO_ANDROID_KEYSTORE", "IMPASTO_ANDROID_STORE_PASSWORD",
    "IMPASTO_ANDROID_KEY_ALIAS", "IMPASTO_ANDROID_KEY_PASSWORD",
).associateWith { providers.environmentVariable(it).orNull?.takeUnless(String::isBlank) }
if (signing.values.any { it != null } && signing.values.any { it == null }) {
    throw GradleException("missing Android signing configuration: ${signing.filterValues { it == null }.keys.joinToString()}")
}
val signingFile = signing["IMPASTO_ANDROID_KEYSTORE"]
val androidNdkVersion = "28.2.13676358"
val rustTargets = mapOf(
    "arm64-v8a" to "aarch64-linux-android",
    "x86_64" to "x86_64-linux-android",
)
val selectedAbis = providers.gradleProperty("impastoAbis").orNull
    ?.split(',')?.map(String::trim)?.toSet()
    ?: config.getProperty("abis", "").takeUnless(String::isBlank)?.split(',')?.toSet()
    ?: rustTargets.keys
val unknownAbis = selectedAbis - rustTargets.keys
if (unknownAbis.isNotEmpty()) {
    throw GradleException("unsupported Android ABIs: ${unknownAbis.joinToString()}; use ${rustTargets.keys.joinToString()}")
}

android {
    namespace = "dev.impasto.runner"
    compileSdk = 35
    ndkVersion = androidNdkVersion

    if (signingFile != null) {
        signingConfigs.create("impastoRelease") {
            storeFile = file(signingFile)
            storePassword = signing["IMPASTO_ANDROID_STORE_PASSWORD"]
            keyAlias = signing["IMPASTO_ANDROID_KEY_ALIAS"]
            keyPassword = signing["IMPASTO_ANDROID_KEY_PASSWORD"]
        }
    }

    defaultConfig {
        applicationId = config.getProperty("applicationId", "dev.impasto.host")
        versionName = config.getProperty("versionName", "0.1.0")
        versionCode = config.getProperty("versionCode", "1").toInt()
        manifestPlaceholders["impastoAppLabel"] = config.getProperty(
            "appName",
            "Impasto",
        )
        manifestPlaceholders["impastoLaunchTheme"] = config.getProperty(
            "launchTheme", "@android:style/Theme.DeviceDefault.NoActionBar",
        )
        // AHardwareBuffer and libvulkan.so require API 26+. The Cargo linker uses this same API level.
        minSdk = 26
        targetSdk = 35
        ndk {
            abiFilters += selectedAbis
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildTypes {
        debug {
            if (verificationBuild) applicationIdSuffix = ".verification"
        }
        release {
            isMinifyEnabled = false
            signingConfig = when {
                signingFile != null -> signingConfigs.getByName("impastoRelease")
                localSigning -> signingConfigs.getByName("debug")
                else -> null
            }
            ndk.debugSymbolLevel = "FULL"
            if (profileBuild) isProfileable = true
        }
    }

    // Staged by the Impasto build. src/main/assets and src/main/jniLibs are not inputs.
    sourceSets.getByName("main") {
        java.srcDir(glue.resolve("kotlin"))
    }
}

androidComponents {
    onVariants { variant ->
        val cargoRelease = when (variant.buildType) {
            "debug" -> false
            "release" -> true
            else -> throw GradleException("unsupported Android build type ${variant.buildType}")
        }
        val capital = variant.name.replaceFirstChar { it.uppercase() }
        val variantBuildType = variant.buildType ?: error("missing build type for variant ${variant.name}")
        val api = android.defaultConfig.minSdk ?: 26
        val sdk = android.sdkDirectory
        val envNdk = System.getenv("ANDROID_NDK_HOME") ?: System.getenv("ANDROID_NDK_ROOT")
        variant.packaging.jniLibs.useLegacyPackaging.set(!cargoRelease)
        variant.packaging.jniLibs.useLegacyPackagingFromBundle.set(!cargoRelease)
        if (!cargoRelease) {
            variant.packaging.jniLibs.keepDebugSymbols.add("**/libimpasto.so")
        }
        val cargo = tasks.register<CargoImpasto>("cargoImpasto$capital") {
            usesService(cargoGate)
            release.set(cargoRelease)
            minSdk.set(api)
            ndkVersion.set(androidNdkVersion)
            targets.set(rustTargets.filterKeys { it in selectedAbis })
            sdkDir.set(sdk)
            if (!envNdk.isNullOrBlank()) {
                ndkOverride.set(File(envNdk))
            }
            manifestPath.set(glue.resolve("../cargo/Cargo.toml").path)
            packageName.set("impasto-app-android")
            cargoOutput.set(providers.gradleProperty("impastoCargoTargetDir").orNull?.let(::file)
                ?: providers.environmentVariable("CARGO_TARGET_DIR").orNull?.let(::file)
                ?: rootProject.file("../build/target"))
            // Cargo fingerprints sources. Gradle must not, because a repo-wide file tree overlaps APK outputs.
            outputs.upToDateWhen { false }
        }
        variant.sources.jniLibs?.addGeneratedSourceDirectory(cargo, CargoImpasto::jniLibs)

        val stagedAssetsDir = glue.resolve("assets/$variantBuildType")
        val verifyAssets = tasks.register<VerifyImpastoAssets>("verifyImpastoAssets$capital") {
            buildType.set(variantBuildType)
            assetsDir.set(stagedAssetsDir)
            outputs.upToDateWhen { false }
        }
        tasks.matching { it.name == "merge${capital}Assets" }.configureEach {
            dependsOn(verifyAssets)
        }
        variant.sources.assets?.addStaticSourceDirectory(stagedAssetsDir.path)
    }
}

abstract class VerifyImpastoAssets : DefaultTask() {
    @get:Input
    abstract val buildType: Property<String>

    @get:Internal
    abstract val assetsDir: DirectoryProperty

    @TaskAction
    fun verify() {
        val dir = assetsDir.get().asFile
        if (!dir.resolve("app.js").isFile && !dir.resolve("app.bin").isFile) {
            val flag = if (buildType.get() == "debug") " --debug" else ""
            throw GradleException(
                "Missing Impasto script bundle (app.js or app.bin) in ${dir.path}. " +
                    "Run `impasto build apk$flag` to generate assets before invoking Gradle directly."
            )
        }
    }
}

abstract class CargoImpasto : DefaultTask() {
    @get:Inject
    abstract val execOps: ExecOperations

    @get:Input
    abstract val release: Property<Boolean>

    @get:Input
    abstract val minSdk: Property<Int>

    @get:Input
    abstract val ndkVersion: Property<String>

    @get:Input
    abstract val targets: MapProperty<String, String>

    @get:Internal
    abstract val sdkDir: DirectoryProperty

    @get:Internal
    abstract val ndkOverride: DirectoryProperty

    @get:Input
    abstract val manifestPath: Property<String>

    @get:Input
    abstract val packageName: Property<String>

    @get:Internal
    abstract val cargoOutput: DirectoryProperty

    @get:OutputDirectory
    abstract val jniLibs: DirectoryProperty

    @TaskAction
    fun build() {
        val ndk = resolveNdk()
        val bin = llvmBin(ndk)
        val root = File(manifestPath.get()).parentFile
        val libraries = jniLibs.get().asFile
        if (!libraries.deleteRecursively()) {
            throw GradleException("could not clear ${libraries.path}")
        }
        for ((abi, target) in targets.get()) {
            buildAbi(root, ndk, bin, target, libraries.resolve(abi))
        }
    }

    private fun buildAbi(root: File, ndk: File, bin: File, target: String, output: File) {
        val api = minSdk.get()
        val linker = File(bin, "$target$api-clang")
        val cxx = File(bin, "$target$api-clang++")
        val ar = File(bin, "llvm-ar")
        val sysroot = bin.parentFile.resolve("sysroot").invariantSeparatorsPath
        if (!linker.isFile) {
            throw GradleException("missing Android linker ${linker.path}")
        }
        if (!cxx.isFile) {
            throw GradleException("missing Android C++ compiler ${cxx.path}")
        }
        if (!ar.isFile) {
            throw GradleException("missing Android archiver ${ar.path}")
        }
        val command = mutableListOf(
            "cargo",
            "build",
            "--locked",
            "--manifest-path",
            manifestPath.get(),
            "--target",
            target,
            "--target-dir",
            cargoOutput.get().asFile.path,
            "-p",
            packageName.get(),
        )
        if (release.get()) {
            command.add("--release")
        }
        val targetKey = target.replace('-', '_')
        execOps.exec {
            commandLine(command)
            workingDir(root)
            environment("ANDROID_NDK_HOME", ndk.path)
            environment("CC_$targetKey", linker.path)
            environment("CXX_$targetKey", cxx.path)
            environment("AR_$targetKey", ar.path)
            environment("CARGO_NDK_PLATFORM", api.toString())
            environment("CARGO_NDK_SYSROOT_PATH", sysroot)
            // Bindgen uses libclang directly. Keep host headers out of Android bindings.
            environment("BINDGEN_EXTRA_CLANG_ARGS_$targetKey", "--sysroot=\"$sysroot\"")
            if (release.get()) {
                environment("CARGO_PROFILE_RELEASE_DEBUG", "line-tables-only")
            }
            environment(
                "PATH",
                bin.path + File.pathSeparator + System.getenv("PATH").orEmpty(),
            )
            environment("CARGO_TARGET_${target.uppercase().replace('-', '_')}_LINKER", linker.path)
        }.assertNormalExitValue()

        val profile = if (release.get()) "release" else "debug"
        val built = cargoOutput.get().asFile.resolve("$target/$profile/libimpasto.so")
        if (!built.isFile) {
            throw GradleException("cargo did not write ${built.path}")
        }
        output.mkdirs()
        built.copyTo(output.resolve("libimpasto.so"), overwrite = true)
    }

    private fun resolveNdk(): File {
        val override = ndkOverride.orNull?.asFile
        if (override != null && override.isDirectory) {
            return override
        }
        val installed = sdkDir.get().asFile.resolve("ndk/${ndkVersion.get()}")
        if (installed.isDirectory) {
            return installed
        }
        throw GradleException("Android NDK ${ndkVersion.get()} is missing: ${installed.path}")
    }

    private fun llvmBin(ndk: File): File {
        val prebuilt = File(ndk, "toolchains/llvm/prebuilt")
        val os = System.getProperty("os.name").lowercase()
        val arch = System.getProperty("os.arch").lowercase()
        val host = when {
            os.contains("mac") && (arch == "aarch64" || arch == "arm64") -> "darwin-arm64"
            os.contains("mac") -> "darwin-x86_64"
            os.contains("linux") && (arch == "aarch64" || arch == "arm64") -> "linux-aarch64"
            else -> "linux-x86_64"
        }
        val preferred = File(prebuilt, "$host/bin")
        if (preferred.isDirectory) {
            return preferred
        }
        val fallback = prebuilt.listFiles()?.firstNotNullOfOrNull { hostDir ->
            File(hostDir, "bin").takeIf { it.isDirectory }
        }
        return fallback ?: throw GradleException("no LLVM prebuilt under ${prebuilt.path}")
    }
}
