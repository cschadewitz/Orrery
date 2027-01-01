// Where the app is: the top-level tab and the stack pushed on it. The simulator tests launch the
// app straight onto a screen with arguments, so routing is parsed here, where Linux tests it.

import Foundation
import OrreryWire

/// The three top-level destinations.
public enum CompanionTab: String, Sendable, Hashable, CaseIterable {
    case attention, runs, connection

    public var title: String {
        switch self {
        case .attention: "Attention"
        case .runs: "Runs"
        case .connection: "Connection"
        }
    }
}

/// A screen pushed onto a tab's navigation stack.
public enum CompanionRoute: Sendable, Hashable {
    /// The approval summary of the attention row at this index.
    case approval(index: Int)
    case run(runId: String)
    case artifact(runId: String, artifactId: String)
    /// A file of a run (#2548), opened from a step or from an approval.
    case file(runId: String, ref: MobileFileRef)
}

/// The screens a launch argument can open, one per screen in screens.md.
public enum FixtureScreen: String, Sendable, CaseIterable {
    case attention
    case approval
    case runs
    case runDetail = "run-detail"
    case artifact
    case connection
}

/// How the app was asked to start: which fixture connection to play and which screen to open.
///
/// `-orrery-screen run-detail -orrery-connection offline` opens the waiting run's detail with
/// the offline fixture; `-orrery-commands on` lets the fixture phone cancel (gate answers stay on the desktop, except a phone gate's). Without arguments the app opens Attention with the connected fixture.
public struct LaunchOptions: Sendable, Hashable {
    public var screen: FixtureScreen
    public var connection: FixtureConnection
    /// `-orrery-commands on|read-only|no-key`: whether the fixture phone may send commands (#476).
    /// Absent, the fixtures are a read-only phone with a confirmation key.
    public var commands: FixtureCommands?
    /// `-orrery-phone-gate`: Attention leads with a phone gate (`phone-gates.json`, protocol
    /// 2.172), and the fixture commands present its Continue and Stop the run.
    public var phoneGate: Bool
    /// `-orrery-files on|names-only`: whether the fixture daemon names files to the phone, and
    /// whether the phone may have their contents (#2548). Absent, it names none.
    public var files: FixtureFiles?

    public init(
        screen: FixtureScreen = .attention, connection: FixtureConnection = .connected, commands: FixtureCommands? = nil,
        phoneGate: Bool = false,
        files: FixtureFiles? = nil
    ) {
        self.screen = screen
        self.connection = connection
        self.commands = commands
        self.phoneGate = phoneGate
        self.files = files
    }

    /// Whether the fixture phone registered a confirmation key at pairing.
    public var hasConfirmationKey: Bool { commands != .noKey }

    public init(arguments: [String]) {
        self.init()
        func value(after flag: String) -> String? {
            guard let index = arguments.firstIndex(of: flag), arguments.index(after: index) < arguments.endIndex else {
                return nil
            }
            return arguments[arguments.index(after: index)]
        }
        if let screen = value(after: "-orrery-screen").flatMap(FixtureScreen.init(rawValue:)) { self.screen = screen }
        if let connection = value(after: "-orrery-connection").flatMap(FixtureConnection.init(rawValue:)) {
            self.connection = connection
        }
        commands = value(after: "-orrery-commands").flatMap(FixtureCommands.init(rawValue:))
        phoneGate = arguments.contains("-orrery-phone-gate")
        files = value(after: "-orrery-files").flatMap(FixtureFiles.init(rawValue:))
    }

    /// The tab and the stack that show `screen` over `snapshot`'s fixtures.
    public func destination(in snapshot: CompanionSnapshot) -> (tab: CompanionTab, path: [CompanionRoute]) {
        // The fixture run with an artifact and a durable gate: the richest detail to draw.
        let run = snapshot.attention?.data.items.first?.runId ?? snapshot.runs?.data.items.first?.runId
        switch screen {
        case .attention: return (.attention, [])
        case .approval: return (.attention, snapshot.attention?.data.items.isEmpty == false ? [.approval(index: 0)] : [])
        case .runs: return (.runs, [])
        case .runDetail: return (.runs, run.map { [.run(runId: $0)] } ?? [])
        case .artifact:
            guard let run, let reference = snapshot.run(run)?.artifacts.first else { return (.runs, []) }
            return (.runs, [.run(runId: run), .artifact(runId: run, artifactId: reference.artifactId)])
        case .connection: return (.connection, [])
        }
    }
}
