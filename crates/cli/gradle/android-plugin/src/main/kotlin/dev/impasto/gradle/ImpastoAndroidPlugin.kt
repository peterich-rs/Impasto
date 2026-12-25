package dev.impasto.gradle

import com.android.build.api.artifact.SingleArtifact
import com.android.build.api.dsl.ApplicationExtension
import com.android.build.api.variant.ApplicationAndroidComponentsExtension
import com.android.build.api.variant.ApplicationVariant
import dev.impasto.gradle.model.CompatManifest
import dev.impasto.gradle.model.PlanContractLoader
import dev.impasto.gradle.model.ScriptMode
import dev.impasto.gradle.model.VariantPlanState
import dev.impasto.gradle.tasks.CopyImpastoAssetsTask
import dev.impasto.gradle.tasks.CopyImpastoJniLibsTask
import dev.impasto.gradle.tasks.ImpastoAssembleTask
import dev.impasto.gradle.tasks.ImpastoMavenPublisher
import dev.impasto.gradle.tasks.PackageImpastoAarTask
import dev.impasto.gradle.tasks.PublishImpastoMavenTask
import dev.impasto.gradle.tasks.RequireImpastoPlanTask
import dev.impasto.gradle.tasks.WriteAndroidReceiptTask
import org.gradle.api.GradleException
import org.gradle.api.JavaVersion
import org.gradle.api.Plugin
import org.gradle.api.Project
import org.gradle.api.file.FileCollection
import org.gradle.api.tasks.TaskProvider
import java.io.File
import java.util.Properties

/**
 * Application plugin (`dev.impasto.android`) providing 3-stage AGP Variant API wiring,
 * explicit signing checks, `compat.json` validation, and execution-time guards for unprepared variants.
 */
class ImpastoAndroidPlugin : Plugin<Project> {
    override fun apply(project: Project) {
        val extension = project.extensions.create("impasto", ImpastoExtension::class.java)
        extension.source.convention(project.layout.projectDirectory.dir("../.."))
        extension.flavorMap.convention(emptyMap())
        extension.buildTypeModeMap.convention(
            mapOf(
                "debug" to "debug",
                "release" to "release",
            ),
        )

        val cargoGate = project.gradle.sharedServices.registerIfAbsent(
            "impastoCargoGate",
            ImpastoCargoGate::class.java,
        ) {
            maxParallelUsages.set(1)
        }

        project.plugins.withId("com.android.application") {
            configureAndroidApp(project, extension, cargoGate)
        }

        project.afterEvaluate {
            if (!project.plugins.hasPlugin("com.android.application")) {
                throw GradleException(
                    "Plugin 'dev.impasto.android' requires 'com.android.application' to be applied.",
                )
            }
        }
    }

