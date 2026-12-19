package dev.impasto.gradle

import dev.impasto.gradle.model.PlanContractLoader
import org.gradle.api.GradleException
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import java.io.File

class DependencyVersionCheckerTest {
    private val compat by lazy {
        val repo = File(System.getProperty("impasto.repoRoot"))
        PlanContractLoader.loadCompatManifest(repo)
    }

    @Test
    fun acceptsRecommendedToolchainVersions() {
        DependencyVersionChecker.validateAll(
            compat = compat,
            gradleVersion = "8.11.1",
            javaMajor = 17,
            agpVersion = "8.7.3",
            kotlinVersion = "2.1.21",
            minSdk = 26,
        )
    }

    @Test
    fun rejectsOutdatedVersionsWithClearErrors() {
        val err = assertThrows(GradleException::class.java) {
            DependencyVersionChecker.validateAll(
                compat = compat,
                gradleVersion = "8.5",
                javaMajor = 11,
                agpVersion = "8.4.0",
                kotlinVersion = "1.9.24",
                minSdk = 24,
            )
        }
        val msg = err.message.orEmpty()
        assertTrue(msg.contains("Gradle 8.5"))
        assertTrue(msg.contains("Java 11"))
        assertTrue(msg.contains("Android Gradle Plugin 8.4.0"))
        assertTrue(msg.contains("Kotlin Gradle Plugin 1.9.24"))
        assertTrue(msg.contains("minSdk 24"))
    }

    @Test
    fun rejectsAgpAtOrAboveMaxExclusive() {
        assertThrows(GradleException::class.java) {
            DependencyVersionChecker.validateAll(
                compat = compat,
                gradleVersion = "8.11.1",
                javaMajor = 17,
                agpVersion = "10.0.0",
                kotlinVersion = "2.1.21",
                minSdk = 26,
            )
        }
    }

    @Test
    fun parsesJavaMajorVersionFormats() {
        assertEquals(8, DependencyVersionChecker.parseJavaMajorVersion("1.8.0_401"))
        assertEquals(17, DependencyVersionChecker.parseJavaMajorVersion("17.0.16"))
        assertEquals(21, DependencyVersionChecker.parseJavaMajorVersion("21+35"))
    }
}
