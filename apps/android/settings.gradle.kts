// The Android companion (tracking issue #1844). A Gradle build of its own: outside the pnpm
// workspace and outside every Orrery release artifact.
//
// Two builds: this one is the Android app; `wire/` is a pure-Kotlin build that decodes the
// shared mobile read contract, and pairs, reads and watches over the network (its `client`
// package), and needs no Android SDK. It is included here so the app depends
// on it as an ordinary module, and it still builds and tests alone (`./gradlew -p wire check`).
pluginManagement {
    repositories {
        google {
            content {
                includeGroupByRegex("com\\.android.*")
                includeGroupByRegex("com\\.google.*")
                includeGroupByRegex("androidx.*")
            }
        }
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode = RepositoriesMode.FAIL_ON_PROJECT_REPOS
    repositories {
        google()
        mavenCentral()
    }
}

rootProject.name = "orrery-android"

includeBuild("wire")
include(":app")
