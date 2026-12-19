package dev.impasto.gradle

import dev.impasto.gradle.model.AndroidPlanView
import dev.impasto.gradle.model.ArtifactReceipt
import dev.impasto.gradle.model.CONTRACT_SCHEMA_VERSION
import dev.impasto.gradle.model.CompatManifest
import dev.impasto.gradle.model.DarwinPlanView
import dev.impasto.gradle.model.FrameworkOutputs
import dev.impasto.gradle.model.ImpastoJson
import dev.impasto.gradle.model.LocalBinding
import dev.impasto.gradle.model.PlanContractLoader
import dev.impasto.gradle.model.ScriptMode
import dev.impasto.gradle.model.TargetPlatform
import dev.impasto.gradle.model.VariantPlanState
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertInstanceOf
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.io.TempDir
import java.io.File
import java.nio.file.Path

class PlanContractTest {
    private fun repoRoot(): File {
        val prop = System.getProperty("impasto.repoRoot")
        return if (!prop.isNullOrBlank()) File(prop) else File("../../..").canonicalFile
    }

    private fun fixture(name: String): String =
        repoRoot().resolve("crates/cli/tests/fixtures/toolchain/$name").readText(Charsets.UTF_8)

    @Test
    fun deserializesAllGoldenToolchainFixtures() {
        val android = ImpastoJson.decodeFromString(
            AndroidPlanView.serializer(),
            fixture("android-plan-v1.json"),
        )
        assertEquals(CONTRACT_SCHEMA_VERSION, android.schemaVersion)
        assertEquals("plan-android-0123456789abcdef", android.planId)
        assertEquals("prod", android.flavor)
        assertEquals(ScriptMode.RELEASE, android.scriptMode)
        assertEquals(1, android.modules.size)
        assertEquals("impasto_camera", android.modules.single().gradleModule)
        assertEquals("dev.impasto.camera", android.modules.single().packageName)
        assertEquals(setOf("android.permission.CAMERA"), android.permissions)
        assertTrue(android.permissionsModule?.generated == true)

        val darwin = ImpastoJson.decodeFromString(
            DarwinPlanView.serializer(),
            fixture("darwin-plan-v1.json"),
        )
        assertEquals(CONTRACT_SCHEMA_VERSION, darwin.schemaVersion)
        assertEquals(TargetPlatform.IOS, darwin.target)
        assertEquals(ScriptMode.DEBUG, darwin.scriptMode)
        assertEquals(setOf("NSCameraUsageDescription"), darwin.usageDescriptionKeys)

        val binding = ImpastoJson.decodeFromString(
            LocalBinding.serializer(),
            fixture("local-binding-v1.json"),
        )
        assertEquals(CONTRACT_SCHEMA_VERSION, binding.schemaVersion)
        assertEquals(TargetPlatform.ANDROID, binding.target)
        assertEquals("/opt/impasto/sdk", binding.sdkRoot)

        val outputs = ImpastoJson.decodeFromString(
            FrameworkOutputs.serializer(),
            fixture("framework-outputs-v1.json"),
        )
        assertEquals(CONTRACT_SCHEMA_VERSION, outputs.schemaVersion)
        assertEquals(ScriptMode.RELEASE, outputs.scriptMode)
        assertEquals(1, outputs.nativeLibs.size)
        assertEquals(2, outputs.files.size)

        val receipt = ImpastoJson.decodeFromString(
            ArtifactReceipt.serializer(),
            fixture("artifact-receipt-v1.json"),
        )
        assertEquals(CONTRACT_SCHEMA_VERSION, receipt.schemaVersion)
        assertEquals("android", receipt.artifact.platform)
        assertEquals("apk", receipt.artifact.kind)
        assertEquals(ScriptMode.RELEASE, receipt.scriptMode)
        assertFalse(receipt.signed)
        assertEquals(1, receipt.outputs.size)

        val compat = PlanContractLoader.loadCompatManifest(repoRoot())
        assertEquals(CONTRACT_SCHEMA_VERSION, compat.schemaVersion)
        assertEquals(17, compat.java.min)
        assertEquals("8.11.1", compat.gradle.min)
        assertEquals(26, compat.android.minSdk)
    }

