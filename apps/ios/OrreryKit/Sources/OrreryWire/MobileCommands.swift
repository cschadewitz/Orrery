// The mobile command contract (#476, schema minor 1, protocol 2.124): the results of
// `mobile.catalog`, `mobile.commandPrepare`, `mobile.commandSubmit` and `mobile.commandGet`, and
// the refusal words of `MOBILE_COMMAND_REFUSED`, mirroring `MobileCatalogResultSchema`,
// `MobileCommandPresentationSchema`, `MobileCommandReceiptSchema` and `MOBILE_COMMAND_REFUSALS` in
// packages/protocol/src/mobile.ts. A command result is not a packet: it is the method's `result`,
// read by ``MobileWire/parseCatalog(_:)``, ``MobileWire/parsePresentation(_:)`` and
// ``MobileWire/parseReceipt(_:)`` with the same first refusal path zod reports.
//
// Protocol 2.172 adds option discovery: an answer prepared with no option is presented as
// `option-required` with the gate's option ids and no nonce, and a phone then prepares the option
// the person chose. ``MobileCommandContract/readableOptionIds`` is the only set of ids a phone
// offers; a gate with any other option is answered on the desktop.

/// The command kinds this build knows. `launch` keeps its name, but no daemon serves it and this
/// build never sends it.
public enum MobileCommandKind: String, Sendable, Codable, CaseIterable {
    case answer, cancel, launch
}

/// `MOBILE_COMMAND_REFUSALS`: why a command was refused (`details.reason` of
/// `MOBILE_COMMAND_REFUSED`, or a presentation's `blocked`). Fixed words, safe to log and show.
public enum MobileCommandRefusal: String, Sendable, Codable, CaseIterable {
    case kindUnknown = "kind-unknown"
    case kindReserved = "kind-reserved"
    case notInCatalog = "not-in-catalog"
    case notAvailable = "not-available"
    case evidenceIncomplete = "evidence-incomplete"
    case stale
    case nonce
    case signature
    case conflict
    /// Protocol 2.172, only as a presentation's `blocked`: option discovery. The presentation
    /// lists the gate's option ids; the person chooses one and the phone prepares it.
    case optionRequired = "option-required"
}

/// `MOBILE_COMMAND_OUTCOMES`: what a resolved command came to.
public enum MobileCommandOutcome: String, Sendable, Codable, CaseIterable {
    case recorded, cancelled, requested, ended, unknown, admitted
    case notAdmitted = "not-admitted"
}

/// The consequence keys this build can word itself (`MOBILE_CONSEQUENCES`). A presentation with
/// another key is shown as not confirmable from this phone.
public enum MobileConsequenceKey: String, Sendable, Codable, CaseIterable {
    case answerRecordOnly = "ANSWER_RECORD_ONLY"
    case cancelRun = "CANCEL_RUN"
    case launchWorkflow = "LAUNCH_WORKFLOW"
    /// Option discovery (protocol 2.172): nothing to confirm until one option is chosen.
    case answerChooseOption = "ANSWER_CHOOSE_OPTION"
}

/// The only `via` a receipt's attribution names.
public enum MobileCommandVia: String, Sendable, Codable, CaseIterable {
    case mobile
}

/// `mobile.catalog`: what this enrollment may send now.
public struct MobileCatalog: Sendable, Hashable, Codable {
    public var policyRevision: String
    /// The kinds, as open names. A kind this build does not know enables nothing.
    public var commands: [String]
    public var launch: [MobileCatalogLaunch]
    public var asOf: String

    public init(policyRevision: String, commands: [String], launch: [MobileCatalogLaunch], asOf: String) {
        self.policyRevision = policyRevision
        self.commands = commands
        self.launch = launch
        self.asOf = asOf
    }

    /// Whether the catalog lists `kind`. `launch` is never offered by this build, listed or not.
    public func serves(_ kind: MobileCommandKind) -> Bool {
        kind != .launch && commands.contains { sameScalars($0, kind.rawValue) }
    }
}

public struct MobileCatalogLaunch: Sendable, Hashable, Codable {
    public var workflowId: String
    public var workflowRevision: String
    public var workflowVersion: String?
}

