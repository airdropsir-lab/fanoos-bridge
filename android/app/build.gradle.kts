import java.util.Base64

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "com.fanooslabs.bridge"
    compileSdk = 35

    defaultConfig {
        applicationId = "com.fanooslabs.bridge"
        minSdk = 26
        targetSdk = 35
        versionCode = 10
        versionName = "0.8.0"
    }

    // Fixed TEST key (kept in the repo as base64) so every CI build installs over the
    // previous one. Replace with a private key stored as a CI secret before public release.
    val testKeystore = layout.buildDirectory.file("test-signing.p12").get().asFile
    val testKeyB64 = rootProject.file("signing/test.p12.b64")
    if (testKeyB64.exists()) {
        testKeystore.parentFile.mkdirs()
        testKeystore.writeBytes(Base64.getMimeDecoder().decode(testKeyB64.readText()))
    }
    signingConfigs {
        create("test") {
            storeFile = testKeystore
            storeType = "pkcs12"
            storePassword = "fbtest-2026"
            keyAlias = "fanoosbridge"
            keyPassword = "fbtest-2026"
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.getByName("test")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
    buildFeatures {
        viewBinding = true
    }
}

dependencies {
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.appcompat:appcompat:1.7.0")
    implementation("com.google.android.material:material:1.12.0")
    implementation("androidx.lifecycle:lifecycle-runtime-ktx:2.8.7")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")
    implementation("com.squareup.okhttp3:okhttp:4.12.0")
    implementation("com.journeyapps:zxing-android-embedded:4.3.0")
}
