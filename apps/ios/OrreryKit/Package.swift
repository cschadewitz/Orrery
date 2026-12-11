// swift-tools-version: 6.0
// The OrreryKit package: the phone's wire decoder and session reducer for the mobile read
// contract (packages/protocol/src/mobile.ts). Foundation only, so it builds and tests on Linux.
import PackageDescription

let package = Package(
    name: "OrreryKit",
    platforms: [.iOS(.v18), .macOS(.v15)],
    products: [
        .library(name: "OrreryWire", targets: ["OrreryWire"]),
        .library(name: "OrrerySession", targets: ["OrrerySession"]),
    ],
    targets: [
        .target(name: "OrreryWire"),
        .target(name: "OrrerySession", dependencies: ["OrreryWire"]),
        // Test support only: reads packages/protocol/fixtures/mobile-v1/ by relative path.
        .target(name: "OrreryFixtures", dependencies: ["OrreryWire"], path: "Tests/Fixtures"),
        .testTarget(name: "OrreryWireTests", dependencies: ["OrreryWire", "OrreryFixtures"]),
        .testTarget(name: "OrrerySessionTests", dependencies: ["OrrerySession", "OrreryWire", "OrreryFixtures"]),
    ]
)