    private fun configureAndroidApp(
        project: Project,
        extension: ImpastoExtension,
        cargoGate: org.gradle.api.provider.Provider<ImpastoCargoGate>,
    ) {
        val androidDir = project.rootDir
        val appRoot = resolveAppRoot(project, extension)
        val sdkRoot = PlanContractLoader.resolveSdkRoot(
            androidDir = androidDir,
            gradlePropertyOverride = project.providers.gradleProperty("impastoSdk").orNull,
        )
        val cliExecutable = PlanContractLoader.resolveCliExecutable(
            androidDir = androidDir,
            gradlePropertyOverride = project.providers.gradleProperty("impastoCli").orNull,
        )
        val compat = PlanContractLoader.loadCompatManifest(sdkRoot)

        val androidExt = project.extensions.getByType(ApplicationExtension::class.java)
        val androidComponents = project.extensions.getByType(ApplicationAndroidComponentsExtension::class.java)

        val defaultProps = loadDefaultProperties(appRoot)
        val selectedAbis = resolveAbis(project, extension, defaultProps)

        configureNonClobberingDefaults(project, androidExt, compat, defaultProps, selectedAbis)
        configureExplicitSigning(project, androidExt)
        configureKotlinToolchain(project)

        val profileBuild = project.providers.gradleProperty("impastoProfile").orNull == "true"
        val verificationBuild = project.providers.gradleProperty("impastoVerification").orNull == "true"
        val explicitPlanPath = project.providers.gradleProperty("impastoPlan").orNull
        val explicitScriptMode = project.providers.gradleProperty("impastoScriptMode").orNull
        val traceBuild = profileBuild || project.providers.gradleProperty("impastoTrace").orNull == "true"
        val verboseBuild = project.providers.gradleProperty("impastoVerbose").orNull == "true"

        if (verificationBuild) {
            androidExt.buildTypes.findByName("debug")?.applicationIdSuffix = ".verification"
        }
        if (profileBuild) {
            androidExt.buildTypes.findByName("release")?.isProfileable = true
        }

        // Validate toolchain compatibility once DSL defaults have settled.
        project.afterEvaluate {
            DependencyVersionChecker.check(
                project = project,
                compat = compat,
                minSdk = androidExt.defaultConfig.minSdk,
            )
        }

        // Common AndroidX dependencies required by `:impasto-host` runner activities.
        project.dependencies.add("implementation", project.project(":impasto-host"))
        project.dependencies.add("implementation", "androidx.activity:activity:1.10.1")
        project.dependencies.add("implementation", "androidx.core:core:1.15.0")
        project.dependencies.add("implementation", "androidx.window:window-java:1.2.0")

        androidComponents.onVariants { variant ->
            val buildType = variant.buildType ?: "debug"
            val mode = extension.buildTypeModeMap.orNull?.get(buildType)
                ?: when (buildType) {
                    "release" -> "release"
                    else -> "debug"
                }
            val flavor = variant.flavorName
                ?.takeIf(String::isNotBlank)
                ?.let { extension.flavorMap.orNull?.get(it) ?: it }

            val planState = PlanContractLoader.tryLoadVariantPlan(
                appRoot = appRoot,
                variantName = variant.name,
                mode = mode,
                flavor = flavor,
                explicitPlanPath = explicitPlanPath,
            )

            when (planState) {
                is VariantPlanState.Ready -> wireReadyVariant(
                    project = project,
                    androidExt = androidExt,
                    androidComponents = androidComponents,
                    variant = variant,
                    plan = planState,
                    appRoot = appRoot,
                    cliExecutable = cliExecutable,
                    selectedAbis = selectedAbis,
                    explicitScriptMode = explicitScriptMode,
                    traceBuild = traceBuild,
                    verboseBuild = verboseBuild,
                    cargoGate = cargoGate,
                )
                is VariantPlanState.Unprepared -> wireUnpreparedVariant(
                    project = project,
                    variant = variant,
                    unprepared = planState,
                )
            }
        }
    }

    private fun resolveAppRoot(project: Project, extension: ImpastoExtension): File {
        val fromProp = project.providers.gradleProperty("impastoAppRoot").orNull
            ?.takeIf(String::isNotBlank)
            ?.let(::File)
        if (fromProp != null) {
            return fromProp.canonicalFile
        }
        val fromExt = extension.source.orNull?.asFile
        if (fromExt != null && fromExt.resolve("app.toml").isFile) {
            return fromExt.canonicalFile
        }
        return project.rootDir.parentFile.canonicalFile
    }

    private fun loadDefaultProperties(appRoot: File): Properties {
        val candidates = listOf(
            appRoot.resolve(".impasto/android/plugins.properties"),
        )
        for (candidate in candidates) {
            if (candidate.isFile) {
                return PlanContractLoader.readPropertiesIfPresent(candidate)
            }
        }
        // Fallback: inspect latest published android plan's plugins.properties if available.
        val defaultDebug = appRoot.resolve(".impasto/views/android/default/debug.json")
        if (defaultDebug.isFile) {
            val state = PlanContractLoader.tryLoadVariantPlan(appRoot, "debug", "debug", null)
            if (state is VariantPlanState.Ready) {
                return PlanContractLoader.readPropertiesIfPresent(
                    state.planDir.resolve("android/plugins.properties"),
                )
            }
        }
        return Properties()
    }

