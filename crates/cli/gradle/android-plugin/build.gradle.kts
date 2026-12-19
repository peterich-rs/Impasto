plugins {
    `java-gradle-plugin`
    `kotlin-dsl`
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
    implementation(project(":"))
    implementation("org.jetbrains.kotlinx:kotlinx-serialization-json:1.7.3")
    compileOnly("com.android.tools.build:gradle:8.7.3")

    testImplementation("org.junit.jupiter:junit-jupiter:5.11.4")
    testRuntimeOnly("org.junit.platform:junit-platform-launcher")
    testImplementation("com.android.tools.build:gradle:8.7.3")
}

gradlePlugin {
    plugins {
        create("impastoAndroid") {
            id = "dev.impasto.android"
            implementationClass = "dev.impasto.gradle.ImpastoAndroidPlugin"
        }
    }
}

tasks.validatePlugins {
    enableStricterValidation.set(true)
}

tasks.test {
    useJUnitPlatform()
    systemProperty(
        "impasto.repoRoot",
        projectDir.resolve("../../../..").canonicalPath,
    )
}
