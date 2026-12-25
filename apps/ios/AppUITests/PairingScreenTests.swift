// The Pairing screen as a phone with no credential opens it: the live app with no launch
// arguments. The simulator has no camera scanner, so Scan pairing code is there but disabled, it
// says why, and pasting the pairing text is still offered. Nothing here pairs or reaches a daemon.

import XCTest

@MainActor
final class PairingScreenTests: XCTestCase {
    func testScanWithoutACameraSaysWhyAndKeepsPaste() throws {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launch()
        XCTAssertTrue(
            app.descendants(matching: .any)["screen.pairing"].waitForExistence(timeout: 15),
            "a phone with no credential did not open Pairing")

        let scan = app.buttons["pairing.scan"]
        XCTAssertTrue(scan.waitForExistence(timeout: 5), "Scan pairing code is missing")
        let notice = app.descendants(matching: .any)["pairing.scan-unavailable"]
        XCTAssertTrue(notice.waitForExistence(timeout: 5), "no reason was given for scanning being off")
        XCTAssertTrue(notice.label.contains("Paste the pairing text"), notice.label)
        XCTAssertFalse(scan.isEnabled, "Scan pairing code is enabled without a camera scanner")
        XCTAssertTrue(app.descendants(matching: .any)["pairing.text"].exists, "pasting the pairing text is not offered")
        app.terminate()
    }
}
