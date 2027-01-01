// Opens the Watch app on each synthetic board at the default and the largest text size, runs
// Xcode's accessibility audit and keeps a screenshot of each. ios-app.yml requires every one.

import XCTest

@MainActor
final class WatchScreenTests: XCTestCase {
    func testWaitingStandard() throws { try check("waiting", shows: "watch-count", saying: "2 waiting", largest: false) }
    func testWaitingLargest() throws { try check("waiting", shows: "watch-count", saying: "2 waiting", largest: true) }
    func testClearStandard() throws { try check("clear", shows: "watch-count", saying: "Nothing waiting", largest: false) }
    func testClearLargest() throws { try check("clear", shows: "watch-count", saying: "Nothing waiting", largest: true) }
    func testUnpairedStandard() throws { try check("unpaired", shows: "watch-message", saying: "Not paired", largest: false) }
    func testUnpairedLargest() throws { try check("unpaired", shows: "watch-message", saying: "Not paired", largest: true) }
    func testExpiredStandard() throws { try check("expired", shows: "watch-message", saying: "Out of date", largest: false) }
    func testExpiredLargest() throws { try check("expired", shows: "watch-message", saying: "Out of date", largest: true) }
    func testUnreachableStandard() throws {
        try check("unreachable", shows: "watch-trouble", saying: "iPhone not reachable", largest: false)
    }
    func testUnreachableLargest() throws {
        try check("unreachable", shows: "watch-trouble", saying: "iPhone not reachable", largest: true)
    }
    func testLockedStandard() throws { try check("locked", shows: "watch-trouble", saying: "Unlock your iPhone", largest: false) }
    func testLockedLargest() throws { try check("locked", shows: "watch-trouble", saying: "Unlock your iPhone", largest: true) }

    /// Refresh is the only control; what waits opens to its details, which offer none.
    func testNothingOffersToAct() throws {
        let app = launch("waiting", largest: false)
        XCTAssertTrue(app.buttons["watch-refresh"].waitForExistence(timeout: 30))
        assertNoAction(app)
        let row = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Review the synthetic migration plan")).firstMatch
        for _ in 0..<6 where !(row.exists && row.isHittable) { app.swipeUp() }
        row.tap()
        XCTAssertTrue(app.staticTexts["Gate, durable"].waitForExistence(timeout: 10), "the row opens")
        assertNoAction(app)
        keepScreenshot(of: app, named: "watch-attention-detail")
    }

    private func assertNoAction(_ app: XCUIApplication) {
        for word in ["Approve", "Reject", "Cancel run", "Launch", "Resume", "Allow"] {
            XCTAssertFalse(app.buttons[word].exists, "offers \(word)")
        }
    }

    private func check(_ fixture: String, shows identifier: String, saying words: String, largest: Bool) throws {
        let app = launch(fixture, largest: largest)
        let element = app.descendants(matching: .any)[identifier]
        XCTAssertTrue(element.waitForExistence(timeout: 30), "\(fixture) shows \(identifier)")
        XCTAssertTrue(element.label.contains(words), "\(fixture) says: \(element.label)")
        let name = "\(fixture)-\(largest ? "largest" : "standard")"
        continueAfterFailure = true
        var issues = 0
        try app.performAccessibilityAudit { issue in
            issues += 1
            let label = issue.element.map { $0.exists ? "\($0.identifier) '\($0.label)' \($0.frame)" : "gone" } ?? "none"
            XCTContext.runActivity(named: "Audit issue: \(issue.compactDescription) | \(label)") { _ in }
            return false
        }
        // Kept under this name only when the audit found nothing: it is the evidence it passed.
        keepScreenshot(of: app, named: issues == 0 ? "audit-watch-\(name)" : "failed-watch-\(name)")
        app.terminate()
    }

    private func launch(_ fixture: String, largest: Bool) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-orrery-watch", fixture]
        if largest {
            app.launchArguments += ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"]
        }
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