    @Test
    fun tryLoadVariantPlanReturnsReadyAndUnpreparedWithoutThrowing(@TempDir tempDir: Path) {
        val appRoot = tempDir.toFile()
        val planId = "android-debug-01234567"
        val planDir = appRoot.resolve(".impasto/plans/$planId")
        val kotlinDir = planDir.resolve("android/kotlin")
        kotlinDir.mkdirs()
        planDir.resolve("plan.json").writeText("{}")
        planDir.resolve("android-view.json").writeText(
            """
            {
              "schemaVersion": 1,
              "planId": "$planId",
              "configDigest": "0123456789abcdef",
              "sdkFingerprint": "sdk-fp",
              "flavor": null,
              "scriptMode": "debug",
              "modules": [],
              "permissions": [],
              "permissionsModule": null,
              "brandingModule": null,
              "registrationOrder": []
            }
            """.trimIndent(),
        )
        val viewDir = appRoot.resolve(".impasto/views/android/default")
        viewDir.mkdirs()
        viewDir.resolve("debug.json").writeText(
            """
            {
              "planId": "$planId",
              "path": "${planDir.invariantSeparatorsPath}",
              "planDigest": "0123456789abcdef"
            }
            """.trimIndent(),
        )

        val debugState = PlanContractLoader.tryLoadVariantPlan(
            appRoot = appRoot,
            variantName = "debug",
            mode = "debug",
            flavor = null,
        )
        val ready = assertInstanceOf(VariantPlanState.Ready::class.java, debugState)
        assertEquals(planId, ready.view.planId)
        assertEquals(kotlinDir.canonicalPath, ready.generatedKotlinDir.canonicalPath)

        val releaseState = PlanContractLoader.tryLoadVariantPlan(
            appRoot = appRoot,
            variantName = "release",
            mode = "release",
            flavor = null,
        )
        val unprepared = assertInstanceOf(VariantPlanState.Unprepared::class.java, releaseState)
        assertEquals("impasto sync --release --platform android", unprepared.prepareCommand)

        val flavoredRelease = PlanContractLoader.tryLoadVariantPlan(
            appRoot = appRoot,
            variantName = "prodRelease",
            mode = "release",
            flavor = "prod",
        )
        val unpreparedFlavored = assertInstanceOf(VariantPlanState.Unprepared::class.java, flavoredRelease)
        assertEquals("impasto sync --release --platform android --flavor prod", unpreparedFlavored.prepareCommand)
    }

    @Test
    fun loadSettingsManifestRejectsDuplicatesAndMissingDirs(@TempDir tempDir: Path) {
        val appRoot = tempDir.toFile()
        val moduleDir = appRoot.resolve("plugins/cam/android").apply { mkdirs() }
        val viewsDir = appRoot.resolve(".impasto/views/android").apply { mkdirs() }
        val manifestFile = viewsDir.resolve("settings-modules.json")

        manifestFile.writeText(
            """
            {
              "schemaVersion": 1,
              "planId": "p1",
              "sdkFingerprint": "fp-1",
              "modules": [
                { "packageId": "@a/cam", "name": "cam", "path": "${moduleDir.invariantSeparatorsPath}", "gradleModule": "cam", "generated": false },
                { "packageId": "@b/cam", "name": "cam", "path": "${moduleDir.invariantSeparatorsPath}", "gradleModule": "cam", "generated": false }
              ]
            }
            """.trimIndent(),
        )
        assertThrows(IllegalArgumentException::class.java) {
            PlanContractLoader.loadSettingsManifest(appRoot)
        }

        manifestFile.writeText(
            """
            {
              "schemaVersion": 1,
              "planId": "p1",
              "sdkFingerprint": "fp-1",
              "modules": [
                { "packageId": "@a/missing", "name": "missing", "path": "does/not/exist", "gradleModule": "missing", "generated": false }
              ]
            }
            """.trimIndent(),
        )
        assertThrows(IllegalArgumentException::class.java) {
            PlanContractLoader.loadSettingsManifest(appRoot)
        }
    }

    @Test
    fun resolvesSdkAndCliFromLocalProperties(@TempDir tempDir: Path) {
        val androidDir = tempDir.resolve("android").toFile().apply { mkdirs() }
        val fakeSdk = tempDir.resolve("sdk").toFile().apply { mkdirs() }
        androidDir.resolve("local.properties").writeText(
            "sdk.dir=/android/sdk\nimpasto.sdk=${fakeSdk.invariantSeparatorsPath}\nimpasto.cli=/usr/local/bin/impasto\n",
        )
        assertEquals(fakeSdk.canonicalFile, PlanContractLoader.resolveSdkRoot(androidDir))
        assertEquals("/usr/local/bin/impasto", PlanContractLoader.resolveCliExecutable(androidDir))
        assertEquals("override-cli", PlanContractLoader.resolveCliExecutable(androidDir, "override-cli"))
    }
}
