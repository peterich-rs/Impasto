package dev.impasto.gradle

import dev.impasto.gradle.model.CompatManifest
import org.gradle.api.GradleException
import org.gradle.api.Project

/**
 * Validates Gradle, Java, AGP, Kotlin, and minSdk versions against `compat.json`.
 */
object DependencyVersionChecker {
    fun check(
        project: Project,
        compat: CompatManifest,
        minSdk: Int?,
    ) {
        val gradleVersion = project.gradle.gradleVersion
        val javaMajor = currentJavaMajorVersion()
        val agpVersion = detectAgpVersion(project)
        val kotlinVersion = detectKotlinVersion(project)
        validateAll(
            compat = compat,
            gradleVersion = gradleVersion,
            javaMajor = javaMajor,
            agpVersion = agpVersion,
            kotlinVersion = kotlinVersion,
            minSdk = minSdk,
        )
    }

    fun validateAll(
        compat: CompatManifest,
        gradleVersion: String,
        javaMajor: Int,
        agpVersion: String?,
        kotlinVersion: String?,
        minSdk: Int?,
    ) {
        val errors = mutableListOf<String>()

        if (compareVersions(gradleVersion, compat.gradle.min) < 0) {
            errors.add(
                "Gradle $gradleVersion is older than minimum ${compat.gradle.min} " +
                    "(recommended ${compat.gradle.recommended}).",
            )
        }

        if (javaMajor < compat.java.min) {
            errors.add(
                "Java $javaMajor is older than minimum JDK ${compat.java.min} " +
                    "(recommended JDK ${compat.java.recommended}).",
            )
        }

        if (agpVersion != null) {
            if (compareVersions(agpVersion, compat.agp.min) < 0) {
                errors.add(
                    "Android Gradle Plugin $agpVersion is older than minimum ${compat.agp.min} " +
                        "(recommended ${compat.agp.recommended}).",
                )
            }
            if (compareVersions(agpVersion, compat.agp.maxExclusive) >= 0) {
                errors.add(
                    "Android Gradle Plugin $agpVersion is outside supported range " +
                        "[${compat.agp.min}, ${compat.agp.maxExclusive}).",
                )
            }
        }

        if (kotlinVersion != null && compareVersions(kotlinVersion, compat.kotlin.min) < 0) {
            errors.add(
                "Kotlin Gradle Plugin $kotlinVersion is older than minimum ${compat.kotlin.min} " +
                    "(recommended ${compat.kotlin.recommended}).",
            )
        }

        if (minSdk != null && minSdk < compat.android.minSdk) {
            errors.add(
                "Android minSdk $minSdk is lower than Impasto's minimum ${compat.android.minSdk} " +
                    "(AHardwareBuffer and libvulkan.so require API ${compat.android.minSdk}+).",
            )
        }

        if (errors.isNotEmpty()) {
            throw GradleException(
                "Incompatible Android toolchain for Impasto:\n" +
                    errors.joinToString("\n") { "  - $it" },
            )
        }
    }

    internal fun parseJavaMajorVersion(raw: String): Int {
        val core = raw.substringBefore('-').substringBefore('+')
        val parts = core.split('.')
        val first = parts.firstOrNull()?.toIntOrNull() ?: return 0
        return if (first == 1) parts.getOrNull(1)?.toIntOrNull() ?: first else first
    }

    internal fun compareVersions(lhs: String, rhs: String): Int {
        val a = parseVersionParts(lhs)
        val b = parseVersionParts(rhs)
        val size = maxOf(a.size, b.size)
        for (i in 0 until size) {
            val av = a.getOrElse(i) { 0 }
            val bv = b.getOrElse(i) { 0 }
            if (av != bv) {
                return av.compareTo(bv)
            }
        }
        return 0
    }

    private fun parseVersionParts(raw: String): List<Int> {
        val core = raw.substringBefore('-').substringBefore('+')
        return core.split('.').mapNotNull { it.toIntOrNull() }
    }

    private fun currentJavaMajorVersion(): Int =
        parseJavaMajorVersion(System.getProperty("java.version").orEmpty())

    private fun detectAgpVersion(project: Project): String? {
        return try {
            val versionClass = Class.forName("com.android.Version")
            val field = versionClass.getField("ANDROID_GRADLE_PLUGIN_VERSION")
            field.get(null) as? String
        } catch (_: Throwable) {
            project.plugins.findPlugin("com.android.application")?.let { null }
        }
    }

    private fun detectKotlinVersion(project: Project): String? {
        return try {
            val plugin = project.plugins.findPlugin("org.jetbrains.kotlin.android") ?: return null
            val getter = plugin.javaClass.methods.firstOrNull {
                it.name == "getPluginVersion" && it.parameterCount == 0
            }
            getter?.invoke(plugin) as? String
        } catch (_: Throwable) {
            null
        }
    }
}
