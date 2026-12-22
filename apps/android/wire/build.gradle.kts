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
    // QrDecoder: the pairing scanner's QR decoding. Pure Java, Apache-2.0, no network calls; its
    // QRCodeWriter also draws the test codes.
    implementation(libs.zxing.core)
    testImplementation(libs.junit)
    testImplementation(libs.kotlin.test.junit)
}

// The conformance tests read the one copy of the canonical contract fixtures and the design
// vocabulary and colour tokens straight from the repository. Nothing is copied into this
// directory, so the Android decoder cannot drift from what the iPhone and the daemon are tested
// against.
//
// The contract is @orrery/protocol's mobile read contract v1 (#472): the code is
// packages/protocol/src/mobile.ts, and the fixtures and the rules every consumer matches are in
// packages/protocol/fixtures/mobile-v1.
val repositoryRoot = rootDir.resolve("../../..").canonicalFile
val contractFixtures = repositoryRoot.resolve("packages/protocol/fixtures/mobile-v1")
val designSemantics = repositoryRoot.resolve("packages/design/semantics.json")
val designTokens = repositoryRoot.resolve("packages/design/tokens.json")

// The pairing and renewal bytes the daemon's own TypeScript computed (keys, codes, proof messages,
// endpoints and payloads it accepts or refuses), shared with the iPhone's tests. Test keys only.
val pairingVectors = repositoryRoot.resolve("apps/ios/OrreryKit/Tests/Vectors/pairing-vectors.json")

tasks.test {
    useJUnit()
    inputs.dir(contractFixtures).withPathSensitivity(PathSensitivity.RELATIVE)
    inputs.file(designSemantics).withPathSensitivity(PathSensitivity.RELATIVE)
    inputs.file(designTokens).withPathSensitivity(PathSensitivity.RELATIVE)
    inputs.file(pairingVectors).withPathSensitivity(PathSensitivity.RELATIVE)
    systemProperty("orrery.contract.fixtures", contractFixtures.path)
    systemProperty("orrery.design.semantics", designSemantics.path)
    systemProperty("orrery.design.tokens", designTokens.path)
    systemProperty("orrery.pairing.vectors", pairingVectors.path)
    testLogging {
        events("failed")
        showStandardStreams = false
    }
}
