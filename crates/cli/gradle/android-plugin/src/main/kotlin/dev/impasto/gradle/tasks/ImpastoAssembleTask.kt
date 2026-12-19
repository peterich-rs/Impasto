package dev.impasto.gradle.tasks

import dev.impasto.gradle.DepfileParser
import dev.impasto.gradle.model.CONTRACT_SCHEMA_VERSION
import dev.impasto.gradle.model.FrameworkOutputs
import dev.impasto.gradle.model.ImpastoJson
import org.gradle.api.DefaultTask
import org.gradle.api.GradleException
import org.gradle.api.file.ConfigurableFileCollection
import org.gradle.api.file.DirectoryProperty
import org.gradle.api.file.RegularFileProperty
import org.gradle.api.provider.ListProperty
import org.gradle.api.provider.Property
import org.gradle.api.tasks.Input
import org.gradle.api.tasks.InputFiles
import org.gradle.api.tasks.Internal
import org.gradle.api.tasks.Optional
import org.gradle.api.tasks.OutputDirectory
import org.gradle.api.tasks.OutputFile
import org.gradle.api.tasks.PathSensitive
import org.gradle.api.tasks.PathSensitivity
import org.gradle.api.tasks.TaskAction
import org.gradle.process.ExecOperations
import org.gradle.work.DisableCachingByDefault
import java.io.File
import javax.inject.Inject

/**
 * Pure helper for building `impasto assemble` command lines and verifying output contracts.
 */
object ImpastoAssembleTaskHelper {
    data class AssembleCommandSpec(
        val cliExecutable: String,
        val planJsonPath: String,
        val mode: String,
        val scriptMode: String,
        val variantName: String,
        val flavor: String?,
        val abis: List<String>,
        val minSdk: Int,
        val androidSdkDir: String?,
        val androidNdkDir: String?,
        val outputDir: String,
        val depfilePath: String,
        val trace: Boolean,
        val verbose: Boolean,
    )

    fun buildCommand(spec: AssembleCommandSpec): List<String> {
        val args = mutableListOf(
            spec.cliExecutable,
            "assemble",
            "--plan",
            spec.planJsonPath,
            "--platform",
            "android",
            "--mode",
            spec.mode,
            "--script-mode",
            spec.scriptMode,
            "--variant",
            spec.variantName,
            "--abis",
            spec.abis.sorted().joinToString(","),
            "--min-os",
            spec.minSdk.toString(),
            "--output",
            spec.outputDir,
            "--depfile",
            spec.depfilePath,
        )
        if (!spec.flavor.isNullOrBlank()) {
            args.add("--flavor")
            args.add(spec.flavor)
        }
        if (!spec.androidSdkDir.isNullOrBlank()) {
            args.add("--android-sdk")
            args.add(spec.androidSdkDir)
        }
        if (!spec.androidNdkDir.isNullOrBlank()) {
            args.add("--android-ndk")
            args.add(spec.androidNdkDir)
        }
        if (spec.trace) {
            args.add("--trace")
        }
        if (spec.verbose) {
            args.add("--verbose")
        }
        return args
    }

    fun loadAndValidateOutputs(
        outputDir: File,
        expectedPlanId: String,
    ): FrameworkOutputs {
        val contractFile = outputDir.resolve("framework-outputs.json")
        if (!contractFile.isFile) {
            throw GradleException(
                "impasto assemble did not produce contract at ${contractFile.path}",
            )
        }
        val outputs = ImpastoJson.decodeFromString(
            FrameworkOutputs.serializer(),
            contractFile.readText(Charsets.UTF_8),
        )
        if (outputs.schemaVersion != CONTRACT_SCHEMA_VERSION) {
            throw GradleException(
                "Unsupported framework-outputs.json schemaVersion ${outputs.schemaVersion} " +
                    "(expected $CONTRACT_SCHEMA_VERSION)",
            )
        }
        if (outputs.planId != expectedPlanId) {
            throw GradleException(
                "framework-outputs.json planId '${outputs.planId}' does not match expected '$expectedPlanId'",
            )
        }
        val assetsDir = outputDir.resolve("assets")
        if (!assetsDir.resolve("app.js").isFile && !assetsDir.resolve("app.bin").isFile) {
            throw GradleException(
                "impasto assemble did not produce app.js or app.bin under ${assetsDir.path}",
            )
        }
        return outputs
    }
}

@DisableCachingByDefault(because = "Invokes Cargo and external bundler inputs tracked conservatively")
abstract class ImpastoAssembleTask : DefaultTask() {
    @get:Inject
    abstract val execOps: ExecOperations

    @get:Input
    abstract val cliExecutable: Property<String>

    @get:Input
    abstract val planId: Property<String>

    @get:Input
    abstract val planJsonPath: Property<String>

    @get:Input
    abstract val mode: Property<String>

    @get:Input
    abstract val scriptMode: Property<String>

    @get:Input
    abstract val variantName: Property<String>

    @get:Input
    @get:Optional
    abstract val flavor: Property<String>

    @get:Input
    abstract val abis: ListProperty<String>

    @get:Input
    abstract val minSdk: Property<Int>

    @get:Input
    @get:Optional
    abstract val androidSdkDir: Property<String>

    @get:Input
    @get:Optional
    abstract val androidNdkDir: Property<String>

    @get:Input
    abstract val trace: Property<Boolean>

    @get:Input
    abstract val verbose: Property<Boolean>

    @get:Internal
    abstract val appRootDir: DirectoryProperty

    @get:Internal
    abstract val cargoTargetDir: DirectoryProperty

    @get:InputFiles
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val sourceInputs: ConfigurableFileCollection

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @get:OutputFile
    abstract val depfile: RegularFileProperty

    @TaskAction
    fun assemble() {
        val outDir = outputDir.get().asFile
        outDir.mkdirs()
        val depfileFile = depfile.get().asFile
        depfileFile.parentFile?.mkdirs()

        // Ensure stale depfile entries are observable on errors or subsequent runs.
        val existingDeps = DepfileParser.parseInputs(depfileFile)
        if (verbose.get() && existingDeps.isNotEmpty()) {
            logger.info("Impasto depfile tracked ${existingDeps.size} input file(s)")
        }

        val command = ImpastoAssembleTaskHelper.buildCommand(
            ImpastoAssembleTaskHelper.AssembleCommandSpec(
                cliExecutable = cliExecutable.get(),
                planJsonPath = planJsonPath.get(),
                mode = mode.get(),
                scriptMode = scriptMode.get(),
                variantName = variantName.get(),
                flavor = flavor.orNull,
                abis = abis.get(),
                minSdk = minSdk.get(),
                androidSdkDir = androidSdkDir.orNull,
                androidNdkDir = androidNdkDir.orNull,
                outputDir = outDir.path,
                depfilePath = depfileFile.path,
                trace = trace.get(),
                verbose = verbose.get(),
            ),
        )

        val result = execOps.exec {
            commandLine(command)
            workingDir(appRootDir.get().asFile)
            if (cargoTargetDir.isPresent) {
                environment("CARGO_TARGET_DIR", cargoTargetDir.get().asFile.path)
            }
            if (!androidSdkDir.orNull.isNullOrBlank()) {
                environment("ANDROID_HOME", androidSdkDir.get())
            }
            if (!androidNdkDir.orNull.isNullOrBlank()) {
                environment("ANDROID_NDK_HOME", androidNdkDir.get())
            }
            isIgnoreExitValue = false
        }
        result.assertNormalExitValue()

        ImpastoAssembleTaskHelper.loadAndValidateOutputs(outDir, planId.get())
    }
}
