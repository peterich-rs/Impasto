plugins {
    `java-gradle-plugin`
    `kotlin-dsl`
    kotlin("plugin.serialization") version embeddedKotlinVersion
}

group = "dev.impasto.gradle"
version = "0.1.0"

kotlin {
    jvmToolchain(17)
}

java {
    toolchain {
        languageVersion.set(JavaLanguageVersion.of(17))
    }
}

dependencies {
    implementation("org.jetbrains.kotlinx:kotlinx-serialization-json:1.7.3")

    testImplementation("org.junit.jupiter:junit-jupiter:5.11.4")
    testRuntimeOnly("org.junit.platform:junit-platform-launcher")
    testImplementation(gradleTestKit())
}

gradlePlugin {
    plugins {
        create("impastoPluginLoader") {
            id = "dev.impasto.plugin-loader"
            implementationClass = "dev.impasto.gradle.ImpastoPluginLoaderPlugin"
        }
    }
}

tasks.validatePlugins {
    enableStricterValidation.set(true)
    dependsOn(":android-plugin:validatePlugins")
}

tasks.test {
    useJUnitPlatform()
    dependsOn(":android-plugin:test")
    systemProperty(
        "impasto.repoRoot",
        projectDir.resolve("../../..").canonicalPath,
    )
}