    private fun resolveAbis(
        project: Project,
        extension: ImpastoExtension,
        props: Properties,
    ): Set<String> {
        val propAbis = project.providers.gradleProperty("impastoAbis").orNull
            ?.split(',')
            ?.map(String::trim)
            ?.filter(String::isNotEmpty)
            ?.toSet()
        val extAbis = extension.abis.orNull?.takeIf { it.isNotEmpty() }
        val configAbis = props.getProperty("abis", "")
            .split(',')
            .map(String::trim)
            .filter(String::isNotEmpty)
            .toSet()
            .takeIf { it.isNotEmpty() }
        val selected = propAbis ?: extAbis ?: configAbis ?: SUPPORTED_ABIS
        val unknown = selected - SUPPORTED_ABIS
        if (unknown.isNotEmpty()) {
            throw GradleException(
                "Unsupported Android ABIs: ${unknown.joinToString()}; expected subset of ${SUPPORTED_ABIS.joinToString()}",
            )
        }
        return selected
    }

    private fun configureNonClobberingDefaults(
        project: Project,
        androidExt: ApplicationExtension,
        compat: CompatManifest,
        props: Properties,
        selectedAbis: Set<String>,
    ) {
        if (androidExt.namespace.isNullOrBlank()) {
            androidExt.namespace = "dev.impasto.runner"
        }
        if (androidExt.compileSdk == null) {
            androidExt.compileSdk = compat.android.compileSdk
        }
        if (androidExt.ndkVersion.isBlank()) {
            androidExt.ndkVersion = compat.android.ndk
        }
        androidExt.defaultConfig.apply {
            if (applicationId == null) {
                applicationId = props.getProperty("applicationId", "dev.impasto.host")
            }
            if (versionName == null) {
                versionName = props.getProperty("versionName", "0.1.0")
            }
            if (versionCode == null) {
                versionCode = props.getProperty("versionCode", "1").toIntOrNull() ?: 1
            }
            if (minSdk == null) {
                minSdk = compat.android.minSdk
            }
            if (targetSdk == null) {
                targetSdk = compat.android.targetSdk
            }
            manifestPlaceholders.putIfAbsent(
                "impastoAppLabel",
                props.getProperty("appName", "Impasto"),
            )
            val defaultLaunchTheme = if (project.file("src/main/res/values/styles.xml").isFile) {
                "@style/LaunchTheme"
            } else {
                "@android:style/Theme.DeviceDefault.NoActionBar"
            }
            manifestPlaceholders.putIfAbsent(
                "impastoLaunchTheme",
                props.getProperty("launchTheme", defaultLaunchTheme),
            )
            if (ndk.abiFilters.isEmpty()) {
                ndk.abiFilters.addAll(selectedAbis)
            }
        }
        androidExt.compileOptions.apply {
            sourceCompatibility = JavaVersion.VERSION_17
            targetCompatibility = JavaVersion.VERSION_17
        }
        androidExt.buildTypes.findByName("release")?.let { release ->
            if (release.ndk.debugSymbolLevel.isNullOrBlank()) {
                release.ndk.debugSymbolLevel = "FULL"
            }
        }
    }

    private fun configureExplicitSigning(
        project: Project,
        androidExt: ApplicationExtension,
    ) {
        val signingVars = listOf(
            "IMPASTO_ANDROID_KEYSTORE",
            "IMPASTO_ANDROID_STORE_PASSWORD",
            "IMPASTO_ANDROID_KEY_ALIAS",
            "IMPASTO_ANDROID_KEY_PASSWORD",
        ).associateWith { name ->
            project.providers.environmentVariable(name).orNull?.takeUnless(String::isBlank)
        }
        if (signingVars.values.any { it != null } && signingVars.values.any { it == null }) {
            val missing = signingVars.filterValues { it == null }.keys.joinToString()
            throw GradleException("Missing Android signing configuration: $missing")
        }

        val keystorePath = signingVars["IMPASTO_ANDROID_KEYSTORE"]
        val localSigning = project.providers.gradleProperty("impastoProfile").orNull == "true" ||
            project.providers.gradleProperty("impastoLocalSigning").orNull == "true"

        if (keystorePath != null) {
            val releaseConfig = androidExt.signingConfigs.maybeCreate("impastoRelease")
            releaseConfig.storeFile = project.file(keystorePath)
            releaseConfig.storePassword = signingVars["IMPASTO_ANDROID_STORE_PASSWORD"]
            releaseConfig.keyAlias = signingVars["IMPASTO_ANDROID_KEY_ALIAS"]
            releaseConfig.keyPassword = signingVars["IMPASTO_ANDROID_KEY_PASSWORD"]
        }

        val releaseType = androidExt.buildTypes.findByName("release") ?: return
        when {
            keystorePath != null -> {
                releaseType.signingConfig = androidExt.signingConfigs.getByName("impastoRelease")
            }
            localSigning -> {
                releaseType.signingConfig = androidExt.signingConfigs.getByName("debug")
            }
            releaseType.signingConfig == null -> {
                // Direct release builds NEVER implicitly fall back to the debug signing key.
                releaseType.signingConfig = null
            }
        }
    }

