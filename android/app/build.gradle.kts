plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

android {
    namespace = "com.castrelay"
    compileSdk {
        version = release(37) { minorApiLevel = 2 }
    }
    defaultConfig {
        applicationId = "com.castrelay"
        minSdk = 26
        targetSdk = 37
        versionCode = 1
        versionName = "0.1.0"
        ndk { abiFilters += "arm64-v8a" }
    }
    buildFeatures { compose = true }
    // the core runs as a program: its file must be on disk
    packaging {
        jniLibs {
            useLegacyPackaging = true
            // FFmpegKit's and youtubedl-android's alike
            pickFirsts += "**/libc++_shared.so"
        }
    }
}

dependencies {
    val compose = platform("androidx.compose:compose-bom:2026.12.00")
    implementation(compose)
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-core")
    implementation("androidx.activity:activity-compose:1.13.1")
    implementation("androidx.core:core-ktx:1.20.0")
    // yt-dlp with its Python, for Android
    implementation("io.github.junkfood02.youtubedl-android:library:0.18.1")
    // FFmpeg (9.1, GPL: x264, x265, MediaCodec) inside the app
    implementation("com.antonkarpenko:ffmpeg-kit-full-gpl:3.0.0")
}
