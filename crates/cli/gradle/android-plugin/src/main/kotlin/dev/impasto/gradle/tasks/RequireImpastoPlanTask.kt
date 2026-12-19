package dev.impasto.gradle.tasks

import org.gradle.api.DefaultTask
import org.gradle.api.GradleException
import org.gradle.api.provider.Property
import org.gradle.api.tasks.Input
import org.gradle.api.tasks.TaskAction
import org.gradle.work.DisableCachingByDefault

/**
 * Execution-time guard registered for variants whose Impasto `ConfigurationPlan` is missing
 * or incomplete, keeping unrelated variants (e.g., Debug while Release is unprepared) buildable.
 */
@DisableCachingByDefault(because = "Always fails at execution time to prompt plan preparation")
abstract class RequireImpastoPlanTask : DefaultTask() {
    @get:Input
    abstract val variantName: Property<String>

    @get:Input
    abstract val reason: Property<String>

    @get:Input
    abstract val prepareCommand: Property<String>

    @TaskAction
    fun failWithRemediation() {
        throw GradleException(
            "Impasto plan for Android variant '${variantName.get()}' is not prepared: " +
                "${reason.get()}. Run `${prepareCommand.get()}` before building this variant.",
        )
    }
}
