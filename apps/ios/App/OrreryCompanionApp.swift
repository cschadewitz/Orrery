// The app shell. A thin target: it picks a data source and hands it to OrreryUI.
//
// Live by default: Pairing until a credential is in the Keychain, then the session over the one
// origin pinned at pairing (LiveCompanionView). The shared fixtures, bundled from
// packages/protocol/fixtures/mobile-v1/ by project.yml and labelled "Synthetic preview" on every
// screen, are played instead when a launch argument names a fixture screen or connection, which
// is how the simulator tests open each screen:
//
//     -orrery-screen run-detail -orrery-connection offline

import OrreryPairing
import OrreryTransport
import OrreryUI
import OrreryVault
import SwiftUI
import UIKit

@main
struct OrreryCompanionApp: App {
    private let arguments = ProcessInfo.processInfo.arguments
    private let options = LaunchOptions(arguments: ProcessInfo.processInfo.arguments)

    var body: some Scene {
        WindowGroup {
            root
        }
    }

    private var usesFixtures: Bool {
        arguments.contains("-orrery-screen") || arguments.contains("-orrery-connection") || arguments.contains("-orrery-fixtures")
    }

    @ViewBuilder
    private var root: some View {
        if usesFixtures {
            fixtureRoot
        } else {
            LiveCompanionView(model: LiveApp.model)
        }
    }

    @ViewBuilder
    private var fixtureRoot: some View {
        let options = self.options
        if let source = FixtureBundle.source() {
            let snapshot = source.snapshot(options.connection)
            CompanionRootView(
                snapshot: snapshot,
                initial: options.destination(in: source.snapshot()),
                load: { source.snapshot(options.connection) })
        } else {
            Text("The bundled fixtures could not be read.")
                .padding()
        }
    }
}

@MainActor
enum LiveApp {
    /// One model for the process: the Keychain credential, the Secure Enclave key (a software key
    /// on the simulator), the protected cache file and URLSession with redirects refused.
    static let model: LiveCompanionModel = {
        let cache: any SummaryCacheStore =
            (try? FileSummaryCache.standard()) ?? FileSummaryCache(
                url: FileManager.default.temporaryDirectory.appendingPathComponent("summaries.json"))
        let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0.0.0"
        let dependencies = LiveDependencies(
            vault: KeychainCredentialVault(),
            keys: platformDeviceKeyStore(),
            cache: cache,
            http: URLSessionHTTP(),
            sockets: URLSessionSockets(),
            device: DeviceDescription(name: UIDevice.current.name, appVersion: version))
        return LiveCompanionModel(dependencies: dependencies)
    }()
}

enum FixtureBundle {
    /// The fixtures copied into the app bundle as resources, read through the strict decoder.
    static func source() -> FixtureDataSource? {
        guard let packets = Bundle.main.url(forResource: "packets", withExtension: "json"),
            let local = Bundle.main.url(forResource: "local", withExtension: "json")
        else { return nil }
        return try? FixtureDataSource(packets: Data(contentsOf: packets), local: Data(contentsOf: local))
    }
}
