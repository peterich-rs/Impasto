package dev.impasto.gradle.tasks

import dev.impasto.gradle.model.AndroidPlanView
import dev.impasto.gradle.model.ArtifactReceipt
import dev.impasto.gradle.model.ImpastoJson
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import org.gradle.api.DefaultTask
import org.gradle.api.GradleException
import org.gradle.api.file.DirectoryProperty
import org.gradle.api.file.RegularFileProperty
import org.gradle.api.provider.ListProperty
import org.gradle.api.provider.Property
import org.gradle.api.tasks.Input
import org.gradle.api.tasks.InputFile
import org.gradle.api.tasks.OutputDirectory
import org.gradle.api.tasks.OutputFile
import org.gradle.api.tasks.PathSensitive
import org.gradle.api.tasks.PathSensitivity
import org.gradle.api.tasks.TaskAction
import org.gradle.work.DisableCachingByDefault
import java.io.File
import java.security.MessageDigest

data class MavenArtifactRecord(
    val groupId: String,
    val artifactId: String,
    val version: String,
    val coordinate: String,
    val aarPath: String,
    val pomPath: String,
    val sha256: String,
) {
    fun toJson(): JsonObject = buildJsonObject {
        put("groupId", groupId)
        put("artifactId", artifactId)
        put("version", version)
        put("coordinate", coordinate)
        put("aarPath", aarPath)
        put("pomPath", pomPath)
        put("sha256", sha256)
    }
}

data class MavenPublishReceipt(
    val schemaVersion: Int,
    val planId: String,
    val groupId: String,
    val artifactId: String,
    val version: String,
    val coordinate: String,
    val repoDir: String,
    val artifacts: List<MavenArtifactRecord>,
) {
    fun toJsonString(): String = ImpastoJson.encodeToString(
        JsonElement.serializer(),
        buildJsonObject {
            put("schemaVersion", schemaVersion)
            put("planId", planId)
            put("groupId", groupId)
            put("artifactId", artifactId)
            put("version", version)
            put("coordinate", coordinate)
            put("repoDir", repoDir)
            put(
                "artifacts",
                buildJsonArray {
                    artifacts.forEach { add(it.toJson()) }
                },
            )
        },
    )
}

data class MavenCoordinate(
    val groupId: String,
    val artifactId: String,
    val version: String,
    val packaging: String? = null,
    val scope: String? = null,
) {
    fun notation(): String = "$groupId:$artifactId:$version"
}

/**
 * Pure helper implementing local Maven repository layout generation (`.aar`, `.pom`, `.sha256`).
 */
internal object ImpastoMavenPublisher {
    const val DEFAULT_APP_GROUP = "dev.impasto.app"
    const val DEFAULT_PLUGIN_GROUP = "dev.impasto.plugin"
    const val RECEIPT_SCHEMA_VERSION = 1

    data class Request(
        val planId: String,
        val groupId: String,
        val appName: String,
        val version: String,
        val mode: String,
        val aarReceiptFile: File,
        val androidViewFile: File,
        val transitiveDependencies: List<String>,
        val mavenRepoDir: File,
        val receiptOutputFile: File,
    )

