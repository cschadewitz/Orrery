// The app shell's unit tests, hosted in the app on a simulator: the fixtures project.yml copies
// into the bundle decode through the strict decoder, and every launch argument opens a screen.
// OrreryKit's own tests (swift test, on Linux in ios-kit.yml) cover the models in depth.

import OrreryUI
import XCTest

@testable import OrreryCompanion

final class FixtureBundleTests: XCTestCase {
    func testTheBundledFixturesDecode() throws {
        let source = try XCTUnwrap(FixtureBundle.source())
        XCTAssertEqual(source.runs.data.items.count, 8)
        XCTAssertTrue(source.snapshot().isSynthetic)
    }

    func testEveryConnectionFixtureMakesASnapshot() throws {
        let source = try XCTUnwrap(FixtureBundle.source())
        for connection in FixtureConnection.allCases {
            let snapshot = source.snapshot(connection)
            switch connection {
            case .connected: XCTAssertEqual(snapshot.availability, .content(nil))
            case .revoked: XCTAssertEqual(snapshot.availability, .blocked(.revoked))
            case .offlineEmpty: XCTAssertEqual(snapshot.availability, .blocked(.offlineEmpty))
            case .offline, .reconnecting, .unavailable:
                guard case .content(let notice) = snapshot.availability else {
                    return XCTFail("\(connection.rawValue) keeps the prior snapshot")
                }
                XCTAssertNotNil(notice, connection.rawValue)
            }
        }
    }

    func testEveryScreenHasADestination() throws {
        let snapshot = try XCTUnwrap(FixtureBundle.source()).snapshot()
        for screen in FixtureScreen.allCases {
            let destination = LaunchOptions(screen: screen).destination(in: snapshot)
            switch screen {
            case .attention, .runs, .connection: XCTAssertTrue(destination.path.isEmpty)
            case .approval, .runDetail, .artifact: XCTAssertFalse(destination.path.isEmpty, screen.rawValue)
            }
        }
    }

    /// commands.json is bundled and plays the command flow (#476).
    @MainActor
    func testTheBundledCommandFixturesDecode() throws {
        let controller = try XCTUnwrap(FixtureBundle.commands(LaunchOptions(arguments: ["-orrery-commands", "on"])))
        XCTAssertTrue(controller.synthetic)
    }

    /// files.json is bundled and names a run's files (#2548), only when a launch asks for it.
    @MainActor
    func testTheBundledFileFixturesDecode() throws {
        let source = try XCTUnwrap(FixtureBundle.source())
        XCTAssertNil(FixtureBundle.files(LaunchOptions(arguments: [])))
        let options = LaunchOptions(arguments: ["-orrery-files", "on"])
        XCTAssertNotNil(FixtureBundle.files(options))
        XCTAssertEqual(FileRights.of(FixtureBundle.snapshot(source, options).session?.data), .contents)
    }

    /// phone-gates.json is bundled: `-orrery-phone-gate` leads Attention with a phone gate
    /// (protocol 2.172).
    func testThePhoneGateFixturesDecode() throws {
        let options = LaunchOptions(arguments: ["-orrery-screen", "approval", "-orrery-commands", "on", "-orrery-phone-gate"])
        let source = try XCTUnwrap(FixtureBundle.source(options))
        guard case .known(let item)? = source.attention.data.items.first else { return XCTFail("a known item leads") }
        XCTAssertEqual(item.phoneGate?.question, "Let synthetic-release continue past deploy?")
        guard case .phoneGate = AnswerOffer.of(.known(item)) else { return XCTFail("the phone gate is offered") }
    }
}
