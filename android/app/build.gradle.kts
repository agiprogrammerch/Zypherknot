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
        // Overridable so a release can derive a monotonic versionCode from its
        // tag (-PversionCode=… -PversionName=…). Android refuses upgrades whose
        // versionCode is not strictly greater, so a hardcoded code would let a
        // v1.1.0 build ship with a LOWER code than v1.0.1. The values below are
        // only the local-build defaults.
        versionCode = (project.findProperty("versionCode") as String?)?.toIntOrNull() ?: 2
        versionName = (project.findProperty("versionName") as String?) ?: "1.0.1"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"

        // Compose pulls a lot of methods; on API < 21 this would need the
        // multidex library, but minSdk 24 has native multidex — this flag is
        // only the enable switch for it.
        multiDexEnabled = true
    }

    signingConfigs {
        // A real release key is injected by CI as secrets (see
        // .github/workflows/release.yml and android/README.md). When the
        // keystore is absent the config is not created at all, and
        // buildTypes.release falls back to the debug key — an unsigned APK
        // cannot be installed on a device at all.
        val keystore = System.getenv("ZYPKHERKNOT_KEYSTORE")
        if (!keystore.isNullOrBlank() && file(keystore).exists()) {
            create("release") {
                storeFile = file(keystore)
                storePassword = System.getenv("ZYPKHERKNOT_KEYSTORE_PASSWORD") ?: ""
                keyAlias = System.getenv("ZYPKHERKNOT_KEY_ALIAS") ?: ""
                keyPassword = System.getenv("ZYPKHERKNOT_KEY_PASSWORD") ?: ""
            }
        }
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
            // Signed with the release key when CI provides one (secrets:
            // ZYPKHERKNOT_KEYSTORE*), otherwise with the debug key, so every
            // published APK is installable. The checked-in config still
            // deliberately holds no keystore (see .gitignore).
            signingConfig = signingConfigs.findByName("release")
                ?: signingConfigs.getByName("debug")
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