    fun publish(request: Request): MavenPublishReceipt {
        if (!request.aarReceiptFile.isFile) {
            throw GradleException("Missing AAR receipt at ${request.aarReceiptFile.path}")
        }
        val aarReceipt = ImpastoJson.decodeFromString(
            ArtifactReceipt.serializer(),
            request.aarReceiptFile.readText(Charsets.UTF_8),
        )
        val androidView = if (request.androidViewFile.isFile) {
            ImpastoJson.decodeFromString(
                AndroidPlanView.serializer(),
                request.androidViewFile.readText(Charsets.UTF_8),
            )
        } else {
            null
        }

        val appArtifactId = sanitizeArtifactId(request.appName)
        val appVersion = request.version.trim().ifEmpty { "0.1.0" }
        val appGroup = request.groupId.trim().ifEmpty { DEFAULT_APP_GROUP }
        val profile = request.mode.lowercase()

        val primaryEntry = aarReceipt.outputs.firstOrNull { it.role == "aar" }
            ?: throw GradleException(
                "AAR receipt ${request.aarReceiptFile.path} is missing primary 'aar' output",
            )
        val primaryAar = File(primaryEntry.path)
        if (!primaryAar.isFile) {
            throw GradleException("Missing packaged app AAR at ${primaryAar.path}")
        }

        val repoDir = request.mavenRepoDir.canonicalFile
        repoDir.mkdirs()

        val publishedRecords = mutableListOf<MavenArtifactRecord>()
        val appDependencies = mutableListOf<MavenCoordinate>()

        val viewModulesByGradle = androidView?.modules
            ?.filter { !it.generated && !it.gradleModule.isNullOrBlank() }
            ?.associateBy { it.gradleModule!! }
            ?: emptyMap()
        val permissionsGradle = androidView?.permissionsModule?.gradleModule

        // Publish companion plugin AARs first so they can be declared in the app POM.
        for (entry in aarReceipt.outputs.filter { it.role == "pluginAar" }) {
            val sourceAar = File(entry.path)
            if (!sourceAar.isFile) {
                throw GradleException("Missing companion plugin AAR at ${sourceAar.path}")
            }
            val moduleKey = extractCompanionModuleName(sourceAar.name, profile)
            val pluginArtifactId = when {
                moduleKey in viewModulesByGradle -> sanitizeArtifactId(moduleKey)
                moduleKey == permissionsGradle -> sanitizeArtifactId(moduleKey)
                else -> sanitizeArtifactId(moduleKey)
            }
            val pluginRecord = publishArtifact(
                repoDir = repoDir,
                groupId = DEFAULT_PLUGIN_GROUP,
                artifactId = pluginArtifactId,
                version = appVersion,
                sourceAar = sourceAar,
                dependencies = emptyList(),
            )
            publishedRecords.add(pluginRecord)
            appDependencies.add(
                MavenCoordinate(
                    groupId = DEFAULT_PLUGIN_GROUP,
                    artifactId = pluginArtifactId,
                    version = appVersion,
                    packaging = "aar",
                    scope = "runtime",
                ),
            )
        }

        for (notation in request.transitiveDependencies) {
            val parsed = parseCoordinate(notation)
            appDependencies.add(
                parsed.copy(
                    scope = parsed.scope ?: "runtime",
                ),
            )
        }

        val appRecord = publishArtifact(
            repoDir = repoDir,
            groupId = appGroup,
            artifactId = appArtifactId,
            version = appVersion,
            sourceAar = primaryAar,
            dependencies = appDependencies,
        )
        // Put the primary app artifact first in the receipt list.
        val allRecords = listOf(appRecord) + publishedRecords

        val publishReceipt = MavenPublishReceipt(
            schemaVersion = RECEIPT_SCHEMA_VERSION,
            planId = request.planId,
            groupId = appGroup,
            artifactId = appArtifactId,
            version = appVersion,
            coordinate = appRecord.coordinate,
            repoDir = repoDir.path,
            artifacts = allRecords,
        )
        request.receiptOutputFile.parentFile?.mkdirs()
        request.receiptOutputFile.writeText(
            publishReceipt.toJsonString(),
            Charsets.UTF_8,
        )
        return publishReceipt
    }

    internal fun publishArtifact(
        repoDir: File,
        groupId: String,
        artifactId: String,
        version: String,
        sourceAar: File,
        dependencies: List<MavenCoordinate>,
    ): MavenArtifactRecord {
        val artifactDir = repoDir
            .resolve(groupId.replace('.', '/'))
            .resolve(artifactId)
            .resolve(version)
        artifactDir.mkdirs()

        val baseName = "$artifactId-$version"
        val destAar = artifactDir.resolve("$baseName.aar")
        val destPom = artifactDir.resolve("$baseName.pom")
        val destAarSha = artifactDir.resolve("$baseName.aar.sha256")
        val destPomSha = artifactDir.resolve("$baseName.pom.sha256")

        copyAtomic(sourceAar, destAar)
        val aarSha = sha256Hex(destAar.readBytes())
        destAarSha.writeText("$aarSha\n", Charsets.UTF_8)

        val pomXml = renderPom(
            groupId = groupId,
            artifactId = artifactId,
            version = version,
            dependencies = dependencies,
        )
        destPom.writeText(pomXml, Charsets.UTF_8)
        val pomSha = sha256Hex(pomXml.toByteArray(Charsets.UTF_8))
        destPomSha.writeText("$pomSha\n", Charsets.UTF_8)

        return MavenArtifactRecord(
            groupId = groupId,
            artifactId = artifactId,
            version = version,
            coordinate = "$groupId:$artifactId:$version",
            aarPath = destAar.path,
            pomPath = destPom.path,
            sha256 = aarSha,
        )
    }

