package dev.impasto.gradle.tasks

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
import org.gradle.api.provider.MapProperty
import org.gradle.api.provider.Property
import org.gradle.api.tasks.Input
import org.gradle.api.tasks.InputDirectory
import org.gradle.api.tasks.InputFile
import org.gradle.api.tasks.Optional
import org.gradle.api.tasks.OutputDirectory
import org.gradle.api.tasks.OutputFile
import org.gradle.api.tasks.PathSensitive
import org.gradle.api.tasks.PathSensitivity
import org.gradle.api.tasks.TaskAction
import java.io.File
import org.gradle.work.DisableCachingByDefault
import java.util.zip.ZipEntry
import java.util.zip.ZipFile
import java.util.zip.ZipOutputStream

/**
 * Packages an independent Android host AAR (`app-<mode>.aar`) together with companion plugin AARs,
 * consuming `ImpastoAssembleTask` outputs directly without depending on legacy `:app:cargoImpasto*`.
 */
@DisableCachingByDefault(because = "Packages local AARs with absolute receipt paths")
abstract class PackageImpastoAarTask : DefaultTask() {
    @get:Input
    abstract val planId: Property<String>

    @get:Input
    abstract val mode: Property<String>

    @get:Input
    abstract val applicationId: Property<String>

    @get:Input
    @get:Optional
    abstract val flavor: Property<String>

    @get:Input
    abstract val archs: ListProperty<String>

    @get:InputFile
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val hostAar: RegularFileProperty

    @get:InputDirectory
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val assembleDir: DirectoryProperty

    @get:Input
    abstract val companionAarPaths: MapProperty<String, String>

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @get:OutputFile
    abstract val receiptFile: RegularFileProperty

    @TaskAction
    fun packageAar() {
        val assembleRoot = assembleDir.get().asFile
        val contractFile = assembleRoot.resolve("framework-outputs.json")
        if (!contractFile.isFile) {
            throw GradleException("Missing framework-outputs.json at ${contractFile.path}")
        }
        val frameworkOutputs = ImpastoJson.decodeFromString(
            FrameworkOutputs.serializer(),
            contractFile.readText(Charsets.UTF_8),
        )
        val baseAar = hostAar.get().asFile
        if (!baseAar.isFile) {
            throw GradleException("Missing host AAR at ${baseAar.path}")
        }
        val assetsDir = assembleRoot.resolve("assets")
        val jniLibsDir = assembleRoot.resolve("jniLibs")
        if (!assetsDir.isDirectory || !jniLibsDir.isDirectory) {
            throw GradleException(
                "Missing assembled assets/ or jniLibs/ under ${assembleRoot.path}",
            )
        }

        val outDir = outputDir.get().asFile
        outDir.mkdirs()
        val profile = mode.get().lowercase()
        val outAar = outDir.resolve("app-$profile.aar")
        val tempAar = outDir.resolve(".app-$profile.aar.tmp")

        ZipOutputStream(tempAar.outputStream().buffered()).use { zipOut ->
            val written = mutableSetOf<String>()
            ZipFile(baseAar).use { zipIn ->
                val entries = zipIn.entries()
                while (entries.hasMoreElements()) {
                    val entry = entries.nextElement()
                    if (entry.name.startsWith("assets/") || entry.name.startsWith("jni/")) {
                        continue
                    }
                    if (!written.add(entry.name)) continue
                    val copy = ZipEntry(entry.name)
                    zipOut.putNextEntry(copy)
                    if (!entry.isDirectory) {
                        zipIn.getInputStream(entry).use { it.copyTo(zipOut) }
                    }
                    zipOut.closeEntry()
                }
            }
            addTreeToZip(zipOut, assetsDir, "assets", written)
            addTreeToZip(zipOut, jniLibsDir, "jni", written)
        }

        if (outAar.exists() && !outAar.delete()) {
            throw GradleException("Could not replace existing AAR at ${outAar.path}")
        }
        if (!tempAar.renameTo(outAar)) {
            tempAar.copyTo(outAar, overwrite = true)
            tempAar.delete()
        }

        val outputs = mutableListOf(WriteAndroidReceiptTask.producedFile(outAar, "aar"))
        val expectedCompanions = mutableSetOf<String>()
        for ((moduleName, rawPath) in companionAarPaths.get().toSortedMap()) {
            val source = File(rawPath)
            if (!source.isFile) {
                throw GradleException(
                    "Missing companion plugin AAR for ':$moduleName' at ${source.path}",
                )
            }
            val fileName = "plugin-$moduleName-$profile.aar"
            val target = outDir.resolve(fileName)
            source.copyTo(target, overwrite = true)
            expectedCompanions.add(fileName)
            outputs.add(WriteAndroidReceiptTask.producedFile(target, "pluginAar"))
        }

        outDir.listFiles()?.forEach { file ->
            if (file.name.startsWith("plugin-") &&
                file.name.endsWith("-$profile.aar") &&
                file.name !in expectedCompanions
            ) {
                file.delete()
            }
        }

        val packagedScriptName = File(frameworkOutputs.packagedScript).name
        val symbolsPath = assembleRoot.resolve("symbols/app.sym").takeIf(File::isFile)?.path
        val receipt = ArtifactReceipt(
            schemaVersion = CONTRACT_SCHEMA_VERSION,
            planId = planId.get(),
            target = TargetPlatform.ANDROID,
            artifact = ArtifactSpec(platform = "android", kind = "aar"),
            scriptMode = frameworkOutputs.scriptMode,
            applicationId = applicationId.get(),
            flavor = flavor.orNull,
            archs = archs.get(),
            signed = false,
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

    private fun addTreeToZip(
        zipOut: ZipOutputStream,
        root: File,
        prefix: String,
        written: MutableSet<String>,
    ) {
        root.walkTopDown().sortedBy { it.path }.forEach { file ->
            if (!file.isFile) return@forEach
            val relative = file.relativeTo(root).invariantSeparatorsPath
            val entryName = "$prefix/$relative"
            if (!written.add(entryName)) return@forEach
            zipOut.putNextEntry(ZipEntry(entryName))
            file.inputStream().use { it.copyTo(zipOut) }
            zipOut.closeEntry()
        }
    }
}