/// `mobile.commandPrepare`: what one command would do, as the daemon sees it now.
public struct MobileCommandPresentation: Sendable, Hashable, Codable {
    public var kind: String
    public var target: [String: String]
    public var payload: [String: String]
    public var consequenceKey: String
    /// The daemon's fixed sentence. This build words the consequence itself from the key.
    public var consequenceText: String
    public var evidence: MobileEvidence
    /// The option ids an answer's gate offers. Ids only: an option's label stays on the desktop.
    /// A daemon at 2.172 or later sends them only with option discovery (`option-required`); a
    /// client reads them from nothing else.
    public var options: [String]?
    public var actionable: Bool
    public var blocked: MobileCommandRefusal?
    public var presentationRevision: String
    /// Present exactly when `actionable`: what the confirmation key signs, once, before `expiresAt`.
    public var nonce: String?
    public var expiresAt: String?
    public var policyRevision: String
    public var asOf: String

    public init(
        kind: String, target: [String: String], payload: [String: String], consequenceKey: String,
        consequenceText: String, evidence: MobileEvidence, options: [String]?, actionable: Bool,
        blocked: MobileCommandRefusal?, presentationRevision: String, nonce: String?, expiresAt: String?,
        policyRevision: String, asOf: String
    ) {
        self.kind = kind
        self.target = target
        self.payload = payload
        self.consequenceKey = consequenceKey
        self.consequenceText = consequenceText
        self.evidence = evidence
        self.options = options
        self.actionable = actionable
        self.blocked = blocked
        self.presentationRevision = presentationRevision
        self.nonce = nonce
        self.expiresAt = expiresAt
        self.policyRevision = policyRevision
        self.asOf = asOf
    }

    /// The consequence key, when this build knows it.
    public var consequence: MobileConsequenceKey? {
        MobileConsequenceKey.allCases.first { sameScalars($0.rawValue, consequenceKey) }
    }
}

/// Who a command was recorded for.
public struct MobileCommandAttribution: Sendable, Hashable, Codable {
    public var principalId: String
    public var enrollmentId: String

    public init(principalId: String, enrollmentId: String) {
        self.principalId = principalId
        self.enrollmentId = enrollmentId
    }
}

/// A resolved receipt: what the command came to.
public struct MobileCommandResolution: Sendable, Hashable, Codable {
    public var commandId: String
    public var kind: String
    /// True when this answer repeats a receipt an earlier submission of the same command earned.
    public var replayed: Bool
    public var outcome: MobileCommandOutcome
    public var runId: String?
    public var status: String?
    public var attribution: MobileCommandAttribution
    public var asOf: String

    public init(
        commandId: String, kind: String, replayed: Bool, outcome: MobileCommandOutcome, runId: String?, status: String?,
        attribution: MobileCommandAttribution, asOf: String
    ) {
        self.commandId = commandId
        self.kind = kind
        self.replayed = replayed
        self.outcome = outcome
        self.runId = runId
        self.status = status
        self.attribution = attribution
        self.asOf = asOf
    }
}

/// A command's receipt. `inProgress` is "outcome unknown": ask again, and never send the intent
/// again under another id. `absent` is a fact about now only.
public enum MobileCommandReceipt: Sendable, Hashable, Codable {
    case absent(commandId: String, asOf: String)
    case inProgress(commandId: String, kind: String, attribution: MobileCommandAttribution, asOf: String)
    case resolved(MobileCommandResolution)

    public var commandId: String {
        switch self {
        case .absent(let id, _), .inProgress(let id, _, _, _): id
        case .resolved(let resolution): resolution.commandId
        }
    }
}

/// The receipt states, as the discriminator names them.
enum MobileCommandReceiptState: String, CaseIterable {
    case absent
    case inProgress = "in-progress"
    case resolved
}

public enum MobileCommandContract {
    /// `MOBILE_COMMAND_REFUSED`: the one error code a command refusal carries.
    public static let refusedCode = "MOBILE_COMMAND_REFUSED"
    /// The methods.
    public static let catalogMethod = "mobile.catalog"
    public static let prepareMethod = "mobile.commandPrepare"
    public static let submitMethod = "mobile.commandSubmit"
    public static let getMethod = "mobile.commandGet"
    /// `MOBILE_COMMAND_NONCE_TTL_SECONDS`.
    public static let nonceSeconds: Double = 120
    /// Members a command's `target` or `payload` may hold.
    public static let maxFields = 8
    /// `MOBILE_OPTION_DISCOVERY_MINOR`: the session protocol minor (major 2) from which a phone
    /// may discover an answer's options. Below it the phone sends no answer preparation at all.
    public static let optionDiscoveryMinor = 172
    /// `MOBILE_READABLE_OPTION_IDS`: the only option ids a phone offers, each worded by the app.
    public static let readableOptionIds = ["approve", "reject", "yes", "no", "continue", "stop", "retry", "skip"]