    private fun configureKotlinToolchain(project: Project) {
        project.plugins.withId("org.jetbrains.kotlin.android") {
            val kotlinExt = project.extensions.findByName("kotlin") ?: return@withId
            val method = kotlinExt.javaClass.methods.firstOrNull {
                it.name == "jvmToolchain" && it.parameterCount == 1 && it.parameterTypes[0] == Int::class.javaPrimitiveType
            }
            method?.invoke(kotlinExt, 17)
        }
    }

    private fun wireReadyVariant(
        project: Project,
        androidExt: ApplicationExtension,
        androidComponents: ApplicationAndroidComponentsExtension,
        variant: ApplicationVariant,
        plan: VariantPlanState.Ready,
        appRoot: File,
        cliExecutable: String,
        selectedAbis: Set<String>,
        explicitScriptMode: String?,
        traceBuild: Boolean,
        verboseBuild: Boolean,
        cargoGate: org.gradle.api.provider.Provider<ImpastoCargoGate>,
    ) {
        val capital = variant.name.replaceFirstChar { it.uppercase() }
        val isRelease = plan.mode == "release"

        // 1. Wire exact variant dependencies (zero fallback to full plugins!).
        val depConfigName = resolveImplementationConfigName(project, variant)
        val companionModules = mutableListOf<String>()
        for (module in plan.view.modules) {
            val gradleName = module.gradleModule ?: continue
            if (module.generated) continue
            project.dependencies.add(depConfigName, project.project(":$gradleName"))
            companionModules.add(gradleName)
        }
        plan.view.permissionsModule?.gradleModule?.let { permModule ->
            project.dependencies.add(depConfigName, project.project(":$permModule"))
            companionModules.add(permModule)
        }

        // 2. Wire generated Kotlin registrant directory for this variant.
        if (plan.generatedKotlinDir.isDirectory) {
            variant.sources.java?.addStaticSourceDirectory(plan.generatedKotlinDir.path)
        }

        // 3. Configure jniLibs packaging rules.
        variant.packaging.jniLibs.useLegacyPackaging.set(!isRelease)
        variant.packaging.jniLibs.useLegacyPackagingFromBundle.set(!isRelease)
        if (!isRelease) {
            variant.packaging.jniLibs.keepDebugSymbols.add("**/libimpasto.so")
        }

        val effectiveScriptMode = explicitScriptMode?.takeIf(String::isNotBlank)
            ?: plan.view.scriptMode.cliValue()
        val assembleOutputDir = project.layout.buildDirectory.dir("intermediates/impasto/assemble/${variant.name}")
        val depfileOutput = project.layout.buildDirectory.file("intermediates/impasto/assemble/${variant.name}/assemble.d")
        val cargoTargetDir = project.providers.gradleProperty("impastoCargoTargetDir").orNull
            ?.takeIf(String::isNotBlank)
            ?.let(project::file)
            ?: project.providers.environmentVariable("CARGO_TARGET_DIR").orNull
                ?.takeIf(String::isNotBlank)
                ?.let(project::file)
            ?: appRoot.resolve("build/target")
        val envNdk = System.getenv("ANDROID_NDK_HOME") ?: System.getenv("ANDROID_NDK_ROOT")
        val apiLevel = androidExt.defaultConfig.minSdk ?: 26
        val sdkDirectory = androidComponents.sdkComponents.sdkDirectory.map { it.asFile.path }

        val inputFiles = buildLayeredInputs(project, appRoot, plan, depfileOutput.get().asFile)

        // Stage 1: ImpastoAssembleTask
        val assembleTask = project.tasks.register("impastoAssemble$capital", ImpastoAssembleTask::class.java) {
            group = "impasto"
            description = "Assemble Impasto scripts, assets, and Rust JNI libraries for ${variant.name}."
            usesService(cargoGate)
            this.cliExecutable.set(cliExecutable)
            this.planId.set(plan.view.planId)
            this.planJsonPath.set(plan.planJsonFile.path)
            this.mode.set(plan.mode)
            this.scriptMode.set(effectiveScriptMode)
            this.variantName.set(variant.name)
            if (!plan.flavor.isNullOrBlank()) {
                this.flavor.set(plan.flavor)
            }
            this.abis.set(selectedAbis.sorted())
            this.minSdk.set(apiLevel)
            this.androidSdkDir.set(sdkDirectory)
            if (!envNdk.isNullOrBlank()) {
                this.androidNdkDir.set(envNdk)
            }
            this.trace.set(traceBuild)
            this.verbose.set(verboseBuild)
            this.appRootDir.set(appRoot)
            this.cargoTargetDir.set(cargoTargetDir)
            this.sourceInputs.from(inputFiles)
            this.outputDir.set(assembleOutputDir)
            this.depfile.set(depfileOutput)
            // Conservative invalidation until Cargo/Rust inputs are fully modeled via depfile.
            outputs.upToDateWhen { false }
        }

        // Stage 2a: CopyImpastoAssetsTask transformed into SingleArtifact.ASSETS
        val copyAssetsTask = project.tasks.register("copyImpastoAssets$capital", CopyImpastoAssetsTask::class.java) {
            group = "impasto"
            description = "Copy assembled Impasto assets into merged Android assets for ${variant.name}."
            this.assembleDir.set(assembleTask.flatMap { it.outputDir })
        }
        variant.artifacts.use(copyAssetsTask)
            .wiredWithDirectories(
                CopyImpastoAssetsTask::mergedAssetsDir,
                CopyImpastoAssetsTask::outputDir,
            )
            .toTransform(SingleArtifact.ASSETS)

        // Stage 2b: CopyImpastoJniLibsTask wired to a separate generated jniLibs directory
        val copyJniLibsTask = project.tasks.register("copyImpastoJniLibs$capital", CopyImpastoJniLibsTask::class.java) {
            group = "impasto"
            description = "Copy assembled libimpasto.so libraries into jniLibs for ${variant.name}."
            this.assembleDir.set(assembleTask.flatMap { it.outputDir })
            this.outputDir.set(project.layout.buildDirectory.dir("generated/impasto/jniLibs/${variant.name}"))
        }
        variant.sources.jniLibs?.addGeneratedSourceDirectory(
            copyJniLibsTask,
            CopyImpastoJniLibsTask::outputDir,
        )

        // Stage 3: Authoritative artifact receipts (separate tasks so APK never forces AAB & vice versa).
        val appId = variant.applicationId
        val isSigned = androidExt.buildTypes.findByName(variant.buildType ?: "debug")?.signingConfig != null ||
            !isRelease

        val apkReceiptTask = project.tasks.register(
            "writeAndroidApkReceipt$capital",
            WriteAndroidReceiptTask::class.java,
        ) {
            group = "impasto"
            description = "Write APK ArtifactReceipt for ${variant.name}."
            this.artifactKind.set("apk")
            this.planId.set(plan.view.planId)
            this.applicationId.set(appId)
            if (!plan.flavor.isNullOrBlank()) {
                this.flavor.set(plan.flavor)
            }
            this.archs.set(selectedAbis.sorted())
            this.signed.set(isSigned)
            this.assembleDir.set(assembleTask.flatMap { it.outputDir })
            this.apkDir.set(variant.artifacts.get(SingleArtifact.APK))
            this.builtArtifactsLoader.set(variant.artifacts.getBuiltArtifactsLoader())
            this.receiptFile.set(project.layout.buildDirectory.file("outputs/impasto/${variant.name}/apk-receipt.json"))
        }

        val bundleReceiptTask = project.tasks.register(
            "writeAndroidBundleReceipt$capital",
            WriteAndroidReceiptTask::class.java,
        ) {
            group = "impasto"
            description = "Write App Bundle ArtifactReceipt for ${variant.name}."
            this.artifactKind.set("appbundle")
            this.planId.set(plan.view.planId)
            this.applicationId.set(appId)
            if (!plan.flavor.isNullOrBlank()) {
                this.flavor.set(plan.flavor)
            }
            this.archs.set(selectedAbis.sorted())
            this.signed.set(isSigned)
            this.assembleDir.set(assembleTask.flatMap { it.outputDir })
            this.bundleFile.set(variant.artifacts.get(SingleArtifact.BUNDLE))
            this.builtArtifactsLoader.set(variant.artifacts.getBuiltArtifactsLoader())
            this.receiptFile.set(project.layout.buildDirectory.file("outputs/impasto/${variant.name}/bundle-receipt.json"))
        }

        project.tasks.matching { it.name == "assemble$capital" }.configureEach {
            finalizedBy(apkReceiptTask)
        }
        project.tasks.matching { it.name == "bundle$capital" }.configureEach {
            finalizedBy(bundleReceiptTask)
        }

        // Independent AAR packaging task (never depends on legacy :app:cargoImpasto*).
        val modeCapital = plan.mode.replaceFirstChar { it.uppercase() }
        val hostProject = project.project(":impasto-host")
        val aarTask = project.tasks.register(
            "impastoPackageAar$capital",
            PackageImpastoAarTask::class.java,
        ) {
            group = "impasto"
            description = "Package independent Impasto host AAR and companion plugin AARs for ${variant.name}."
            dependsOn(assembleTask)
            dependsOn(":impasto-host:assemble$modeCapital")
            for (moduleName in companionModules) {
                dependsOn(":$moduleName:assemble$modeCapital")
            }
            this.planId.set(plan.view.planId)
            this.mode.set(plan.mode)
            this.applicationId.set(appId)
            if (!plan.flavor.isNullOrBlank()) {
                this.flavor.set(plan.flavor)
            }
            this.archs.set(selectedAbis.sorted())
            this.hostAar.set(hostProject.layout.buildDirectory.file("outputs/aar/impasto-host-${plan.mode}.aar"))
            this.assembleDir.set(assembleTask.flatMap { it.outputDir })
            this.companionAarPaths.set(
                project.provider {
                    val companionMap = mutableMapOf<String, String>()
                    for (moduleName in companionModules) {
                        val moduleProject = project.project(":$moduleName")
                        companionMap[moduleName] = moduleProject.layout.buildDirectory
                            .file("outputs/aar/$moduleName-${plan.mode}.aar")
                            .get()
                            .asFile
                            .path
                    }
                    companionMap
                },
            )
            this.outputDir.set(project.layout.buildDirectory.dir("outputs/impasto/aar/${variant.name}"))
            this.receiptFile.set(project.layout.buildDirectory.file("outputs/impasto/${variant.name}/aar-receipt.json"))
        }
        // Keep reference live so strict configuration validates task registration.
        aarTask.let { }

        val mavenRepoProp = project.providers.gradleProperty("impastoMavenRepo").orNull
            ?.takeIf(String::isNotBlank)
        val mavenRepoTarget = if (mavenRepoProp != null) {
            project.file(mavenRepoProp)
        } else {
            project.layout.buildDirectory.dir("outputs/impasto/maven/${variant.name}").get().asFile
        }
        val appArtifactName = androidExt.defaultConfig.manifestPlaceholders["impastoAppLabel"]
            ?.toString()
            ?.takeIf(String::isNotBlank)
            ?: project.rootProject.name.takeIf(String::isNotBlank)
            ?: "impasto-app"
        val appVersion = androidExt.defaultConfig.versionName?.takeIf(String::isNotBlank) ?: "0.1.0"
        val mavenTask = project.tasks.register(
            "publishImpastoMaven$capital",
            PublishImpastoMavenTask::class.java,
        ) {
            group = "impasto"
            description = "Publish packaged app and companion plugin AARs to a local Maven repository for ${variant.name}."
            dependsOn(aarTask)
            this.planId.set(plan.view.planId)
            this.groupId.set(ImpastoMavenPublisher.DEFAULT_APP_GROUP)
            this.appName.set(appArtifactName)
            this.version.set(appVersion)
            this.mode.set(plan.mode)
            this.aarReceiptFile.set(aarTask.flatMap { it.receiptFile })
            this.androidViewFile.set(plan.planDir.resolve("android-view.json"))
            this.transitiveDependencies.set(
                listOf(
                    "androidx.activity:activity:1.10.1",
                    "androidx.core:core:1.15.0",
                    "androidx.window:window-java:1.2.0",
                ),
            )
            this.mavenRepoDir.set(mavenRepoTarget)
            this.mavenReceiptFile.set(
                project.layout.buildDirectory.file("outputs/impasto/${variant.name}/maven-receipt.json"),
            )
        }
        mavenTask.let { }
    }

