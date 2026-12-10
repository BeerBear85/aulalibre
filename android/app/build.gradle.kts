plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// Signering: AULA_KEYSTORE_* (valgfrit) eller den faste debug-nøgle nedenfor.
val ksFile = System.getenv("AULA_KEYSTORE_FILE")

android {
    namespace = "dk.aulaoverblik.app"
    compileSdk = 35

    defaultConfig {
        applicationId = "dk.aulaoverblik.app"
        minSdk = 28
        targetSdk = 34 // 35 tvinger edge-to-edge; unødvendigt for en sideloadet app
        versionCode = (System.getenv("GITHUB_RUN_NUMBER") ?: "1").toInt()
        versionName = "0.1." + (System.getenv("GITHUB_RUN_NUMBER") ?: "0")
        ndk { abiFilters += listOf("arm64-v8a") }
    }

    signingConfigs {
        // Fast debug-nøgle i repoet, så hver ny APK kan installeres oven på
        // den forrige. Det er IKKE en hemmelighed; vil du have en privat nøgle,
        // så sæt AULA_KEYSTORE_*-variablerne.
        getByName("debug") {
            storeFile = file("debug.keystore")
            storePassword = "android"
            keyAlias = "androiddebugkey"
            keyPassword = "android"
        }
        if (ksFile != null) {
            create("fast") {
                storeFile = file(ksFile)
                storePassword = System.getenv("AULA_KEYSTORE_PASSWORD")
                keyAlias = System.getenv("AULA_KEY_ALIAS") ?: "aula"
                keyPassword = System.getenv("AULA_KEYSTORE_PASSWORD")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = if (ksFile != null) signingConfigs.getByName("fast")
                            else signingConfigs.getByName("debug")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
}

dependencies {
    implementation("androidx.core:core-ktx:1.13.1")
    implementation("androidx.swiperefreshlayout:swiperefreshlayout:1.1.0")
}
