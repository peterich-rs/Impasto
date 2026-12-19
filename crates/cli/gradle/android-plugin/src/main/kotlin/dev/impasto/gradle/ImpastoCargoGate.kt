package dev.impasto.gradle

import org.gradle.api.services.BuildService
import org.gradle.api.services.BuildServiceParameters

/**
 * Shared build service serializing `impasto assemble` executions that share a Cargo target dir.
 */
abstract class ImpastoCargoGate : BuildService<BuildServiceParameters.None>