    private fun wireUnpreparedVariant(
        project: Project,
        variant: ApplicationVariant,
        unprepared: VariantPlanState.Unprepared,
    ) {
        val capital = variant.name.replaceFirstChar { it.uppercase() }
        val requirePlan: TaskProvider<RequireImpastoPlanTask> = project.tasks.register(
            "impastoRequirePlan$capital",
            RequireImpastoPlanTask::class.java,
        ) {
            group = "impasto"
            description = "Fail execution if variant '${variant.name}' has no prepared Impasto plan."
            this.variantName.set(variant.name)
            this.reason.set(unprepared.reason)
            this.prepareCommand.set(unprepared.prepareCommand)
        }
        val gatedTasks = setOf(
            "pre${capital}Build",
            "compile${capital}Kotlin",
            "merge${capital}Assets",
            "assemble$capital",
            "bundle$capital",
            "impastoPackageAar$capital",
            "publishImpastoMaven$capital",
        )
        project.tasks.matching { it.name in gatedTasks }.configureEach {
            dependsOn(requirePlan)
        }
    }

    private fun resolveImplementationConfigName(project: Project, variant: ApplicationVariant): String {
        val variantImpl = "${variant.name}Implementation"
        if (project.configurations.findByName(variantImpl) != null) {
            return variantImpl
        }
        val buildTypeImpl = "${variant.buildType ?: "debug"}Implementation"
        if (project.configurations.findByName(buildTypeImpl) != null) {
            return buildTypeImpl
        }
        return "implementation"
    }