    /// Whether a session's protocol serves option discovery.
    public static func discoversOptions(_ version: MobileVersion?) -> Bool {
        guard let version else { return false }
        return version.major == MobileContract.protocolMajor && version.minor >= optionDiscoveryMinor
    }

    /// `mobileOptionsReadable`: some ids, each exactly one of ``readableOptionIds``, none twice.
    public static func optionsReadable(_ ids: [String]) -> Bool {
        !ids.isEmpty && Set(ids).count == ids.count
            && ids.allSatisfy { id in readableOptionIds.contains { sameScalars($0, id) } }
    }

    /// `MobileCommandIdSchema`: `^[A-Za-z0-9_-]{16,43}$`.
    public static func isCommandId(_ text: String) -> Bool {
        let bytes = Array(text.utf8)
        guard (16...43).contains(bytes.count), bytes.count == text.unicodeScalars.count else { return false }
        return bytes.allSatisfy { isAlphanumeric($0) || $0 == UInt8(ascii: "_") || $0 == UInt8(ascii: "-") }
    }

    /// A member name in a command's `target` or `payload`: `^[A-Za-z][A-Za-z0-9]{0,63}$`.
    public static func isField(_ text: String) -> Bool {
        let bytes = Array(text.utf8)
        guard (1...64).contains(bytes.count), bytes.count == text.unicodeScalars.count else { return false }
        guard isLetter(bytes[0]) else { return false }
        return bytes.allSatisfy(isAlphanumeric)
    }

    /// A value in a command's `target` or `payload`: 1 to 512 code points, no control character.
    public static func isValue(_ text: String) -> Bool {
        (1...MobileContract.idLength).contains(text.unicodeScalars.count) && !hasControl(text)
    }

    static func hasControl(_ text: String) -> Bool {
        text.unicodeScalars.contains { $0.value < 0x20 || $0.value == 0x7f }
    }

    private static func isLetter(_ byte: UInt8) -> Bool {
        (UInt8(ascii: "a")...UInt8(ascii: "z")).contains(byte) || (UInt8(ascii: "A")...UInt8(ascii: "Z")).contains(byte)
    }

    private static func isAlphanumeric(_ byte: UInt8) -> Bool {
        isLetter(byte) || (UInt8(ascii: "0")...UInt8(ascii: "9")).contains(byte)
    }
}

extension MobileWire {
    /// Validate the `result` of `mobile.catalog`.
    public static func parseCatalog(_ value: JSONValue) -> Result<MobileCatalog, MobileRefusal> {
        if let reason = outOfBounds(value) { return .failure(MobileRefusal(reason)) }
        var checker = SchemaChecker()
        return finishCommand(CommandSchemas.catalog(&checker, value, []), checker)
    }

    /// Validate the `result` of `mobile.commandPrepare`.
    public static func parsePresentation(_ value: JSONValue) -> Result<MobileCommandPresentation, MobileRefusal> {
        if let reason = outOfBounds(value) { return .failure(MobileRefusal(reason)) }
        var checker = SchemaChecker()
        return finishCommand(CommandSchemas.presentation(&checker, value, []), checker)
    }

    /// Validate the `result` of `mobile.commandSubmit` or `mobile.commandGet`.
    public static func parseReceipt(_ value: JSONValue) -> Result<MobileCommandReceipt, MobileRefusal> {
        if let reason = outOfBounds(value) { return .failure(MobileRefusal(reason)) }
        var checker = SchemaChecker()
        return finishCommand(CommandSchemas.receipt(&checker, value, []), checker)
    }

    private static func finishCommand<T>(_ value: T?, _ checker: SchemaChecker) -> Result<T, MobileRefusal> {
        if let issue = checker.first { return .failure(MobileRefusal(.invalid, path: issue.path.joined(separator: "."))) }
        guard let value else { return .failure(MobileRefusal(.invalid, path: "")) }
        return .success(value)
    }
}

