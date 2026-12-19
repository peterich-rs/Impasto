plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("dev.impasto.android")
}

impasto {
    source.set(rootProject.layout.projectDirectory.dir(".."))
}

android {
    namespace = "dev.impasto.runner"
}
