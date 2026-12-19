package dev.impasto.gradle

import dev.impasto.gradle.tasks.ImpastoAssembleTaskHelper
import org.gradle.api.GradleException
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.io.TempDir
import java.nio.file.Path

class ImpastoAssembleTaskHelperTest {
    @Test
    fun buildsDeterministicAssembleCommand() {
        val cmd = ImpastoAssembleTaskHelper.buildCommand(
            ImpastoAssembleTaskHelper.AssembleCommandSpec(
                cliExecutable = "/opt/bin/impasto",
                planJsonPath = "/app/.impasto/plans/p1/plan.json",
                mode = "release",
                scriptMode = "release",
                variantName = "prodRelease",
                flavor = "prod",
                abis = listOf("x86_64", "arm64-v8a"),
                minSdk = 26,
                androidSdkDir = "/android/sdk",
                androidNdkDir = "/android/sdk/ndk/28.2.13676358",
                outputDir = "/out",
                depfilePath = "/out/assemble.d",
                trace = true,
                verbose = true,
            ),
        )
        assertEquals("/opt/bin/impasto", cmd[0])
        assertEquals("assemble", cmd[1])
        assertTrue(cmd.containsAll(listOf("--abis", "arm64-v8a,x86_64")))
        assertTrue(cmd.containsAll(listOf("--flavor", "prod")))
        assertTrue(cmd.containsAll(listOf("--script-mode", "release")))
        assertTrue(cmd.contains("--trace"))
        assertTrue(cmd.contains("--verbose"))
    }

    @Test
    fun validatesOutputContractAndScriptBundle(@TempDir tempDir: Path) {
        val outDir = tempDir.toFile()
        assertThrows(GradleException::class.java) {
            ImpastoAssembleTaskHelper.loadAndValidateOutputs(outDir, "p1")
        }

        val assetsDir = outDir.resolve("assets").apply { mkdirs() }
        assetsDir.resolve("app.bin").writeBytes(byteArrayOf(1, 2, 3))
        outDir.resolve("framework-outputs.json").writeText(
            """
            {
              "schemaVersion": 1,
              "planId": "p1",
              "scriptMode": "release",
              "target": "android",
              "packagedScript": "${assetsDir.resolve("app.bin").invariantSeparatorsPath}",
              "installedContract": "${assetsDir.resolve("plugins-manifest.json").invariantSeparatorsPath}",
              "assetsDir": "${assetsDir.invariantSeparatorsPath}",
              "nativeLibs": [],
              "linkerFlags": [],
              "depfile": null,
              "files": []
            }
            """.trimIndent(),
        )

        val validated = ImpastoAssembleTaskHelper.loadAndValidateOutputs(outDir, "p1")
        assertEquals("p1", validated.planId)

        assertThrows(GradleException::class.java) {
            ImpastoAssembleTaskHelper.loadAndValidateOutputs(outDir, "wrong-plan")
        }
    }
}
