import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    alias(libs.plugins.kotlin.jvm)
}

group = "com.schadewitz.orrery.companion"
version = "0.0.0"

java {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
}

kotlin {
    explicitApi()
    compilerOptions {
        jvmTarget = JvmTarget.JVM_17
        allWarningsAsErrors = true
    }
}

dependencies {
    testImplementation(libs.junit)
    testImplementation(libs.kotlin.test.junit)
}

// The conformance tests read the one copy of the shared contract fixtures and the design
// vocabulary and colour tokens straight from the repository. Nothing is copied into this
// directory, so the Android decoder cannot drift from what the iPhone and the daemon are tested
// against.
//
// Which contract: the read-only pilot's preparation draft (#471), the only one on main today.
// The canonical contract is being written into @orrery/protocol with its fixtures under
// packages/protocol/fixtures/mobile-v1 and a JSON-RPC binding (`mobile.*` methods; #472, #1910).
// When that reaches this branch's base, this path and the packet model move to it in one change
// (#1847); this build defines no transport binding of its own in the meantime.
val repositoryRoot = rootDir.resolve("../../..").canonicalFile
val sharedContract = repositoryRoot.resolve("docs/archive/preparation/swiftui-readonly-pilot")
val designSemantics = repositoryRoot.resolve("packages/design/semantics.json")
val designTokens = repositoryRoot.resolve("packages/design/tokens.json")

tasks.test {
    useJUnit()
    inputs.dir(sharedContract.resolve("fixtures")).withPathSensitivity(PathSensitivity.RELATIVE)
    inputs.file(designSemantics).withPathSensitivity(PathSensitivity.RELATIVE)
    inputs.file(designTokens).withPathSensitivity(PathSensitivity.RELATIVE)
    systemProperty("orrery.contract.fixtures", sharedContract.resolve("fixtures").path)
    systemProperty("orrery.design.semantics", designSemantics.path)
    systemProperty("orrery.design.tokens", designTokens.path)
    testLogging {
        events("failed")
        showStandardStreams = false
    }
}
