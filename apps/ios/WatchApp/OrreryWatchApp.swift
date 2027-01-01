// The Watch app's shell (#2480), embedded in Orrery Companion. View only: it shows what the iPhone
// sends (OrreryWatch) and holds no credential. The simulator tests open a synthetic board with
// `-orrery-watch waiting|clear|unpaired|expired|unreachable|locked`.

import OrreryWatch
import SwiftUI

@main
struct OrreryWatchApp: App {
    @State private var model = WatchLinkModel(fixture: WatchFixture.named(in: ProcessInfo.processInfo.arguments))

    var body: some Scene {
        WindowGroup {
            WatchRootView(model: model)
        }
    }
}
