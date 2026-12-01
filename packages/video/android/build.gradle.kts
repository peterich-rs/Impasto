plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
}

kotlin { jvmToolchain(17) }

android {
    namespace = "dev.impasto.plugins.video"
    compileSdk = 35
    defaultConfig {
        minSdk = 24
        consumerProguardFiles("consumer-rules.pro")
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    compileOnly(project(":impasto-host"))
    implementation("androidx.lifecycle:lifecycle-runtime:2.8.7")
    implementation(project(":impasto_media_session"))
    implementation("androidx.media3:media3-exoplayer-hls:1.5.1")
}
