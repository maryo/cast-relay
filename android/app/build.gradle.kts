import java.util.Properties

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
        versionCode = 2
        versionName = "0.2.0"
        ndk { abiFilters += "arm64-v8a" }
    }
    // Cast Relay's own key (build/build.sh keeps it in a Docker volume,
    // /root/.android/release.properties): debug builds signed alike, each
    // installed over the other
    val key = Properties().apply {
        val f = file("/root/.android/release.properties")
        if (f.exists()) f.inputStream().use { load(it) }
    }
    signingConfigs {
        if (key.isNotEmpty()) create("castRelay") {
            storeFile = file(key.getProperty("storeFile"))
            storePassword = key.getProperty("password")
            keyAlias = key.getProperty("alias")
            keyPassword = key.getProperty("password")
        }
    }
    buildTypes {
        val signing = signingConfigs.findByName("castRelay")
        getByName("release") { signingConfig = signing }
        getByName("debug") { if (signing != null) signingConfig = signing }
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
