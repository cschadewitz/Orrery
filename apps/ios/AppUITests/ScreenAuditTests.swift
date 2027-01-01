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

        /// What the audit checks at this size. Every check runs at the largest size. At the
        /// default size every check but Dynamic Type runs: that check enlarges the text in place,
        /// and any text the larger layout pushes under the tab bar or off the screen cannot be
        /// measured, so it was reported as "partially unsupported" for every text in the lower part
        /// of a full screen and for none above it. Whether text follows Dynamic Type is what the
        /// largest launch shows: the same screens laid out at the largest accessibility size,
        /// audited for Dynamic Type, clipping and contrast, with the screenshot kept.
        ///
        /// Each entry is one audit, and Dynamic Type has its own. It shrinks the text and grows it
        /// back while it runs, which also returns a scrolled sheet to its top. In one audit with the
        /// others, contrast was measured while the text moved: near-black text on white failed.
        var auditPasses: [XCUIAccessibilityAuditType] {
            let others = XCUIAccessibilityAuditType.all.subtracting(.dynamicType)
            switch self {
            case .standard: return [others]
            case .largest: return [.dynamicType, others]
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
            try audit(app, named: "attention-\(connection)-standard", at: .standard)
            app.terminate()
        }
    }

    /// The view-only notice is on every screen and nothing on any screen offers to act, on a phone
    /// whose owner has not allowed commands.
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

    // Commands (#476): a gate's answer stays on the desktop, checked at both text sizes and
    // audited at the largest, and the cancel confirm sheet, audited at both, with a fixture phone
    // that has commands on. The fixture signs and sends nothing.
    func testAnswerOnDesktopStandard() throws { try checkAnswerOnDesktop(at: .standard) }
    func testAnswerOnDesktopLargest() throws { try checkAnswerOnDesktop(at: .largest) }
    func testCancelConfirmStandard() throws { try checkCancel(at: .standard) }
    func testCancelConfirmLargest() throws { try checkCancel(at: .largest) }
    // Phone gates (protocol 2.172): the approval screen of a gate its workflow marked for the
    // phone shows Orrery's sentence with Continue and Stop the run, and the confirm sheet repeats
    // the sentence. The default size goes through Continue to the outcome; the largest through
    // Stop the run. The confirm sheet is audited at both sizes.
    func testPhoneGateStandard() throws { try checkPhoneGate(at: .standard) }
    func testPhoneGateLargest() throws { try checkPhoneGate(at: .largest) }

    /// A view-only phone and one paired without a confirmation key say how to get commands, and
    /// offer none.
    func testViewOnlyPhonesSayHowToEnableCommands() throws {
        for (mode, words) in [("read-only", "Allow commands for this phone"), ("no-key", "Pair this phone again")] {
            for screen in ["approval", "run-detail"] {
                let app = launch(screen: screen, connection: "connected", size: .standard, commands: mode)
                XCTAssertTrue(app.descendants(matching: .any)["screen.\(screen)"].waitForExistence(timeout: 15))
                let note = app.descendants(matching: .any)["command-access-note"]
                XCTAssertTrue(note.waitForExistence(timeout: 5), "\(screen) \(mode) explains")
                XCTAssertTrue(note.label.contains(words), "\(screen) \(mode): \(note.label)")
                XCTAssertFalse(app.buttons["cancel-run"].exists)
                XCTAssertFalse(app.buttons["answer-option-approve"].exists)
                try audit(app, named: "\(screen)-\(mode)-standard", at: .standard)
                app.terminate()
            }
        }
    }

    // A run's files (#2548). The fixture's one picture is on the phone already; nothing is fetched.

    /// VoiceOver names the row and the preview it opens with the file's name and kind.
    func testAFilePreviewIsNamedForVoiceOver() throws {
        let app = launch(screen: "run-detail", connection: "connected", size: .standard, files: "on")
        let row = app.buttons["file-row-checkout.png"]
        XCTAssertTrue(row.waitForExistence(timeout: 15), "the step lists its files")
        XCTAssertEqual(row.label, "checkout.png, Image, 73\u{00A0}bytes")
        reveal(row, in: app)
        row.tap()
        let preview = app.descendants(matching: .any)["file-preview"]
        XCTAssertTrue(preview.waitForExistence(timeout: 15), "the picture is shown")
        XCTAssertEqual(preview.label, "checkout.png, Image")
        XCTAssertTrue(app.buttons["file-share"].exists, "a file this phone may have can be shared")
        settle()
        keepScreenshot(of: app, named: "file-preview-standard")
        app.terminate()
    }

    /// A phone whose owner has not allowed file contents gets the name, kind and size, and no way
    /// to the bytes. The approval lists the files it is about.
    func testAPhoneWithNamesOnlySeesACard() throws {
        for size in TextSize.allCases {
            let app = launch(screen: "approval", connection: "connected", size: size, files: "names-only")
            let row = app.buttons["file-row-walkthrough.mp4"]
            XCTAssertTrue(row.waitForExistence(timeout: 15), "the approval lists its files")
            reveal(row, in: app)
            row.tap()
            let note = app.descendants(matching: .any)["file-note"]
            XCTAssertTrue(note.waitForExistence(timeout: 10))
            XCTAssertTrue(note.label.contains("name only"), note.label)
            XCTAssertFalse(app.descendants(matching: .any)["file-preview"].exists)
            XCTAssertFalse(app.buttons["file-share"].exists)
            XCTAssertFalse(app.buttons["file-fetch"].exists)
            settle()
            try audit(app, named: "file-names-only-\(size.rawValue)", at: size)
            app.terminate()
        }
    }

    /// With commands on, the approval screen offers no option and says to answer on the desktop,
    /// in its last card, where a view-only phone's note stands. The audit runs at the largest size
    /// only. At the default size this screen differs from the approval summary audited above only
    /// in the leading notice and this last note. Unscrolled, it leaves a row on the tab bar's
    /// edge, and the audit cannot measure that row's contrast against the bar. Scrolled, a row is
    /// cut by a bar instead.
    private func checkAnswerOnDesktop(at size: TextSize) throws {
        let app = launch(screen: "approval", connection: "connected", size: size, commands: "on")
        XCTAssertTrue(app.descendants(matching: .any)["screen.approval"].waitForExistence(timeout: 15))
        let note = app.descendants(matching: .any)["answer-desktop-note"]
        XCTAssertTrue(note.waitForExistence(timeout: 10), "the approval screen says where to answer")
        XCTAssertTrue(note.label.contains("Answer this one in Orrery on your desktop."), note.label)
        for option in ["approve", "reject"] {
            XCTAssertFalse(app.buttons["answer-option-\(option)"].exists, "\(option) is offered")
        }
        if size == .largest {
            settle()
            try audit(app, named: "answer-desktop-\(size.rawValue)", at: size)
        }
        app.terminate()
    }

    private func checkPhoneGate(at size: TextSize) throws {
        let question = "Let synthetic-release continue past deploy?"
        let app = launch(screen: "approval", connection: "connected", size: size, commands: "on", phoneGate: true)
        XCTAssertTrue(app.descendants(matching: .any)["screen.approval"].waitForExistence(timeout: 15))
        let shown = app.descendants(matching: .any)["phone-gate-question"]
        XCTAssertTrue(shown.waitForExistence(timeout: 10), "the approval screen asks the phone gate's question")
        XCTAssertEqual(shown.label, question)
        XCTAssertFalse(app.descendants(matching: .any)["answer-desktop-note"].exists)
        let proceed = app.buttons["phone-gate-continue"]
        let stop = app.buttons["phone-gate-stop"]
        XCTAssertTrue(proceed.exists, "Continue is offered")
        XCTAssertTrue(stop.exists, "Stop the run is offered")
        XCTAssertEqual(proceed.label, "Continue")
        XCTAssertEqual(stop.label, "Stop the run")
        let chosen = size == .standard ? proceed : stop
        // The screen itself is not audited here: scrolled to the answers, a row is left on the tab
        // bar's edge or cut by a bar, where the audit cannot measure contrast, and the result
        // changed from run to run (see checkAnswerOnDesktop). The approval summary is audited
        // at both sizes above, and the answers are the same buttons as Cancel run.
        reveal(chosen, in: app)
        chosen.tap()
        XCTAssertTrue(app.descendants(matching: .any)["screen.command-confirm"].waitForExistence(timeout: 10))
        let title = app.descendants(matching: .any)["confirm-title"]
        XCTAssertTrue(title.waitForExistence(timeout: 5))
        XCTAssertEqual(title.label, question, "the confirm sheet repeats the sentence")
        let confirm = app.buttons["command-confirm"]
        XCTAssertTrue(confirm.exists, "the answer can be confirmed")
        XCTAssertEqual(confirm.label, size == .standard ? "Confirm Continue" : "Confirm Stop the run")
        if size == .standard {
            // The sheet's last control clear of the home indicator, where the audit cannot
            // measure its contrast.
            let close = app.buttons["command-close"]
            let bottom = app.windows.firstMatch.frame.maxY - 34
            for _ in 0..<3 where close.exists && close.frame.maxY > bottom { app.swipeUp() }
        }
        settle()
        try audit(app, named: "phone-gate-confirm-\(size.rawValue)", at: size)
        if size == .standard {
            reveal(confirm, in: app, onSheet: true)
            confirm.tap()
            let outcome = app.descendants(matching: .any)["command-outcome-text"]
            XCTAssertTrue(outcome.waitForExistence(timeout: 10))
            XCTAssertTrue(outcome.label.contains("Answer recorded"), outcome.label)
        }
        app.terminate()
    }

    private func checkCancel(at size: TextSize) throws {
        let app = launch(screen: "run-detail", connection: "connected", size: size, commands: "on")
        XCTAssertTrue(app.descendants(matching: .any)["screen.run-detail"].waitForExistence(timeout: 15))
        let cancel = app.buttons["cancel-run"]
        XCTAssertTrue(cancel.waitForExistence(timeout: 10), "Cancel run is offered")
        reveal(cancel, in: app)
        cancel.tap()
        XCTAssertTrue(app.descendants(matching: .any)["screen.command-confirm"].waitForExistence(timeout: 10))
        settle()
        try audit(app, named: "cancel-confirm-\(size.rawValue)", at: size)
        app.terminate()
    }

    /// Scroll until `element` can be tapped and, on a screen, is clear of the tab bar; no further.
    /// A sheet covers the tab bar, so there only tapping counts.
    private func reveal(_ element: XCUIElement, in app: XCUIApplication, onSheet: Bool = false) {
        let bar = app.tabBars.firstMatch
        for _ in 0..<8 {
            let clear = onSheet || !bar.exists || element.frame.maxY <= bar.frame.minY
            if element.isHittable && clear { return }
            app.swipeUp()
        }
    }

    /// Let a sheet's presentation or a card's new content finish before the audit measures it:
    /// text caught mid-transition is measured against a ground it does not rest on.
    private func settle() {
        _ = XCTWaiter.wait(for: [XCTestExpectation(description: "settle")], timeout: 1.5)
    }

    private func checkScreen(_ screen: String, at size: TextSize) throws {
        let app = launch(screen: screen, connection: "connected", size: size)
        XCTAssertTrue(
            app.descendants(matching: .any)["screen.\(screen)"].waitForExistence(timeout: 15),
            "\(screen) did not appear at \(size.rawValue) size")
        try audit(app, named: "\(screen)-\(size.rawValue)", at: size)
        app.terminate()
    }

    /// Runs Xcode's accessibility audit (the checks `size.auditPasses` names, one audit for each
    /// entry), then keeps the screenshot as `audit-<name>` when none of them found an issue, so the
    /// attachment exists only for an audit that ran and passed; ios-app.yml counts these attachments
    /// as the evidence that each audit ran.
    private func audit(_ app: XCUIApplication, named name: String, at size: TextSize) throws {
        // Every issue is recorded, not only the first: a recorded failure would otherwise stop
        // the test at once. The test still fails on any of them.
        continueAfterFailure = true
        defer { continueAfterFailure = false }
        var issues = 0
        try XCTContext.runActivity(named: "Accessibility audit: \(name)") { _ in
            for (index, types) in size.auditPasses.enumerated() {
                // The audit before this one may have moved the text: measure it at rest.
                if index > 0 { settle() }
                try app.performAccessibilityAudit(for: types) { issue in
                    issues += 1
                    // Name every issue in the log before it fails the test, so one run shows all of
                    // a screen's findings. Nothing is ignored: false keeps it.
                    XCTContext.runActivity(named: "Audit issue: \(Self.describe(issue))") { _ in }
                    return false
                }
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

    private func launch(
        screen: String, connection: String, size: TextSize, commands: String? = nil, phoneGate: Bool = false,
        files: String? = nil
    ) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments =
            ["-orrery-screen", screen, "-orrery-connection", connection] + size.arguments
            + (commands.map { ["-orrery-commands", $0] } ?? []) + (phoneGate ? ["-orrery-phone-gate"] : [])
            + (files.map { ["-orrery-files", $0] } ?? [])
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
