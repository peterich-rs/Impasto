pluginManagement {
    val localProperties = java.util.Properties()
    val localFile = settingsDir.resolve("local.properties")
    if (localFile.isFile) {
        localFile.reader(Charsets.UTF_8).use { localProperties.load(it) }
    }
    val sdkRoot = providers.gradleProperty("impastoSdk").orNull?.takeIf(String::isNotBlank)
        ?: localProperties.getProperty("impasto.sdk")?.takeIf(String::isNotBlank)
        ?: System.getenv("IMPASTO_SDK")?.takeIf(String::isNotBlank)
        ?: error("Missing Impasto SDK location. Run `impasto sync --platform android` first.")
    includeBuild(settingsDir.resolve(sdkRoot).resolve("crates/cli/gradle").path)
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

rootProject.name = "Runner"
include(":app")
