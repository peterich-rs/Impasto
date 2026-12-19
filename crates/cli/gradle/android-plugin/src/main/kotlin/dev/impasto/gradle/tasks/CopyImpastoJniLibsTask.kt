package dev.impasto.gradle.tasks

import org.gradle.api.DefaultTask
import org.gradle.api.GradleException
import org.gradle.api.file.DirectoryProperty
import org.gradle.api.tasks.InputDirectory
import org.gradle.api.tasks.OutputDirectory
import org.gradle.api.tasks.PathSensitive
import org.gradle.api.tasks.PathSensitivity
import org.gradle.api.tasks.TaskAction
import java.io.File
import org.gradle.work.DisableCachingByDefault

/**
 * Copies compiled `libimpasto.so` JNI libraries from `ImpastoAssembleTask` into a dedicated
 * generated jniLibs directory wired via `variant.sources.jniLibs?.addGeneratedSourceDirectory`.
 */
@DisableCachingByDefault(because = "Fast local copy of compiled JNI libraries")
abstract class CopyImpastoJniLibsTask : DefaultTask() {
    @get:InputDirectory
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val assembleDir: DirectoryProperty

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @TaskAction
    fun copyJniLibs() {
        val sourceJni = assembleDir.get().asFile.resolve("jniLibs")
        if (!sourceJni.isDirectory) {
            throw GradleException(
                "Missing assembled Impasto jniLibs directory at ${sourceJni.path}",
            )
        }

        val destination = outputDir.get().asFile
        if (destination.exists()) {
            destination.deleteRecursively()
        }
        destination.mkdirs()

        var copiedCount = 0
        sourceJni.walkTopDown().forEach { entry ->
            val relative = entry.relativeTo(sourceJni)
            if (relative.path.isEmpty()) return@forEach
            val target = destination.resolve(relative.path)
            if (entry.isDirectory) {
                target.mkdirs()
            } else if (entry.name.endsWith(".so")) {
                target.parentFile?.mkdirs()
                entry.copyTo(target, overwrite = true)
                copiedCount += 1
            }
        }
        if (copiedCount == 0) {
            throw GradleException(
                "No .so native libraries found under ${sourceJni.path}",
            )
        }
    }
}
