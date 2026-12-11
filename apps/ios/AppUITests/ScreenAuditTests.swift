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

    // One test per screen and text size, so the result bundle names each pair that ran.
    // ios-app.yml reads the bundle and fails if any of these is missing or did not pass.
    func testAttentionStandard() throws { try checkScreen("attention", at: .standard) }
    func testAttentionLargest() throws { try checkScreen("attention", at: .largest) }
    func testApprovalSummaryStandard() throws { try checkScreen("approval", at: .standard) }
    func testApprovalSummaryLargest() throws { try checkScreen("approval", at: .largest) }
    func testRunsStandard() throws { try checkScreen("runs", at: .standard) }
    func testRunsLargest() throws { try checkScreen("runs", at: .largest) }
    func testRunDetailStandard() throws { try checkScreen("run-detail", at: .standard) }
    func testRunDetailLargest() throws { try checkScreen("run-detail", at: .largest) }
    func testSafeArtifactStandard() throws { try checkScreen("artifact", at: .standard) }
    func testSafeArtifactLargest() throws { try checkScreen("artifact", at: .largest) }
    func testConnectionStandard() throws { try checkScreen("connection", at: .standard) }
    func testConnectionLargest() throws { try checkScreen("connection", at: .largest) }

    /// Every connection fixture on Attention: the freshness notices and the blocked states.
    func testConnectionStatesOnAttention() throws {
        for connection in Self.connections {
            let app = launch(screen: "attention", connection: connection, size: .standard)
            let shown = app.descendants(matching: .any)
                .matching(NSPredicate(format: "identifier IN %@", ["screen.attention", "blocked-state"]))
                .firstMatch
            XCTAssertTrue(shown.waitForExistence(timeout: 15), "attention with \(connection) did not appear")
            try audit(app, named: "attention-\(connection)-standard")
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

    private func checkScreen(_ screen: String, at size: TextSize) throws {
        let app = launch(screen: screen, connection: "connected", size: size)
        XCTAssertTrue(
            app.descendants(matching: .any)["screen.\(screen)"].waitForExistence(timeout: 15),
            "\(screen) did not appear at \(size.rawValue) size")
        try audit(app, named: "\(screen)-\(size.rawValue)")
        app.terminate()
    }

    /// Runs Xcode's accessibility audit, then keeps the screenshot as `audit-<name>` when it found
    /// no issue, so the attachment exists only for an audit that ran and passed;
    /// ios-app.yml counts these attachments as the evidence that each audit ran.
    private func audit(_ app: XCUIApplication, named name: String) throws {
        // Every issue is recorded, not only the first: a recorded failure would otherwise stop
        // the test at once. The test still fails on any of them.
        continueAfterFailure = true
        defer { continueAfterFailure = false }
        var issues = 0
        try XCTContext.runActivity(named: "Accessibility audit: \(name)") { _ in
            try app.performAccessibilityAudit { issue in
                issues += 1
                // Name every issue in the log before it fails the test, so one run shows all of
                // a screen's findings. Nothing is ignored: false keeps it.
                XCTContext.runActivity(named: "Audit issue: \(Self.describe(issue))") { _ in }
                return false
            }
        }
        // Kept only for an audit that found nothing: ios-app.yml counts these as passing audits.
        guard issues == 0 else { return }
        // No dots in the name: Xcode reads what follows one as a file extension.
        keepScreenshot(of: app, named: "audit-\(name)")
    }

    /// One line per issue: what failed and, when the audit can name it, the element's type,
    /// identifier, label and frame.
    private static func describe(_ issue: XCUIAccessibilityAuditIssue) -> String {
        var line = issue.compactDescription
        if let element = issue.element, element.exists {
            line += " | type \(element.elementType.rawValue)"
            line += " id '\(element.identifier)' label '\(element.label)' frame \(element.frame)"
        } else {
            line += " | element not resolvable"
        }
        return line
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
