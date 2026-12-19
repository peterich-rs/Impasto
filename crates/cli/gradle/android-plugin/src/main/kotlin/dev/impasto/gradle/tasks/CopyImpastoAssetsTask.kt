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
 * Transforms `SingleArtifact.ASSETS` by copying upstream merged assets and overlaying
 * the assembled Impasto script bundle and resources.
 */
@DisableCachingByDefault(because = "Fast local copy of merged assets and assembled Impasto outputs")
abstract class CopyImpastoAssetsTask : DefaultTask() {
    @get:InputDirectory
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val mergedAssetsDir: DirectoryProperty

    @get:InputDirectory
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val assembleDir: DirectoryProperty

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @TaskAction
    fun copyAssets() {
        val sourceAssets = assembleDir.get().asFile.resolve("assets")
        if (!sourceAssets.isDirectory) {
            throw GradleException(
                "Missing assembled Impasto assets directory at ${sourceAssets.path}",
            )
        }
        if (!sourceAssets.resolve("app.js").isFile && !sourceAssets.resolve("app.bin").isFile) {
            throw GradleException(
                "Missing Impasto script bundle (app.js or app.bin) in ${sourceAssets.path}",
            )
        }

        val destination = outputDir.get().asFile
        if (destination.exists()) {
            destination.deleteRecursively()
        }
        destination.mkdirs()

        val upstream = mergedAssetsDir.get().asFile
        if (upstream.isDirectory) {
            copyDirectory(upstream, destination)
        }
        copyDirectory(sourceAssets, destination)
    }

    private fun copyDirectory(from: File, to: File) {
        from.walkTopDown().forEach { entry ->
            val relative = entry.relativeTo(from)
            if (relative.path.isEmpty()) return@forEach
            val target = to.resolve(relative.path)
            if (entry.isDirectory) {
                target.mkdirs()
            } else {
                target.parentFile?.mkdirs()
                entry.copyTo(target, overwrite = true)
            }
        }
    }
}
