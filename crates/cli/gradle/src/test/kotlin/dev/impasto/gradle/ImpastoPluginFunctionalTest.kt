package dev.impasto.gradle

import org.gradle.testkit.runner.GradleRunner
import org.gradle.testkit.runner.TaskOutcome
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.io.TempDir
import java.io.File
import java.nio.file.Path

class ImpastoPluginFunctionalTest {
    private val repoRoot: File by lazy {
        File(System.getProperty("impasto.repoRoot")).canonicalFile
    }

    private fun writeBasicApp(
        appRoot: File,
        withReleasePlan: Boolean = false,
        duplicateSettingsModule: Boolean = false,
    ) {
        appRoot.resolve("src").mkdirs()
        appRoot.resolve("src/main.tsx").writeText("export default () => null;\n")
        appRoot.resolve("app.toml").writeText(
            """
            name = "test-app"
            version = "0.1.0"
            targets = ["android"]
            """.trimIndent(),
        )

        val pluginDir = appRoot.resolve("fake-plugin/android").apply { mkdirs() }
        pluginDir.resolve("build.gradle.kts").writeText(
            """
            plugins { id("com.android.library") }
            android {
                namespace = "dev.impasto.fake"
                compileSdk = 35
                defaultConfig { minSdk = 26 }
            }
            """.trimIndent(),
        )
        pluginDir.resolve("src/main").mkdirs()
        pluginDir.resolve("src/main/AndroidManifest.xml").writeText("<manifest />\n")

        val debugPlanId = "android-debug-11111111"
        val debugPlanDir = appRoot.resolve(".impasto/plans/$debugPlanId")
        debugPlanDir.resolve("android/kotlin").mkdirs()
        debugPlanDir.resolve("plan.json").writeText("{}")
        debugPlanDir.resolve("android-view.json").writeText(
            """
            {
              "schemaVersion": 1,
              "planId": "$debugPlanId",
              "configDigest": "1111111111111111",
              "sdkFingerprint": "test-sdk-fp",
              "flavor": null,
              "scriptMode": "debug",
              "modules": [
                {
                  "packageId": "@test/fake",
                  "name": "fake",
                  "path": "${pluginDir.invariantSeparatorsPath}",
                  "gradleModule": "impasto_fake",
                  "package": "dev.impasto.fake",
                  "pluginClass": null,
                  "generated": false
                }
              ],
              "permissions": [],
              "permissionsModule": null,
              "brandingModule": null,
              "registrationOrder": ["@test/fake"]
            }
            """.trimIndent(),
        )

        val viewsDir = appRoot.resolve(".impasto/views/android/default").apply { mkdirs() }
        viewsDir.resolve("debug.json").writeText(
            """
            {
              "planId": "$debugPlanId",
              "path": "${debugPlanDir.invariantSeparatorsPath}",
              "planDigest": "1111111111111111"
            }
            """.trimIndent(),
        )

        if (withReleasePlan) {
            val releasePlanId = "android-release-22222222"
            val releasePlanDir = appRoot.resolve(".impasto/plans/$releasePlanId")
            releasePlanDir.resolve("android/kotlin").mkdirs()
            releasePlanDir.resolve("plan.json").writeText("{}")
            releasePlanDir.resolve("android-view.json").writeText(
                """
                {
                  "schemaVersion": 1,
                  "planId": "$releasePlanId",
                  "configDigest": "2222222222222222",
                  "sdkFingerprint": "test-sdk-fp",
                  "flavor": null,
                  "scriptMode": "release",
                  "modules": [],
                  "permissions": [],
                  "permissionsModule": null,
                  "brandingModule": null,
                  "registrationOrder": []
                }
                """.trimIndent(),
            )
            viewsDir.resolve("release.json").writeText(
                """
                {
                  "planId": "$releasePlanId",
                  "path": "${releasePlanDir.invariantSeparatorsPath}",
                  "planDigest": "2222222222222222"
                }
                """.trimIndent(),
            )
        }

        val modulesJson = if (duplicateSettingsModule) {
            """
            [
              { "packageId": "@test/fake", "name": "fake", "path": "${pluginDir.invariantSeparatorsPath}", "gradleModule": "impasto_fake", "generated": false },
              { "packageId": "@test/fake2", "name": "fake", "path": "${pluginDir.invariantSeparatorsPath}", "gradleModule": "impasto_fake", "generated": false }
            ]
            """.trimIndent()
        } else {
            """
            [
              { "packageId": "@test/fake", "name": "fake", "path": "${pluginDir.invariantSeparatorsPath}", "gradleModule": "impasto_fake", "generated": false }
            ]
            """.trimIndent()
        }

        appRoot.resolve(".impasto/views/android/settings-modules.json").writeText(
            """
            {
              "schemaVersion": 1,
              "planId": "$debugPlanId",
              "sdkFingerprint": "test-sdk-fp",
              "modules": $modulesJson
            }
            """.trimIndent(),
        )

        val androidDir = appRoot.resolve("android").apply { mkdirs() }
        val androidSdk = System.getenv("ANDROID_HOME") ?: System.getenv("ANDROID_SDK_ROOT") ?: "/Users/zhangfan/Library/Android/sdk"
        androidDir.resolve("local.properties").writeText(
            "sdk.dir=$androidSdk\nimpasto.sdk=${repoRoot.invariantSeparatorsPath}\nimpasto.cli=impasto\n",
        )
        androidDir.resolve("settings.gradle.kts").writeText(
            """
            pluginManagement {
                includeBuild("${repoRoot.resolve("crates/cli/gradle").invariantSeparatorsPath}")
                repositories {
                    google()
                    mavenCentral()
                    gradlePluginPortal()
                }
            }
            plugins {
                id("dev.impasto.plugin-loader")
            }
            dependencyResolutionManagement {
                repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
                repositories {
                    google()
                    mavenCentral()
                }
            }
            rootProject.name = "TestRunner"
            include(":app")
            """.trimIndent(),
        )
        androidDir.resolve("build.gradle.kts").writeText(
            """
            plugins {
                id("com.android.application") version "8.7.3" apply false
                id("com.android.library") version "8.7.3" apply false
                id("org.jetbrains.kotlin.android") version "2.1.21" apply false
            }
            """.trimIndent(),
        )
        androidDir.resolve("gradle.properties").writeText(
            "android.useAndroidX=true\norg.gradle.jvmargs=-Xmx2g\n",
        )
        val appDir = androidDir.resolve("app").apply { mkdirs() }
        appDir.resolve("build.gradle.kts").writeText(
            """
            plugins {
                id("com.android.application")
                id("org.jetbrains.kotlin.android")
                id("dev.impasto.android")
            }
            android {
                namespace = "dev.impasto.testapp"
                defaultConfig {
                    applicationId = "dev.impasto.testapp"
                }
            }
            """.trimIndent(),
        )
        appDir.resolve("src/main").mkdirs()
        appDir.resolve("src/main/AndroidManifest.xml").writeText(
            """
            <manifest xmlns:android="http://schemas.android.com/apk/res/android">
                <application android:label="${'$'}{impastoAppLabel}" />
            </manifest>
            """.trimIndent(),
        )
    }

