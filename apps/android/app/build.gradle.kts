import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.kotlin.compose)
}

// The one copy of the canonical contract fixtures, read from the repository (see wire/build.gradle.kts).
val sharedFixtures = rootDir.resolve("../../packages/protocol/fixtures/mobile-v1").canonicalFile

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
    // The pairing screen's own QR scanner: CameraX for the preview and frames, ML Kit's bundled
    // barcode model (QR only) to decode them on the phone.
    implementation(libs.camera.core)
    implementation(libs.camera.camera2)
    implementation(libs.camera.lifecycle)
    implementation(libs.camera.view)
    implementation(libs.mlkit.barcode.scanning)
    debugImplementation(libs.compose.ui.tooling)

    testImplementation(libs.junit)
    testImplementation(libs.kotlin.test.junit)
}
