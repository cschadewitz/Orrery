// Launches the app on each screen with the shared fixtures, at the default text size and at the
// largest accessibility size, runs Xcode's accessibility audit and keeps a screenshot of each as
// an XCTest attachment. ios-app.yml exports the attachments when asked to record references.

import XCTest

@MainActor
final class ScreenAuditTests: XCTestCase {
    /// The screens, by the `-orrery-screen` value that opens each (FixtureScreen in OrreryUI).
    static let screens = ["attention", "approval", "runs", "run-detail", "artifact", "connection"]

    /// The connection fixtures, by the `-orrery-connection` value (FixtureConnection in OrreryUI).
    static let connections = ["connected", "offline", "reconnecting", "offline-empty", "revoked", "unavailable"]

    enum TextSize: String, CaseIterable {
        case standard
        case largest

        var arguments: [String] {
            switch self {
            case .standard: []
            case .largest: ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"]
            }
        }
    }

    func testAttention() throws { try checkScreen("attention") }
    func testApprovalSummary() throws { try checkScreen("approval") }
    func testRuns() throws { try checkScreen("runs") }
    func testRunDetail() throws { try checkScreen("run-detail") }
    func testSafeArtifact() throws { try checkScreen("artifact") }
    func testConnection() throws { try checkScreen("connection") }

    /// Every connection fixture on Attention: the freshness notices and the blocked states.
    func testConnectionStatesOnAttention() throws {
        for connection in Self.connections {
            let app = launch(screen: "attention", connection: connection, size: .standard)
            let shown = app.descendants(matching: .any)
                .matching(NSPredicate(format: "identifier IN %@", ["screen.attention", "blocked-state"]))
                .firstMatch
            XCTAssertTrue(shown.waitForExistence(timeout: 15), "attention with \(connection) did not appear")
            try app.performAccessibilityAudit()
            keepScreenshot(of: app, named: "attention-\(connection)")
            app.terminate()
        }
    }

    /// The view-only notice is on every screen and nothing on any screen offers to act.
    func testNothingOffersToAct() throws {
        for screen in Self.screens {
            let app = launch(screen: screen, connection: "connected", size: .standard)
            XCTAssertTrue(app.descendants(matching: .any)["screen.\(screen)"].waitForExistence(timeout: 15))
            XCTAssertTrue(app.buttons["view-only-notice"].exists, "\(screen) shows the view-only notice")
            for word in ["Approve", "Reject", "Cancel run", "Launch", "Resume"] {
                XCTAssertFalse(app.buttons[word].exists, "\(screen) offers \(word)")
            }
            app.terminate()
        }
    }

    private func checkScreen(_ screen: String) throws {
        for size in TextSize.allCases {
            let app = launch(screen: screen, connection: "connected", size: size)
            XCTAssertTrue(
                app.descendants(matching: .any)["screen.\(screen)"].waitForExistence(timeout: 15),
                "\(screen) did not appear at \(size.rawValue) size")
            try app.performAccessibilityAudit()
            keepScreenshot(of: app, named: "\(screen)-\(size.rawValue)")
            app.terminate()
        }
    }

    private func launch(screen: String, connection: String, size: TextSize) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-orrery-screen", screen, "-orrery-connection", connection] + size.arguments
        app.launch()
        return app
    }

    private func keepScreenshot(of app: XCUIApplication, named name: String) {
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}