    internal fun renderPom(
        groupId: String,
        artifactId: String,
        version: String,
        dependencies: List<MavenCoordinate>,
    ): String {
        val depsBlock = if (dependencies.isEmpty()) {
            ""
        } else {
            val entries = dependencies.joinToString("\n") { dep ->
                buildString {
                    appendLine("    <dependency>")
                    appendLine("      <groupId>${escapeXml(dep.groupId)}</groupId>")
                    appendLine("      <artifactId>${escapeXml(dep.artifactId)}</artifactId>")
                    appendLine("      <version>${escapeXml(dep.version)}</version>")
                    dep.packaging?.let { type ->
                        appendLine("      <type>${escapeXml(type)}</type>")
                    }
                    dep.scope?.let { scope ->
                        appendLine("      <scope>${escapeXml(scope)}</scope>")
                    }
                    append("    </dependency>")
                }
            }
            "\n  <dependencies>\n$entries\n  </dependencies>\n"
        }
        return buildString {
            appendLine("""<?xml version="1.0" encoding="UTF-8"?>""")
            appendLine("""<project xmlns="http://maven.apache.org/POM/4.0.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:schemaLocation="http://maven.apache.org/POM/4.0.0 https://maven.apache.org/xsd/maven-4.0.0.xsd">""")
            appendLine("  <modelVersion>4.0.0</modelVersion>")
            appendLine("  <groupId>${escapeXml(groupId)}</groupId>")
            appendLine("  <artifactId>${escapeXml(artifactId)}</artifactId>")
            appendLine("  <version>${escapeXml(version)}</version>")
            append("  <packaging>aar</packaging>")
            if (depsBlock.isEmpty()) {
                appendLine()
            } else {
                append(depsBlock)
            }
            appendLine("</project>")
        }
    }

    internal fun parseCoordinate(notation: String): MavenCoordinate {
        val parts = notation.trim().split(':')
        if (parts.size < 3 || parts.any(String::isBlank)) {
            throw GradleException(
                "Invalid Maven dependency coordinate '$notation'; expected group:artifact:version",
            )
        }
        return MavenCoordinate(
            groupId = parts[0],
            artifactId = parts[1],
            version = parts[2],
        )
    }

    internal fun sanitizeArtifactId(raw: String): String {
        val cleaned = raw.trim()
            .lowercase()
            .replace(Regex("[^a-z0-9._-]+"), "-")
            .trim('-')
        return cleaned.ifEmpty { "impasto-app" }
    }

    private fun extractCompanionModuleName(fileName: String, profile: String): String {
        val withoutPrefix = fileName.removePrefix("plugin-")
        val suffix = "-$profile.aar"
        return if (withoutPrefix.endsWith(suffix)) {
            withoutPrefix.removeSuffix(suffix)
        } else {
            withoutPrefix.removeSuffix(".aar")
        }
    }

    private fun escapeXml(value: String): String = value
        .replace("&", "&amp;")
        .replace("<", "&lt;")
        .replace(">", "&gt;")
        .replace("\"", "&quot;")
        .replace("'", "&apos;")

    private fun copyAtomic(source: File, target: File) {
        val tmp = target.parentFile.resolve(".${target.name}.tmp")
        source.copyTo(tmp, overwrite = true)
        if (target.exists() && !target.delete()) {
            tmp.delete()
            throw GradleException("Could not replace ${target.path}")
        }
        if (!tmp.renameTo(target)) {
            tmp.copyTo(target, overwrite = true)
            tmp.delete()
        }
    }

    internal fun sha256Hex(bytes: ByteArray): String {
        val digest = MessageDigest.getInstance("SHA-256").digest(bytes)
        return buildString(digest.size * 2) {
            for (byte in digest) {
                append(((byte.toInt() ushr 4) and 0xF).toString(16))
                append((byte.toInt() and 0xF).toString(16))
            }
        }
    }
}

/**
 * Publishes the packaged app AAR and companion plugin AARs into a standards-compliant
 * local Maven repository layout with POM metadata and SHA-256 checksums.
 */
@DisableCachingByDefault(because = "Publishes artifacts into a user-specified local Maven repository")
abstract class PublishImpastoMavenTask : DefaultTask() {
    @get:Input
    abstract val planId: Property<String>

    @get:Input
    abstract val groupId: Property<String>

    @get:Input
    abstract val appName: Property<String>

    @get:Input
    abstract val version: Property<String>

    @get:Input
    abstract val mode: Property<String>

    @get:InputFile
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val aarReceiptFile: RegularFileProperty

    @get:InputFile
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val androidViewFile: RegularFileProperty

    @get:Input
    abstract val transitiveDependencies: ListProperty<String>

    @get:OutputDirectory
    abstract val mavenRepoDir: DirectoryProperty

    @get:OutputFile
    abstract val mavenReceiptFile: RegularFileProperty

    @TaskAction
    fun publishMaven() {
        ImpastoMavenPublisher.publish(
            ImpastoMavenPublisher.Request(
                planId = planId.get(),
                groupId = groupId.get(),
                appName = appName.get(),
                version = version.get(),
                mode = mode.get(),
                aarReceiptFile = aarReceiptFile.get().asFile,
                androidViewFile = androidViewFile.get().asFile,
                transitiveDependencies = transitiveDependencies.get(),
                mavenRepoDir = mavenRepoDir.get().asFile,
                receiptOutputFile = mavenReceiptFile.get().asFile,
            ),
        )
    }
}