/// The command schemas of packages/protocol/src/mobile.ts, member by member and in the same order.
private enum CommandSchemas {
    static func catalog(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileCatalog? {
        guard let value = c.object(value, path) else { return nil }
        let policyRevision = c.id(value[member: "policyRevision"], path + ["policyRevision"])
        let commands = c.array(value[member: "commands"], path + ["commands"], max: 16) { (c: inout SchemaChecker, item: JSONValue, at: [String]) -> String? in
            guard let item = c.object(item, at) else { return nil }
            return c.name(item[member: "kind"], at + ["kind"])
        }
        let launch = c.array(value[member: "launch"], path + ["launch"], max: MobileContract.maxPageSize) { (c: inout SchemaChecker, item: JSONValue, at: [String]) -> MobileCatalogLaunch? in
            guard let item = c.object(item, at) else { return nil }
            let workflowId = c.id(item[member: "workflowId"], at + ["workflowId"])
            let workflowRevision = c.id(item[member: "workflowRevision"], at + ["workflowRevision"])
            let workflowVersion = c.optional(item[member: "workflowVersion"]) { c, v in c.id(v, at + ["workflowVersion"]) }
            guard let workflowId, let workflowRevision, let workflowVersion else { return nil }
            return MobileCatalogLaunch(workflowId: workflowId, workflowRevision: workflowRevision, workflowVersion: workflowVersion)
        }
        let asOf = c.instant(value[member: "asOf"], path + ["asOf"])
        guard let policyRevision, let commands, let launch, let asOf else { return nil }
        return MobileCatalog(policyRevision: policyRevision, commands: commands, launch: launch, asOf: asOf)
    }

    /// `commandFields`: a record of field names to values, at most eight members.
    static func fields(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> [String: String]? {
        guard case .object(let members)? = value else {
            c.fail(path, aborts: true)
            return nil
        }
        let start = c.issues.count
        var out: [String: String] = [:]
        for member in members {
            let at = path + [member.key]
            guard MobileCommandContract.isField(member.key) else {
                c.fail(at, aborts: true)
                continue
            }
            guard case .string(let text) = member.value else {
                c.fail(at, aborts: true)
                continue
            }
            let length = text.unicodeScalars.count
            var ok = true
            if length < 1 { c.fail(at, aborts: false); ok = false }
            if length > MobileContract.idLength { c.fail(at, aborts: false); ok = false }
            if MobileCommandContract.hasControl(text) { c.fail(at, aborts: false); ok = false }
            if ok { out[member.key] = text }
        }
        c.refine(since: start, path) { members.count <= MobileCommandContract.maxFields }
        return c.issues.count == start ? out : nil
    }

    static func presentation(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileCommandPresentation? {
        guard let value = c.object(value, path) else { return nil }
        let start = c.issues.count
        let kind = c.name(value[member: "kind"], path + ["kind"])
        let target = fields(&c, value[member: "target"], path + ["target"])
        let payload = fields(&c, value[member: "payload"], path + ["payload"])
        var consequence: (String, String)?
        if let object = c.object(value[member: "consequence"], path + ["consequence"]) {
            let key = c.name(object[member: "key"], path + ["consequence", "key"])
            let text = c.string(object[member: "text"], path + ["consequence", "text"], min: 1, max: MobileContract.summaryLength)
            if let key, let text { consequence = (key, text) }
        }
        let evidence = evidence(&c, value[member: "evidence"], path + ["evidence"])
        let options = c.optional(value[member: "options"]) { c, v in
            c.array(v, path + ["options"], max: MobileContract.maxPageSize) { c, item, at in c.id(item, at) }
        }
        let actionable = c.bool(value[member: "actionable"], path + ["actionable"])
        let blocked = c.optional(value[member: "blocked"]) { c, v in c.word(v, path + ["blocked"], MobileCommandRefusal.self) }
        let revision = c.id(value[member: "presentationRevision"], path + ["presentationRevision"])
        let nonce = c.optional(value[member: "nonce"]) { c, v in c.string(v, path + ["nonce"], min: 32, max: 64) }
        let expiresAt = c.optional(value[member: "expiresAt"]) { c, v in c.instant(v, path + ["expiresAt"]) }
        let policyRevision = c.id(value[member: "policyRevision"], path + ["policyRevision"])
        let asOf = c.instant(value[member: "asOf"], path + ["asOf"])
        // The refinements read what was sent, as zod's do: a present but malformed nonce is present.
        if let actionable {
            let hasNonce = value[member: "nonce"] != nil
            let hasExpiry = value[member: "expiresAt"] != nil
            c.refine(since: start, path + ["nonce"]) { actionable == hasNonce && actionable == hasExpiry }
            c.refine(since: start, path + ["blocked"]) { actionable == (value[member: "blocked"] == nil) }
        }
        if let evidence {
            c.refine(since: start, path + ["evidence", "artifactIds"]) {
                evidence.completeness != .omitted || evidence.artifactIds.isEmpty
            }
        }
        // Option discovery lists the options to choose from (2.172), read as sent.
        let optionRequired = value[member: "blocked"] == .string(MobileCommandRefusal.optionRequired.rawValue)
        let listsOptions: Bool
        if case .array(let items)? = value[member: "options"] { listsOptions = !items.isEmpty } else { listsOptions = false }
        c.refine(since: start, path + ["options"]) { !optionRequired || listsOptions }
        guard let kind, let target, let payload, let consequence, let evidence, let options, let actionable, let blocked,
            let revision, let nonce, let expiresAt, let policyRevision, let asOf, c.issues.count == start
        else { return nil }
        return MobileCommandPresentation(
            kind: kind, target: target, payload: payload, consequenceKey: consequence.0, consequenceText: consequence.1,
            evidence: evidence, options: options, actionable: actionable, blocked: blocked, presentationRevision: revision,
            nonce: nonce, expiresAt: expiresAt, policyRevision: policyRevision, asOf: asOf)
    }

    static func evidence(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileEvidence? {
        guard let value = c.object(value, path) else { return nil }
        let completeness = c.word(value[member: "completeness"], path + ["completeness"], MobileCompleteness.self)
        let ids = c.array(value[member: "artifactIds"], path + ["artifactIds"], max: MobileContract.maxPageSize) {
            c, item, at in c.id(item, at)
        }
        guard let completeness, let ids else { return nil }
        return MobileEvidence(completeness: completeness, artifactIds: ids)
    }

    static func commandId(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> String? {
        c.formatted(value, path, MobileCommandContract.isCommandId)
    }

    static func attribution(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileCommandAttribution? {
        guard let value = c.object(value, path) else { return nil }
        let principalId = c.id(value[member: "principalId"], path + ["principalId"])
        let enrollmentId = c.id(value[member: "enrollmentId"], path + ["enrollmentId"])
        let via = c.word(value[member: "via"], path + ["via"], MobileCommandVia.self)
        guard let principalId, let enrollmentId, via != nil else { return nil }
        return MobileCommandAttribution(principalId: principalId, enrollmentId: enrollmentId)
    }

    /// zod's discriminated union on `state`: an unknown or missing state is one aborting issue at
    /// `state`; a known one is held to its branch.
    static func receipt(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileCommandReceipt? {
        guard let value = c.object(value, path) else { return nil }
        guard case .string(let stateText)? = value[member: "state"],
            let state = MobileCommandReceiptState.allCases.first(where: { sameScalars($0.rawValue, stateText) })
        else {
            c.fail(path + ["state"], aborts: true)
            return nil
        }
        switch state {
        case .absent:
            let id = commandId(&c, value[member: "commandId"], path + ["commandId"])
            let asOf = c.instant(value[member: "asOf"], path + ["asOf"])
            guard let id, let asOf else { return nil }
            return .absent(commandId: id, asOf: asOf)
        case .inProgress:
            let id = commandId(&c, value[member: "commandId"], path + ["commandId"])
            let kind = c.name(value[member: "kind"], path + ["kind"])
            let attribution = attribution(&c, value[member: "attribution"], path + ["attribution"])
            let asOf = c.instant(value[member: "asOf"], path + ["asOf"])
            guard let id, let kind, let attribution, let asOf else { return nil }
            return .inProgress(commandId: id, kind: kind, attribution: attribution, asOf: asOf)
        case .resolved:
            let id = commandId(&c, value[member: "commandId"], path + ["commandId"])
            let kind = c.name(value[member: "kind"], path + ["kind"])
            let replayed = c.bool(value[member: "replayed"], path + ["replayed"])
            let outcome = c.word(value[member: "outcome"], path + ["outcome"], MobileCommandOutcome.self)
            let runId = c.optional(value[member: "runId"]) { c, v in c.id(v, path + ["runId"]) }
            let status = c.optional(value[member: "status"]) { c, v in c.name(v, path + ["status"]) }
            let attribution = attribution(&c, value[member: "attribution"], path + ["attribution"])
            let asOf = c.instant(value[member: "asOf"], path + ["asOf"])
            guard let id, let kind, let replayed, let outcome, let runId, let status, let attribution, let asOf else {
                return nil
            }
            return .resolved(
                MobileCommandResolution(
                    commandId: id, kind: kind, replayed: replayed, outcome: outcome, runId: runId, status: status,
                    attribution: attribution, asOf: asOf))
        }
    }
}
