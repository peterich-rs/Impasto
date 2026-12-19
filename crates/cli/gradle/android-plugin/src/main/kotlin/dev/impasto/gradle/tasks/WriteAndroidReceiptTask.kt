package dev.impasto.gradle.tasks

import com.android.build.api.variant.BuiltArtifactsLoader
import dev.impasto.gradle.model.ArtifactReceipt
import dev.impasto.gradle.model.ArtifactSpec
import dev.impasto.gradle.model.CONTRACT_SCHEMA_VERSION
import dev.impasto.gradle.model.FrameworkOutputs
import dev.impasto.gradle.model.ImpastoJson
import dev.impasto.gradle.model.ProducedFile
import dev.impasto.gradle.model.TargetPlatform
import org.gradle.api.DefaultTask
import org.gradle.api.GradleException
import org.gradle.api.file.DirectoryProperty
import org.gradle.api.file.RegularFileProperty
import org.gradle.api.provider.ListProperty
import org.gradle.api.provider.Property
import org.gradle.api.tasks.Input
import org.gradle.api.tasks.InputDirectory
import org.gradle.api.tasks.InputFile
import org.gradle.api.tasks.Internal
import org.gradle.api.tasks.Optional
import org.gradle.api.tasks.OutputFile
import org.gradle.api.tasks.PathSensitive
import org.gradle.api.tasks.PathSensitivity
import org.gradle.api.tasks.TaskAction
import java.io.File
import java.security.MessageDigest
import org.gradle.work.DisableCachingByDefault

/**
 * Writes an `ArtifactReceipt` (v1) consuming AGP's authoritative `SingleArtifact.APK`
 * (via `BuiltArtifactsLoader`) or `SingleArtifact.BUNDLE`.
 */
@DisableCachingByDefault(because = "Writes authoritative receipt pointing to local artifact paths")
abstract class WriteAndroidReceiptTask : DefaultTask() {
    @get:Input
    abstract val artifactKind: Property<String>

    @get:Input
    abstract val planId: Property<String>

    @get:Input
    abstract val applicationId: Property<String>

    @get:Input
    @get:Optional
    abstract val flavor: Property<String>

    @get:Input
    abstract val archs: ListProperty<String>

    @get:Input
    abstract val signed: Property<Boolean>

    @get:InputDirectory
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val assembleDir: DirectoryProperty

    @get:InputDirectory
    @get:Optional
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val apkDir: DirectoryProperty

    @get:InputFile
    @get:Optional
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val bundleFile: RegularFileProperty

    @get:Internal
    abstract val builtArtifactsLoader: Property<BuiltArtifactsLoader>

    @get:OutputFile
    abstract val receiptFile: RegularFileProperty

    @TaskAction
    fun writeReceipt() {
        val assembleRoot = assembleDir.get().asFile
        val contractFile = assembleRoot.resolve("framework-outputs.json")
        if (!contractFile.isFile) {
            throw GradleException("Missing framework-outputs.json at ${contractFile.path}")
        }
        val frameworkOutputs = ImpastoJson.decodeFromString(
            FrameworkOutputs.serializer(),
            contractFile.readText(Charsets.UTF_8),
        )

        val kind = artifactKind.get()
        val outputs = when (kind) {
            "apk" -> {
                val directory = apkDir.get()
                val artifacts = builtArtifactsLoader.get().load(directory)
                    ?: throw GradleException(
                        "AGP BuiltArtifactsLoader found no APKs in ${directory.asFile.path}",
                    )
                if (artifacts.elements.isEmpty()) {
                    throw GradleException("AGP produced zero APKs in ${directory.asFile.path}")
                }
                artifacts.elements.map { element ->
                    producedFile(File(element.outputFile), "apk")
                }
            }
            "appbundle" -> {
                val aab = bundleFile.get().asFile
                if (!aab.isFile) {
                    throw GradleException("AGP did not produce bundle file at ${aab.path}")
                }
                listOf(producedFile(aab, "appbundle"))
            }
            else -> throw GradleException("Unsupported Android receipt artifact kind '$kind'")
        }

        val symbolsCandidate = assembleRoot.resolve("symbols/app.sym")
        val symbolsPath = symbolsCandidate.takeIf(File::isFile)?.path
        val packagedScriptName = File(frameworkOutputs.packagedScript).name

        val receipt = ArtifactReceipt(
            schemaVersion = CONTRACT_SCHEMA_VERSION,
            planId = planId.get(),
            target = TargetPlatform.ANDROID,
            artifact = ArtifactSpec(platform = "android", kind = kind),
            scriptMode = frameworkOutputs.scriptMode,
            applicationId = applicationId.get(),
            flavor = flavor.orNull,
            archs = archs.get(),
            signed = signed.get(),
            packagedScript = "assets/$packagedScriptName",
            installedContract = "assets/plugins-manifest.json",
            symbolsPath = symbolsPath,
            outputs = outputs,
        )

        val destination = receiptFile.get().asFile
        destination.parentFile?.mkdirs()
        destination.writeText(
            ImpastoJson.encodeToString(ArtifactReceipt.serializer(), receipt),
            Charsets.UTF_8,
        )
    }

    internal companion object {
        fun producedFile(file: File, role: String): ProducedFile {
            val bytes = file.readBytes()
            val digest = MessageDigest.getInstance("SHA-256").digest(bytes)
            val hex = buildString(digest.size * 2) {
                for (byte in digest) {
                    append(((byte.toInt() ushr 4) and 0xF).toString(16))
                    append((byte.toInt() and 0xF).toString(16))
                }
            }
            return ProducedFile(
                path = file.path,
                role = role,
                sha256 = hex,
                sizeBytes = bytes.size.toLong(),
            )
        }
    }
}
