plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("dev.impasto.android")
}

impasto {
    source.set(rootProject.layout.projectDirectory.dir(".."))
}

android {
    namespace = "dev.impasto.gallery"

    defaultConfig {
        applicationId = "dev.impasto.gallery"
    }

    buildTypes {
        release {
            // Configure your own signingConfig for release builds, or set
            // IMPASTO_ANDROID_KEYSTORE* environment variables in CI.
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
        }
    }
}
