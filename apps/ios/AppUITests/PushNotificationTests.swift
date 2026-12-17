// The attention alerts on a simulator (#475). ios-app.yml's push step sends each of
// apps/ios/Push/attention-waiting.apns and attention-failed.apns in turn with `xcrun simctl push`
// every two seconds, setting ORRERY_SIMCTL_PUSH (as TEST_RUNNER_ORRERY_SIMCTL_PUSH) to the name of
// the payload it is sending. Each test runs only while its own payload is sent and is skipped
// otherwise, so the ordinary test step never waits for an alert nobody sends.
//
// Each checks that the alert is drawn from the app's own strings (Localizable.strings:
// ATTENTION_WAITING with the count 3, or the count-free ATTENTION_FAILED), that nothing from the
// payload but the count shows, and that tapping it opens Attention from another tab. iOS applies
// no .stringsdict plural rules to a remote alert: a plural entry was drawn as "@things@", which
// this test caught.

import XCTest

@MainActor
final class PushNotificationTests: XCTestCase {
    func testAttentionAlertIsLocalizedAndOpensAttention() throws {
        try alert(
            payload: "attention-waiting", words: "Waiting in Orrery: 3", key: "ATTENTION_WAITING",
            hint: "c3ludGhldGljLWhpbnQtMQ")
    }

    /// The failure-only alert: no count and a cleared badge. It must not read "0", and a tap opens
    /// Attention like the waiting alert.
    func testFailureAlertIsLocalizedAndOpensAttention() throws {
        let banner = try alert(
            payload: "attention-failed", words: "A run failed in Orrery", key: "ATTENTION_FAILED",
            hint: "c3ludGhldGljLWhpbnQtMg")
        XCTAssertFalse(banner.contains("Waiting in Orrery"), "a failure was worded as the waiting alert")
        XCTAssertFalse(banner.contains(": 0"), "a failure announced a count")
    }

    /// Waits for the alert `payload` draws, checks its words, taps it and checks Attention opens.
    /// Returns the banner's label.
    @discardableResult
    private func alert(payload: String, words: String, key: String, hint: String) throws -> String {
        try XCTSkipUnless(
            ProcessInfo.processInfo.environment["ORRERY_SIMCTL_PUSH"] == payload,
            "runs only while ios-app.yml sends Push/\(payload).apns with simctl push")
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
            .matching(NSPredicate(format: "label CONTAINS %@", words))
            .firstMatch
        XCTAssertTrue(banner.waitForExistence(timeout: 90), "no alert with the localized words \"\(words)\" appeared")
        let label = banner.label
        XCTAssertFalse(label.contains(hint), "the hint id was shown")
        XCTAssertFalse(label.contains(key), "the key was shown instead of its words")
        XCTAssertFalse(label.contains("@"), "a format placeholder was shown")

        banner.tap()
        XCTAssertTrue(app.wait(for: .runningForeground, timeout: 15))
        XCTAssertTrue(
            app.descendants(matching: .any)["screen.attention"].waitForExistence(timeout: 15),
            "tapping the alert did not open Attention")
        return label
    }
}
