// Holds the Swift reader of the command results (#476) to the shared fixtures: every entry of
// commands.json reads, and every case in command-cases.json is accepted or refused exactly as
// zod refuses it in packages/protocol/test/mobile-commands-contract.test.ts (same reason, same
// first path).

import Foundation
import OrreryFixtures
@testable import OrreryWire
import XCTest

final class CommandDecodingTests: XCTestCase {
    func testEveryCommandResultInTheFixturesReads() throws {
        let catalog = try MobileWire.parseCatalog(Fixtures.command("catalog")).get()
        XCTAssertEqual(catalog.commands, ["answer", "cancel"])
        XCTAssertTrue(catalog.serves(.answer))
        XCTAssertTrue(catalog.serves(.cancel))
        XCTAssertFalse(catalog.serves(.launch))
        XCTAssertEqual(catalog.launch, [])

        let presentation = try MobileWire.parsePresentation(Fixtures.command("presentation")).get()
        XCTAssertTrue(presentation.actionable)
        XCTAssertEqual(presentation.consequence, .answerRecordOnly)
        XCTAssertNil(presentation.options)
        XCTAssertEqual(presentation.target["runId"], "synthetic-run-1")
        XCTAssertNotNil(presentation.nonce)

        let blocked = try MobileWire.parsePresentation(Fixtures.command("presentation-blocked")).get()
        XCTAssertFalse(blocked.actionable)
        XCTAssertEqual(blocked.blocked, .evidenceIncomplete)
        XCTAssertNil(blocked.nonce)

        let discovered = try MobileWire.parsePresentation(Fixtures.command("presentation-options")).get()
        XCTAssertFalse(discovered.actionable)
        XCTAssertEqual(discovered.blocked, .optionRequired)
        XCTAssertEqual(discovered.consequence, .answerChooseOption)
        XCTAssertEqual(discovered.options, ["approve", "reject"])
        XCTAssertEqual(discovered.payload, [:])
        XCTAssertNil(discovered.nonce)

        let cancel = try MobileWire.parsePresentation(Fixtures.command("presentation-cancel")).get()
        XCTAssertEqual(cancel.consequence, .cancelRun)
        XCTAssertEqual(cancel.payload, [:])

        for id in ["receipt-resolved", "receipt-replayed", "receipt-requested", "receipt-in-progress", "receipt-absent", "receipt-unknown"] {
            XCTAssertNoThrow(try MobileWire.parseReceipt(Fixtures.command(id)).get(), id)
        }
        guard case .resolved(let unknown) = try MobileWire.parseReceipt(Fixtures.command("receipt-unknown")).get() else {
            return XCTFail("receipt-unknown")
        }
        XCTAssertEqual(unknown.outcome, .unknown)
        XCTAssertTrue(unknown.replayed)
        guard case .absent(let absentId, _) = try MobileWire.parseReceipt(Fixtures.command("receipt-absent")).get() else {
            return XCTFail("receipt-absent")
        }
        XCTAssertEqual(absentId, "cmd-fedcba9876543210")
    }

    func testTheRefusalsAreTheContractsWords() {
        XCTAssertEqual(
            MobileCommandRefusal.allCases.map(\.rawValue),
            ["kind-unknown", "kind-reserved", "not-in-catalog", "not-available", "evidence-incomplete", "stale", "nonce",
             "signature", "conflict", "option-required"])
        for id in ["refused", "refused-launch"] {
            let error = Fixtures.command(id)
            XCTAssertEqual(error[member: "code"], .string(MobileCommandContract.refusedCode))
            guard case .string(let word)? = error[member: "details"]?[member: "reason"] else { return XCTFail(id) }
            XCTAssertNotNil(MobileCommandRefusal(rawValue: word), id)
        }
    }

    func testOptionDiscoveryNeedsADaemonAt2_172AndReadableIds() {
        XCTAssertEqual(MobileCommandContract.optionDiscoveryMinor, 172)
        XCTAssertFalse(MobileCommandContract.discoversOptions(nil))
        XCTAssertFalse(MobileCommandContract.discoversOptions(MobileVersion(major: 2, minor: 171)))
        XCTAssertTrue(MobileCommandContract.discoversOptions(MobileVersion(major: 2, minor: 172)))
        XCTAssertEqual(
            MobileCommandContract.readableOptionIds, ["approve", "reject", "yes", "no", "continue", "stop", "retry", "skip"])
        XCTAssertTrue(MobileCommandContract.optionsReadable(["approve", "reject"]))
        for ids in [[], ["approve", "ship-to-prod"], ["Approve"], [" approve"], ["approve", "approve"]] {
            XCTAssertFalse(MobileCommandContract.optionsReadable(ids), "\(ids)")
        }
    }

    func testEveryCommandCaseMatchesTheTypeScriptReader() throws {
        XCTAssertFalse(Fixtures.commandCases.isEmpty)
        for entry in Fixtures.commandCases {
            let value = entry.materialize()
            let result: Result<Void, MobileRefusal>
            switch entry.schema {
            case "catalog": result = MobileWire.parseCatalog(value).map { _ in }
            case "presentation": result = MobileWire.parsePresentation(value).map { _ in }
            case "receipt": result = MobileWire.parseReceipt(value).map { _ in }
            default: return XCTFail("\(entry.id): schema \(entry.schema)")
            }
            if entry.accepts {
                XCTAssertNil(refusal(result), "\(entry.id) is refused by the phone and accepted by the daemon")
            } else {
                XCTAssertEqual(refusal(result), MobileRefusal(entry.reason ?? .invalid, path: entry.path), entry.id)
            }
        }
    }

    func testAnUnknownConsequenceKeyReadsButIsNotWorded() throws {
        let value = Fixtures.command("presentation").setting("consequence", "key", to: .string("FUTURE_KEY"))
        let presentation = try MobileWire.parsePresentation(value).get()
        XCTAssertNil(presentation.consequence)
    }

    func testCommandIdsAndFields() {
        XCTAssertTrue(MobileCommandContract.isCommandId("cmd-0123456789abcdef"))
        XCTAssertTrue(MobileCommandContract.isCommandId(String(repeating: "a", count: 43)))
        XCTAssertFalse(MobileCommandContract.isCommandId(String(repeating: "a", count: 15)))
        XCTAssertFalse(MobileCommandContract.isCommandId(String(repeating: "a", count: 44)))
        XCTAssertFalse(MobileCommandContract.isCommandId("cmd.0123456789abcdef"))
        XCTAssertFalse(MobileCommandContract.isCommandId("cmd-0123456789abcdé"))
        XCTAssertTrue(MobileCommandContract.isField("runId"))
        XCTAssertFalse(MobileCommandContract.isField("1run"))
        XCTAssertFalse(MobileCommandContract.isField("run_id"))
        XCTAssertFalse(MobileCommandContract.isValue("a\nb"))
        XCTAssertFalse(MobileCommandContract.isValue(""))
        XCTAssertTrue(MobileCommandContract.isValue("synthetic-run-1"))
    }
}
