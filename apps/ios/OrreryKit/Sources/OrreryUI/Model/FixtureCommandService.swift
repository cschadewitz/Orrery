// The command screens' synthetic source for previews and simulator tests: the shared
// `commands.json` fixtures, read through the same strict decoder a live answer goes through. It
// signs nothing, sends nothing and asks for no Face ID: a confirmation resolves at once with the
// fixture receipt, and every screen that shows it says "Synthetic preview".

import Foundation
import OrreryTransport
import OrreryVault
import OrreryWire

/// What `-orrery-commands` plays: commands on, a read-only phone, or one paired without a key.
public enum FixtureCommands: String, Sendable, CaseIterable {
    case on
    case readOnly = "read-only"
    case noKey = "no-key"
}

public struct FixtureCommandService: CommandService {
    private let answerTemplate: JSONValue
    private let cancelTemplate: JSONValue
    private let catalogValue: MobileCatalog
    private let answered: MobileCommandResolution
    private let cancelled: MobileCommandResolution
    /// `phone-gates.json`'s two actionable answers (protocol 2.172), when given.
    private let phoneGateAnswers: [JSONValue]

    public enum Failure: Error { case shape(String) }

    /// Decodes the bytes of `commands.json`, and of `phone-gates.json` when given: then the phone
    /// gate's Continue and Stop the run are presented as the daemon presents them.
    public init(commands: Data, phoneGates: Data? = nil) throws {
        guard case .success(let value) = MobileWire.decodeJSON(commands) else { throw Failure.shape("commands") }
        func entry(_ id: String) throws -> JSONValue {
            guard let found = value[member: id] else { throw Failure.shape(id) }
            return found
        }
        guard case .success(let catalog) = MobileWire.parseCatalog(try entry("catalog")) else { throw Failure.shape("catalog") }
        guard case .success = MobileWire.parsePresentation(try entry("presentation")),
            case .success = MobileWire.parsePresentation(try entry("presentation-cancel"))
        else { throw Failure.shape("presentation") }
        guard case .success(.resolved(let answered)) = MobileWire.parseReceipt(try entry("receipt-resolved")),
            case .success(.resolved(let cancelled)) = MobileWire.parseReceipt(try entry("receipt-requested"))
        else { throw Failure.shape("receipt") }
        self.answerTemplate = try entry("presentation")
        self.cancelTemplate = try entry("presentation-cancel")
        self.catalogValue = catalog
        self.answered = answered
        self.cancelled = cancelled
        var phoneGateAnswers: [JSONValue] = []
        if let phoneGates {
            guard case .success(let gates) = MobileWire.decodeJSON(phoneGates) else { throw Failure.shape("phone-gates") }
            for id in ["presentation-continue", "presentation-stop"] {
                guard let found = gates[member: id], case .success = MobileWire.parsePresentation(found) else {
                    throw Failure.shape(id)
                }
                phoneGateAnswers.append(found)
            }
        }
        self.phoneGateAnswers = phoneGateAnswers
    }

    public func catalog() async -> Result<MobileCatalog, CommandFailure> { .success(catalogValue) }

    /// The fixture presentation for exactly this intent. A phone gate's two answers are presented
    /// as `phone-gates.json` has them, actionable. Every other answer is presented as blocked,
    /// with no options and no nonce, as the daemon presents it: other gates are answered on the
    /// desktop.
    public func prepare(_ intent: CommandIntent) async -> Result<MobileCommandPresentation, CommandFailure> {
        if intent.kind == .answer {
            for value in phoneGateAnswers {
                guard case .success(let presentation) = MobileWire.parsePresentation(value) else { continue }
                if intent.matches(presentation) { return .success(presentation) }
            }
        }
        var value = intent.kind == .cancel ? cancelTemplate : answerTemplate
        value = value.replacing("target", with: Self.fields(intent.target))
        value = value.replacing("payload", with: Self.fields(intent.payload))
        if intent.kind == .answer {
            value = value.replacing("actionable", with: .bool(false))
            value = value.replacing("blocked", with: .string(MobileCommandRefusal.notAvailable.rawValue))
            value = value.replacing("nonce", with: nil).replacing("expiresAt", with: nil)
            value = value.replacing("options", with: nil)
        }
        guard case .success(let presentation) = MobileWire.parsePresentation(value) else { return .failure(.unreadable) }
        return .success(presentation)
    }

    public func confirm(_ presentation: MobileCommandPresentation, intent: CommandIntent) async -> CommandProgress {
        guard intent.matches(presentation), presentation.actionable else { return .failed(.unreadable) }
        var resolution = intent.kind == .cancel ? cancelled : answered
        resolution.runId = intent.runId
        let command = PendingCommand(
            enrollmentId: resolution.attribution.enrollmentId, commandId: resolution.commandId, kind: intent.kind.rawValue,
            target: intent.target, payload: intent.payload, presentationRevision: presentation.presentationRevision,
            nonce: presentation.nonce ?? "", signature: "", expiresAt: presentation.expiresAt, signedAt: 0, phase: .resolved,
            outcome: resolution.outcome.rawValue, status: resolution.status)
        return .resolved(command, resolution)
    }

    public func refresh() async -> CommandProgress? { nil }
    public func sendAgain() async -> CommandProgress { .failed(.busy) }
    public func dismiss() async {}
    public func discardUnreadableRecord() async -> Bool { false }

    private static func fields(_ fields: [String: String]) -> JSONValue {
        .object(fields.keys.sorted().map { JSONMember($0, .string(fields[$0]!)) })
    }
}

extension JSONValue {
    /// This object with `key` set to `value`, or removed when `value` is nil.
    func replacing(_ key: String, with value: JSONValue?) -> JSONValue {
        guard case .object(var members) = self else { return self }
        if let index = members.firstIndex(where: { $0.key == key }) {
            if let value { members[index] = JSONMember(key, value) } else { members.remove(at: index) }
        } else if let value {
            members.append(JSONMember(key, value))
        }
        return .object(members)
    }
}
