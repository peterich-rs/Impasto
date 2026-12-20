package dev.impasto.gradle

import org.gradle.api.file.DirectoryProperty
import org.gradle.api.provider.MapProperty
import org.gradle.api.provider.SetProperty

/**
 * DSL extension exposed as `impasto { ... }` inside Android application build scripts.
 */
abstract class ImpastoExtension {
    /** Path to the Impasto application root directory containing `app.toml`. */
    abstract val source: DirectoryProperty

    /** Optional mapping from Android product flavor names to Impasto flavor names. */
    abstract val flavorMap: MapProperty<String, String>

    /** Optional mapping from Android buildType names to Impasto plan modes (`debug` or `release`). */
    abstract val buildTypeModeMap: MapProperty<String, String>

    /** Target Android ABIs (`arm64-v8a`, `x86_64`). */
    abstract val abis: SetProperty<String>
}
