// The app shell. A thin target: it picks a data source and hands snapshots to OrreryUI.
//
// Until the transport lands (plan item 8) the only data source is the shared fixtures, bundled
// from packages/protocol/fixtures/mobile-v1/ by project.yml and labelled "Synthetic preview" on
// every screen. Launch arguments choose the screen and the connection fixture, which is how the
// simulator tests open each screen:
//
//     -orrery-screen run-detail -orrery-connection offline

import OrreryUI
import SwiftUI

@main
struct OrreryCompanionApp: App {
    private let options = LaunchOptions(arguments: ProcessInfo.processInfo.arguments)

    var body: some Scene {
        WindowGroup {
            root
        }
    }

    @ViewBuilder
    private var root: some View {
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

enum FixtureBundle {
    /// The fixtures copied into the app bundle as resources, read through the strict decoder.
    static func source() -> FixtureDataSource? {
        guard let packets = Bundle.main.url(forResource: "packets", withExtension: "json"),
            let local = Bundle.main.url(forResource: "local", withExtension: "json")
        else { return nil }
        return try? FixtureDataSource(packets: Data(contentsOf: packets), local: Data(contentsOf: local))
    }
}
