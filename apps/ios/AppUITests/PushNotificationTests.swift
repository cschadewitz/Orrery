// The attention alert on a simulator (#475). ios-app.yml's push step sends
// apps/ios/Push/attention-waiting.apns with `xcrun simctl push` every two seconds while this runs,
// and sets ORRERY_SIMCTL_PUSH (as TEST_RUNNER_ORRERY_SIMCTL_PUSH); without it the test is skipped,
// so the ordinary test step never waits for an alert nobody sends.
//
// It checks that the alert is drawn from the app's own strings (ATTENTION_WAITING in
// Localizable.strings with the count 3), that nothing from the payload but the count shows, and
// that tapping it opens Attention from another tab. iOS applies no .stringsdict plural rules to a
// remote alert: a plural entry was drawn as "@things@", which this test caught.

import XCTest

@MainActor
final class PushNotificationTests: XCTestCase {
    static let words = "Waiting in Orrery: 3"
    /// The payload's hint id, which must never be shown.
    static let hint = "c3ludGhldGljLWhpbnQtMQ"

    func testAttentionAlertIsLocalizedAndOpensAttention() throws {
        try XCTSkipUnless(
            ProcessInfo.processInfo.environment["ORRERY_SIMCTL_PUSH"] == "1",
            "runs only while ios-app.yml sends the payload with simctl push")
        continueAfterFailure = false
        let springboard = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        let app = XCUIApplication()
        app.launchArguments = ["-orrery-screen", "runs", "-orrery-connection", "connected", "-orrery-request-notifications"]
        app.launch()

        // iOS's own prompt, drawn by SpringBoard. Absent when an earlier run already answered it.
        let allow = springboard.buttons["Allow"]
        if allow.waitForExistence(timeout: 10) { allow.tap() }
        XCTAssertTrue(app.descendants(matching: .any)["screen.runs"].waitForExistence(timeout: 15))

        XCUIDevice.shared.press(.home)
        let banner = springboard.descendants(matching: .any)
            .matching(NSPredicate(format: "label CONTAINS %@", Self.words))
            .firstMatch
        XCTAssertTrue(banner.waitForExistence(timeout: 90), "no alert with the localized words appeared")
        XCTAssertFalse(banner.label.contains(Self.hint), "the hint id was shown")
        XCTAssertFalse(banner.label.contains("ATTENTION_WAITING"), "the key was shown instead of its words")
        XCTAssertFalse(banner.label.contains("@"), "a format placeholder was shown instead of the count")

        banner.tap()
        XCTAssertTrue(app.wait(for: .runningForeground, timeout: 15))
        XCTAssertTrue(
            app.descendants(matching: .any)["screen.attention"].waitForExistence(timeout: 15),
            "tapping the alert did not open Attention")
    }
}
