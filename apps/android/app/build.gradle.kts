import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.kotlin.compose)
}

// The one copy of the canonical contract fixtures, read from the repository (see wire/build.gradle.kts).
val sharedFixtures = rootDir.resolve("../../packages/protocol/fixtures/mobile-v1").canonicalFile

// Attention alerts over FCM (#1848): the Firebase project's client config, from a Gradle property
// (-P or ~/.gradle/gradle.properties) or the environment, never from a file in the repository and
// never through the google-services plugin. Unset (CI, forks, a debug build without config) leaves
// push off: Firebase is never started and the app reads only in the app. See docs/DEVELOPMENT.md.
fun fcmConfig(name: String): String {
    val value = providers.gradleProperty(name).orElse(providers.environmentVariable(name)).orElse("").get().trim()
    require(value.all { it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' || it in "-_:." }) { "$name has characters a Firebase id never has" }
    return "\"$value\""
}

android {
    namespace = "com.schadewitz.orrery.companion"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.schadewitz.orrery.companion"
        // Proposed floor (Android 12); the supported devices are an owner decision (#1846).
        minSdk = 31
        targetSdk = 36
        versionCode = 1
        versionName = "0.0.0-dev"

        buildConfigField("String", "FCM_PROJECT_ID", fcmConfig("ORRERY_FCM_PROJECT_ID"))
        buildConfigField("String", "FCM_APP_ID", fcmConfig("ORRERY_FCM_APP_ID"))
        buildConfigField("String", "FCM_API_KEY", fcmConfig("ORRERY_FCM_API_KEY"))
        buildConfigField("String", "FCM_SENDER_ID", fcmConfig("ORRERY_FCM_SENDER_ID"))
    }

    buildTypes {
        debug {
            applicationIdSuffix = ".debug"
        }
        release {
            // Release signing, shrinking and distribution are #1845. Until then a release build
            // is unsigned and nothing publishes it.
            isMinifyEnabled = false
        }
    }

    sourceSets {
        // Debug builds carry the synthetic fixtures so the screens have something to show before
        // any daemon answers; every screen labels that data "Synthetic preview". Release builds
        // carry none.
        getByName("debug") {
            assets.srcDir(sharedFixtures)
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures {
        compose = true
        // The FCM config fields above.
        buildConfig = true
    }

    lint {
        abortOnError = true
        checkReleaseBuilds = false
    }

    testOptions {
        unitTests.all {
            it.inputs.dir(sharedFixtures).withPathSensitivity(PathSensitivity.RELATIVE)
            it.systemProperty("orrery.contract.fixtures", sharedFixtures.path)
        }
    }
}

kotlin {
    compilerOptions {
        jvmTarget = JvmTarget.JVM_17
    }
}

dependencies {
    // The included wire build (settings.gradle.kts); Gradle substitutes the project for it.
    implementation("com.schadewitz.orrery.companion:wire:0.0.0")

    implementation(platform(libs.compose.bom))
    implementation(libs.compose.ui)
    implementation(libs.compose.material3)
    implementation(libs.compose.ui.tooling.preview)
    implementation(libs.activity.compose)
    // StateFlow, the repository's one output. Compose already brings it; named here because the
    // state layer uses it directly.
    implementation(libs.kotlinx.coroutines.core)
    // The pairing screen's own QR scanner: CameraX for the preview and frames. The decoding is
    // wire's QrDecoder (ZXing core, on the phone, no network).
    implementation(libs.camera.core)
    implementation(libs.camera.camera2)
    implementation(libs.camera.lifecycle)
    implementation(libs.camera.view)
    // Attention alerts (#1848): NotificationCompat, and Firebase Messaging for the FCM token and
    // data messages. Firebase is started by hand only when its config is present and the phone is
    // paired; the manifest turns off its auto-init and analytics collection.
    implementation(libs.androidx.core)
    implementation(libs.firebase.messaging)
    // firebase-messaging brings in androidx.fragment 1.0.x, which predates the Activity Result API
    // the notification-permission prompt uses (lint: InvalidFragmentVersionForActivityResult).
    // Pin a current fragment so the resolved version is 1.3.0 or newer.
    implementation(libs.androidx.fragment)
    debugImplementation(libs.compose.ui.tooling)

    testImplementation(libs.junit)
    testImplementation(libs.kotlin.test.junit)
}
