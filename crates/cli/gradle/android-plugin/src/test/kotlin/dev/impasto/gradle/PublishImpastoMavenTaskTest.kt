package dev.impasto.gradle

import dev.impasto.gradle.model.ArtifactReceipt
import dev.impasto.gradle.model.ArtifactSpec
import dev.impasto.gradle.model.CONTRACT_SCHEMA_VERSION
import dev.impasto.gradle.model.ImpastoJson
import dev.impasto.gradle.model.ProducedFile
import dev.impasto.gradle.model.ScriptMode
import dev.impasto.gradle.model.TargetPlatform
import dev.impasto.gradle.tasks.ImpastoMavenPublisher
import org.gradle.api.GradleException
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.io.TempDir
import java.nio.file.Path

class PublishImpastoMavenTaskTest {
    @Test
    fun publishesLocalMavenRepoWithPomDependenciesAndChecksums(@TempDir tempDir: Path) {
        val root = tempDir.toFile()
        val aarDir = root.resolve("aars").apply { mkdirs() }
        val appAarBytes = "fake-app-aar-content".toByteArray(Charsets.UTF_8)
        val pluginAarBytes = "fake-clipboard-aar-content".toByteArray(Charsets.UTF_8)
        val appAar = aarDir.resolve("app-release.aar").apply { writeBytes(appAarBytes) }
        val pluginAar = aarDir.resolve("plugin-impasto-clipboard-release.aar").apply {
            writeBytes(pluginAarBytes)
        }

        val aarReceiptFile = root.resolve("aar-receipt.json")
        val aarReceipt = ArtifactReceipt(
            schemaVersion = CONTRACT_SCHEMA_VERSION,
            planId = "android-release-plan1",
            target = TargetPlatform.ANDROID,
            artifact = ArtifactSpec(platform = "android", kind = "aar"),
            scriptMode = ScriptMode.RELEASE,
            applicationId = "dev.impasto.sample",
            flavor = null,
            archs = listOf("arm64-v8a"),
            signed = false,
            packagedScript = "assets/app.bin",
            installedContract = "assets/plugins-manifest.json",
            symbolsPath = null,
            outputs = listOf(
                ProducedFile(
                    path = appAar.path,
                    role = "aar",
                    sha256 = ImpastoMavenPublisher.sha256Hex(appAarBytes),
                    sizeBytes = appAarBytes.size.toLong(),
                ),
                ProducedFile(
                    path = pluginAar.path,
                    role = "pluginAar",
                    sha256 = ImpastoMavenPublisher.sha256Hex(pluginAarBytes),
                    sizeBytes = pluginAarBytes.size.toLong(),
                ),
            ),
        )
        aarReceiptFile.writeText(
            ImpastoJson.encodeToString(ArtifactReceipt.serializer(), aarReceipt),
            Charsets.UTF_8,
        )

        val androidViewFile = root.resolve("android-view.json")
        androidViewFile.writeText(
            """
            {
              "schemaVersion": 1,
              "planId": "android-release-plan1",
              "configDigest": "abc",
              "sdkFingerprint": "sdk",
              "flavor": null,
              "scriptMode": "release",
              "modules": [
                {
                  "packageId": "@impasto/clipboard",
                  "name": "clipboard",
                  "path": "plugins/clipboard",
                  "gradleModule": "impasto-clipboard",
                  "package": "dev.impasto.clipboard",
                  "pluginClass": "ClipboardPlugin",
                  "generated": false
                }
              ],
              "permissions": [],
              "permissionsModule": null,
              "brandingModule": null,
              "registrationOrder": []
            }
            """.trimIndent(),
            Charsets.UTF_8,
        )

        val repoDir = root.resolve("maven-repo")
        val mavenReceiptFile = root.resolve("maven-receipt.json")
        val receipt = ImpastoMavenPublisher.publish(
            ImpastoMavenPublisher.Request(
                planId = "android-release-plan1",
                groupId = ImpastoMavenPublisher.DEFAULT_APP_GROUP,
                appName = "My Sample App",
                version = "1.2.3",
                mode = "release",
                aarReceiptFile = aarReceiptFile,
                androidViewFile = androidViewFile,
                transitiveDependencies = listOf(
                    "androidx.activity:activity:1.10.1",
                    "androidx.core:core:1.15.0",
                ),
                mavenRepoDir = repoDir,
                receiptOutputFile = mavenReceiptFile,
            ),
        )

        assertEquals("dev.impasto.app:my-sample-app:1.2.3", receipt.coordinate)
        assertEquals(2, receipt.artifacts.size)
        assertTrue(mavenReceiptFile.isFile)

        val appBase = repoDir.resolve("dev/impasto/app/my-sample-app/1.2.3")
        val publishedAppAar = appBase.resolve("my-sample-app-1.2.3.aar")
        val publishedAppPom = appBase.resolve("my-sample-app-1.2.3.pom")
        val publishedAppSha = appBase.resolve("my-sample-app-1.2.3.aar.sha256")
        val publishedAppPomSha = appBase.resolve("my-sample-app-1.2.3.pom.sha256")
        assertTrue(publishedAppAar.isFile)
        assertTrue(publishedAppPom.isFile)
        assertTrue(publishedAppSha.isFile)
        assertTrue(publishedAppPomSha.isFile)
        assertEquals(ImpastoMavenPublisher.sha256Hex(appAarBytes), publishedAppSha.readText().trim())
        assertEquals(
            ImpastoMavenPublisher.sha256Hex(publishedAppPom.readBytes()),
            publishedAppPomSha.readText().trim(),
        )

        val pomText = publishedAppPom.readText(Charsets.UTF_8)
        assertTrue(pomText.contains("<groupId>dev.impasto.app</groupId>"))
        assertTrue(pomText.contains("<artifactId>my-sample-app</artifactId>"))
        assertTrue(pomText.contains("<version>1.2.3</version>"))
        assertTrue(pomText.contains("<packaging>aar</packaging>"))
        assertTrue(pomText.contains("<groupId>dev.impasto.plugin</groupId>"))
        assertTrue(pomText.contains("<artifactId>impasto-clipboard</artifactId>"))
        assertTrue(pomText.contains("<type>aar</type>"))
        assertTrue(pomText.contains("<groupId>androidx.activity</groupId>"))
        assertTrue(pomText.contains("<artifactId>activity</artifactId>"))
        assertTrue(pomText.contains("<version>1.10.1</version>"))
        assertTrue(pomText.contains("<scope>runtime</scope>"))

        val pluginBase = repoDir.resolve("dev/impasto/plugin/impasto-clipboard/1.2.3")
        val publishedPluginAar = pluginBase.resolve("impasto-clipboard-1.2.3.aar")
        val publishedPluginPom = pluginBase.resolve("impasto-clipboard-1.2.3.pom")
        val publishedPluginSha = pluginBase.resolve("impasto-clipboard-1.2.3.aar.sha256")
        assertTrue(publishedPluginAar.isFile)
        assertTrue(publishedPluginPom.isFile)
        assertTrue(publishedPluginSha.isFile)
        assertEquals(
            ImpastoMavenPublisher.sha256Hex(pluginAarBytes),
            publishedPluginSha.readText().trim(),
        )
    }

    @Test
    fun rejectsMalformedDependencyCoordinateAndEscapesXml() {
        assertThrows(GradleException::class.java) {
            ImpastoMavenPublisher.parseCoordinate("not-a-coord")
        }
        val pom = ImpastoMavenPublisher.renderPom(
            groupId = "dev.impasto.app",
            artifactId = "a&b",
            version = "1.0.0",
            dependencies = emptyList(),
        )
        assertTrue(pom.contains("<artifactId>a&amp;b</artifactId>"))
    }
}