    private fun buildLayeredInputs(
        project: Project,
        appRoot: File,
        plan: VariantPlanState.Ready,
        depfile: File,
    ): FileCollection {
        var collection: FileCollection = project.files(
            appRoot.resolve("app.toml"),
            plan.planJsonFile,
            plan.planDir.resolve("android-view.json"),
        )
        val lockfile = appRoot.resolve("impasto.lock")
        if (lockfile.isFile) {
            collection = collection.plus(project.files(lockfile))
        }
        for (dirName in listOf("src", "assets", "rust")) {
            val dir = appRoot.resolve(dirName)
            if (dir.isDirectory) {
                collection = collection.plus(
                    project.fileTree(dir) {
                        exclude("**/target/**", "**/.git/**", "**/.DS_Store")
                    },
                )
            }
        }
        for (module in plan.view.modules) {
            if (module.generated) continue
            val moduleDir = PlanContractLoader.resolveModuleDir(appRoot, module.path)
            if (moduleDir.isDirectory) {
                collection = collection.plus(
                    project.fileTree(moduleDir) {
                        exclude("**/build/**", "**/.gradle/**", "**/.DS_Store")
                    },
                )
            }
        }
        val depInputs = DepfileParser.parseInputs(depfile).filter(File::isFile)
        if (depInputs.isNotEmpty()) {
            collection = collection.plus(project.files(depInputs))
        }
        return collection
    }

    internal companion object {
        val SUPPORTED_ABIS: Set<String> = setOf("arm64-v8a", "x86_64")
    }
}
