package dev.impasto.host

/** Installs a platform plugin on an [ImpastoRuntime] on the main thread. */
fun interface ImpastoAndroidPlugin {
    fun register(runtime: ImpastoRuntime)
}