    @Test
    fun unpreparedReleaseDoesNotBlockDebugConfigurationAndFailsAtExecution(@TempDir tempDir: Path) {
        val appRoot = tempDir.toFile()
        writeBasicApp(appRoot, withReleasePlan = false)

        val configResult = GradleRunner.create()
            .withProjectDir(appRoot.resolve("android"))
            .withArguments(":app:tasks", "--group=impasto")
            .build()
        assertEquals(TaskOutcome.SUCCESS, configResult.task(":app:tasks")?.outcome)
        assertTrue(configResult.output.contains("impastoAssembleDebug"))
        assertTrue(configResult.output.contains("impastoRequirePlanRelease"))
        assertTrue(configResult.output.contains("impastoPackageAarDebug"))

        val releaseFail = GradleRunner.create()
            .withProjectDir(appRoot.resolve("android"))
            .withArguments(":app:impastoRequirePlanRelease")
            .buildAndFail()
        assertTrue(
            releaseFail.output.contains("impasto sync --release --platform android"),
            "Expected remediation command in output:\n${releaseFail.output}",
        )
    }

    @Test
    fun duplicateSettingsModuleFailsCleanly(@TempDir tempDir: Path) {
        val appRoot = tempDir.toFile()
        writeBasicApp(appRoot, duplicateSettingsModule = true)

        val fail = GradleRunner.create()
            .withProjectDir(appRoot.resolve("android"))
            .withArguments("help")
            .buildAndFail()
        assertTrue(
            fail.output.contains("Duplicate Gradle module ':impasto_fake'"),
            "Unexpected failure output:\n${fail.output}",
        )
    }
}
