plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

android {
    namespace = "app.zypherknot"
    compileSdk = 35

    defaultConfig {
        applicationId = "app.zypherknot"
        // Android 7.0 (API 24) is the floor; everything above this number is
        // gated by Build.VERSION checks (verified by lint's NewApi check in CI).
        minSdk = 24
        targetSdk = 35
        versionCode = 2
        versionName = "1.0.1"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"

        // Compose pulls a lot of methods; on API < 21 this would need the
        // multidex library, but minSdk 24 has native multidex — this flag is
        // only the enable switch for it.
        multiDexEnabled = true
    }

    buildTypes {
        release {
            // R8 + resource shrinking: smaller dex, fewer loaded classes, less
            // runtime memory. Keep rules live in proguard-rules.pro.
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
            // Signing is injected via CI secrets when present; the checked-in
            // config deliberately has no keystore (see .gitignore).
            signingConfig = signingConfigs.findByName("release")
        }
        debug {
            applicationIdSuffix = ".debug"
            // Debug stays minified-off for fast iteration; release is the
            // configuration that ships.
        }
    }

    buildFeatures {
        compose = true
        // BuildConfig stays off for release: every field costs dex bytes and we
        // keep protocol constants in Kotlin source instead (see core/Protocol.kt).
        buildConfig = false
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
        // Java 8+ library APIs on API 24 (java.time, streams, Optional).
        // Without this, androidx libraries that call java.* APIs crash on
        // Android 7 with NoSuchMethodError. This is the single most important
        // API 24 compatibility flag.
        isCoreLibraryDesugaringEnabled = true
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    packaging {
        resources.excludes += "/META-INF/{AL2.0,LGPL2.1}"
        // Drop the dependency-metadata blob: smaller APK and less to parse at
        // startup.
        dependenciesInfo {
            includeInApk = false
            includeInBundle = false
        }
    }

    testOptions {
        unitTests.isReturnDefaultValues = true
    }
}

dependencies {
    implementation("androidx.core:core-ktx:1.13.1")
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.lifecycle:lifecycle-service:2.8.7")

    // In-app camera scanner for the host's pairing QR. Bundles zxing's core,
    // needs no Play Services, and works from API 24 up.
    implementation("com.journeyapps:zxing-android-embedded:4.3.0")

    // Java 8+ desugaring runtime (required by isCoreLibraryDesugaringEnabled).
    coreLibraryDesugaring("com.android.tools:desugar_jdk_libs:2.1.5")

    val composeBom = platform("androidx.compose:compose-bom:2024.10.00")
    implementation(composeBom)
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.ui:ui-tooling-preview")
    debugImplementation("androidx.compose.ui:ui-tooling")

    testImplementation("junit:junit:4.13.2")
}