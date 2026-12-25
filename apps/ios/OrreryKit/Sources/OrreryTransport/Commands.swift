// Mobile commands from the phone's side (#476; docs/daemon-security.md, "Mobile commands").
//
// An answer starts with option discovery (protocol 2.172): the phone prepares the answer with no
// option (`CommandIntent.answerOptions`), which the daemon checks like any preparation and
// answers with the gate's option ids and no nonce. Nothing can be confirmed from that.
//
// The person taps an option or Cancel run. The phone asks the daemon to present exactly that
// command (`mobile.commandPrepare`), shows what it would do, and only on confirmation signs
// `ProofMessage.command` with the confirmation key, which asks for Face ID or the passcode. The
// signature is the proof the daemon checks; nothing here claims a person confirmed.
//
// The order is fixed, so an answer that is lost is never sent twice and never sent as a new
// command:
//
// 1. Make a new `commandId` for this one intent, sign, and store the pending command in protected
//    storage. If storing fails nothing is sent.
// 2. `mobile.commandSubmit`. A receipt settles it; a refusal made before any effect lets the id go.
// 3. A lost answer (offline, cancelled, unavailable): `mobile.commandGet` by the same id. A
//    receipt settles it. `absent` while the nonce can still be answered: the same signed command
//    under the same id, once more. Otherwise the outcome stays unknown and the phone asks again
//    later; it never makes a new id for the same intent.
// 4. After a relaunch the pending command is only looked up. It is sent again only when the
//    person asks, and only under its own id and signature while its nonce lives; past that it is
//    reported as not sent, and a new answer needs a new confirmation.
//
// The pending slot is the phone's only recovery record, so one confirmation holds it at a time:
// the runner reserves it before the first await and lets the reservation go on every exit. A slot
// that cannot be read is never taken for an empty one. A receipt writes or clears the slot only
// while it still holds the same enrollment's same command id, so a late answer cannot touch a
// command that took the slot since.
//
// A record that is there but cannot be decoded is the phone's recovery record all the same: it
// may stand for a command that was sent. It is never deleted by a read and never taken for an
// empty slot, so every confirmation and every send stays refused, across reads and lookups,
// until the person checks the earlier command on the desktop and discards the record
// (`discardUnreadableRecord`), or forgets the pairing.

import Foundation
import OrreryVault
import OrreryWire

/// What the person asked for: one command's kind, target and payload, exactly as the contract
/// shapes them (`MOBILE_COMMAND_SHAPES`).
public struct CommandIntent: Sendable, Hashable, Codable {
    public var kind: MobileCommandKind
    public var target: [String: String]
    public var payload: [String: String]

    public init(kind: MobileCommandKind, target: [String: String], payload: [String: String]) {
        self.kind = kind
        self.target = target
        self.payload = payload
    }

    /// Answer a durable gate with one of its declared options.
    public static func answer(runId: String, stepRunId: String, requestId: String, optionId: String) -> CommandIntent {
        CommandIntent(
            kind: .answer, target: ["runId": runId, "stepRunId": stepRunId, "requestId": requestId],
            payload: ["optionId": optionId])
    }

    /// Option discovery (protocol 2.172): an answer that names no option yet. Its presentation is
    /// never actionable; it lists the options to choose from. Send it only to a daemon whose
    /// session reports ``MobileCommandContract/discoversOptions(_:)``.
    public static func answerOptions(runId: String, stepRunId: String, requestId: String) -> CommandIntent {
        CommandIntent(
            kind: .answer, target: ["runId": runId, "stepRunId": stepRunId, "requestId": requestId], payload: [:])
    }

    /// Cancel a run.
    public static func cancel(runId: String) -> CommandIntent {
        CommandIntent(kind: .cancel, target: ["runId": runId], payload: [:])
    }

    public var runId: String? { target["runId"] }
    public var optionId: String? { payload["optionId"] }
    /// Whether this is an answer's option discovery: nothing to confirm.
    public var isOptionDiscovery: Bool { kind == .answer && payload.isEmpty }

    /// Whether `presentation` presents exactly this command.
    public func matches(_ presentation: MobileCommandPresentation) -> Bool {
        presentation.kind == kind.rawValue && presentation.target == target && presentation.payload == payload
    }
}

/// Why a command call produced nothing usable. Fixed values, never a server's text.
public enum CommandFailure: Error, Sendable, Hashable {
    /// `MOBILE_COMMAND_REFUSED` and its reason.
    case refused(MobileCommandRefusal)
    /// The device may not send commands now (`AUTH_FORBIDDEN`): read-only, or its grant is gone.
    case forbidden
    /// The credential was refused: the phone pairs again.
    case revoked
    /// Too many commands in a minute.
    case rateLimited
    /// The daemon could not be reached or could not answer.
    case unavailable
    /// An answer the strict reader refused, or one that is not about this command.
    case unreadable
    /// This phone has no confirmation key: it pairs again to send commands.
    case noConfirmationKey
    /// The person did not confirm (Face ID or the passcode was cancelled or failed).
    case notConfirmed
    /// The signed command could not be stored, so it was not sent.
    case notStored
    /// Another confirmed command has not settled yet, or another confirmation is under way.
    case busy
    /// The record of an earlier command could not be read (a locked or failing Keychain). Nothing
    /// was started: an unreadable record is never taken for an empty one.
    case recordUnreadable
    /// The record of an earlier command is there but cannot be decoded. Nothing was started, and
    /// nothing will be until the person discards the record after checking on the desktop.
    case recordUndecodable

    init(_ failure: TransportFailure) {
        switch failure {
        case .commandRefused(let reason): self = .refused(reason)
        case .server(DaemonErrorCode.authForbidden, _): self = .forbidden
        case _ where failure.isCredentialInvalid: self = .revoked
        case _ where failure.isRateLimited: self = .rateLimited
        case .refused, .malformedEnvelope, .tooLarge, .originMismatch, .redirectRefused: self = .unreadable
        default: self = .unavailable
        }
    }
}

/// Where a confirmed command stands.
public enum CommandProgress: Sendable, Hashable {
    /// The daemon answered with a resolved receipt.
    case resolved(PendingCommand, MobileCommandResolution)
    /// The outcome is not known yet: `in-progress`, or the answer was lost. Ask again; never send
    /// it under another id.
    case unknown(PendingCommand, canSendAgain: Bool)
    /// The daemon has no such command and its nonce has lapsed: nothing was done. A new answer
    /// needs a new confirmation.
    case notSent(PendingCommand)
    /// Refused before any effect, or never sent.
    case failed(CommandFailure)
}

/// The four command methods over one origin, each answer read by the strict reader.
public struct CommandClient: Sendable {
    let rpc: RPCClient

    public init(
        origin: PinnedOrigin, http: any HTTPExchanging,
        makeId: @escaping @Sendable () -> String = { UUID().uuidString.lowercased() }
    ) {
        rpc = RPCClient(origin: origin, http: http, makeId: makeId)
    }

    public func catalog(bearer: String) async -> Result<MobileCatalog, CommandFailure> {
        await call(MobileCommandContract.catalogMethod, .object([]), bearer, MobileWire.parseCatalog)
    }

    public func prepare(_ intent: CommandIntent, bearer: String) async -> Result<MobileCommandPresentation, CommandFailure> {
        let params = JSONValue.object([
            JSONMember("kind", .string(intent.kind.rawValue)),
            JSONMember("target", Self.fields(intent.target)),
            JSONMember("payload", Self.fields(intent.payload)),
        ])
        let result = await call(MobileCommandContract.prepareMethod, params, bearer, MobileWire.parsePresentation)
        if case .success(let presentation) = result, !intent.matches(presentation) { return .failure(.unreadable) }
        return result
    }

    public func submit(_ command: PendingCommand, bearer: String) async -> Result<MobileCommandReceipt, CommandFailure> {
        let params = JSONValue.object([
            JSONMember("commandId", .string(command.commandId)),
            JSONMember("kind", .string(command.kind)),
            JSONMember("target", Self.fields(command.target)),
            JSONMember("presentationRevision", .string(command.presentationRevision)),
            JSONMember("payload", Self.fields(command.payload)),
            JSONMember("signature", .string(command.signature)),
        ])
        return Self.same(command.commandId, await call(MobileCommandContract.submitMethod, params, bearer, MobileWire.parseReceipt))
    }

    public func get(commandId: String, bearer: String) async -> Result<MobileCommandReceipt, CommandFailure> {
        let params = JSONValue.object([JSONMember("commandId", .string(commandId))])
        return Self.same(commandId, await call(MobileCommandContract.getMethod, params, bearer, MobileWire.parseReceipt))
    }

    private func call<T>(
        _ method: String, _ params: JSONValue, _ bearer: String, _ parse: (JSONValue) -> Result<T, MobileRefusal>
    ) async -> Result<T, CommandFailure> {
        switch await rpc.call(method, params: params, bearer: bearer) {
        case .failure(let failure): return .failure(CommandFailure(failure))
        case .success(let value):
            switch parse(value) {
            case .success(let parsed): return .success(parsed)
            case .failure: return .failure(.unreadable)
            }
        }
    }

    /// A receipt for another command is not an answer about this one.
    private static func same(
        _ commandId: String, _ result: Result<MobileCommandReceipt, CommandFailure>
    ) -> Result<MobileCommandReceipt, CommandFailure> {
        if case .success(let receipt) = result, receipt.commandId != commandId { return .failure(.unreadable) }
        return result
    }

    /// Members in name order, so the request is the same bytes every time.
    static func fields(_ fields: [String: String]) -> JSONValue {
        .object(fields.keys.sorted().map { JSONMember($0, .string(fields[$0]!)) })
    }
}

/// One enrollment's commands: prepare, confirm (sign, store, send) and settle.
public actor CommandRunner {
    public private(set) var enrollment: StoredEnrollment
    private let client: CommandClient
    private let confirmKeys: any DeviceKeyStore
    private let store: any PendingCommandStore
    private let clock: TransportClock
    private let makeCommandId: @Sendable () -> String
    /// How many times a lost submission is looked up before the outcome is left unknown.
    private let lookups: Int
    /// Set, before anything is awaited, while one confirmation signs, stores and sends. Only one
    /// confirmation may hold the single pending slot at a time.
    private var confirming = false

    /// What the pending slot holds, read for this enrollment.
    private enum Slot {
        case empty
        case held(PendingCommand)
        /// The read failed: not the same as empty.
        case unreadable
        /// A record is there that cannot be decoded: kept until the person discards it.
        case undecodable
    }

    public init(
        enrollment: StoredEnrollment, http: any HTTPExchanging, confirmKeys: any DeviceKeyStore,
        store: any PendingCommandStore, clock: TransportClock = .system, lookups: Int = 2,
        makeId: @escaping @Sendable () -> String = { UUID().uuidString.lowercased() },
        makeCommandId: @escaping @Sendable () -> String = CommandRunner.newCommandId
    ) throws {
        guard let origin = PinnedOrigin(enrollment.origin) else { throw TransportFailure.originMismatch }
        self.enrollment = enrollment
        self.client = CommandClient(origin: origin, http: http, makeId: makeId)
        self.confirmKeys = confirmKeys
        self.store = store
        self.clock = clock
        self.lookups = lookups
        self.makeCommandId = makeCommandId
    }

    /// 128 random bits, base64url without padding: 22 characters, within `MobileCommandIdSchema`.
    public static func newCommandId() -> String {
        var generator = SystemRandomNumberGenerator()
        let bytes = (0..<16).map { _ in UInt8.random(in: .min ... .max, using: &generator) }
        return Data(bytes).base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }

    /// A renewed credential: the same enrollment, a new bearer.
    public func replaceCredential(_ renewed: StoredEnrollment) {
        guard renewed.enrollmentId == enrollment.enrollmentId else { return }
        enrollment = renewed
    }

    public func catalog() async -> Result<MobileCatalog, CommandFailure> {
        await client.catalog(bearer: enrollment.token)
    }

    public func prepare(_ intent: CommandIntent) async -> Result<MobileCommandPresentation, CommandFailure> {
        await client.prepare(intent, bearer: enrollment.token)
    }

    /// The pending command for this enrollment, if any. One stored for another enrollment is
    /// forgotten: it can never be looked up with this credential. Nil also when the record cannot
    /// be read or decoded; `confirm`, `sendAgain` and `refresh` tell that apart and start nothing.
    public func pending() -> PendingCommand? {
        if case .held(let command) = slot() { return command }
        return nil
    }

    private func slot() -> Slot {
        let stored: PendingCommand?
        do {
            stored = try store.load()
        } catch VaultError.undecodable {
            return .undecodable
        } catch {
            return .unreadable
        }
        guard let stored else { return .empty }
        guard stored.enrollmentId == enrollment.enrollmentId else {
            try? store.clear()
            return .empty
        }
        return .held(stored)
    }

    /// The person confirmed `presentation` for `intent`: sign (Face ID or the passcode), store,
    /// then send. Nothing is sent unless the signature was made and stored.
    public func confirm(_ presentation: MobileCommandPresentation, intent: CommandIntent) async -> CommandProgress {
        // Reserve the one confirmation before anything is awaited: a second confirmation while
        // this one waits for the person is busy, and cannot overwrite the record this one keeps.
        guard !confirming else { return .failed(.busy) }
        confirming = true
        defer { confirming = false }
        switch slot() {
        case .unreadable: return .failed(.recordUnreadable)
        case .undecodable: return .failed(.recordUndecodable)
        case .held(let open) where open.phase != .resolved: return .failed(.busy)
        case .held, .empty: break
        }
        guard enrollment.hasConfirmationKey == true else { return .failed(.noConfirmationKey) }
        guard intent.kind != .launch, !intent.isOptionDiscovery, intent.matches(presentation), presentation.actionable,
            let nonce = presentation.nonce
        else { return .failed(.unreadable) }
        let commandId = makeCommandId()
        guard MobileCommandContract.isCommandId(commandId),
            let message = ProofMessage.command(
                workspaceId: enrollment.workspaceId, enrollmentId: enrollment.enrollmentId, commandId: commandId,
                kind: intent.kind.rawValue, presentationRevision: presentation.presentationRevision, nonce: nonce,
                target: intent.target, payload: intent.payload)
        else { return .failed(.unreadable) }
        let key: any DeviceKey
        do {
            guard let loaded = try confirmKeys.load() else { return .failed(.noConfirmationKey) }
            key = loaded
        } catch {
            return .failed(.noConfirmationKey)
        }
        // The system's prompt blocks the signing thread, so it runs off this actor.
        let signature: [UInt8]
        do {
            signature = try await Task.detached { try key.signature(for: message) }.value
        } catch {
            return .failed(.notConfirmed)
        }
        let command = PendingCommand(
            enrollmentId: enrollment.enrollmentId, commandId: commandId, kind: intent.kind.rawValue, target: intent.target,
            payload: intent.payload, presentationRevision: presentation.presentationRevision, nonce: nonce,
            signature: Data(signature).base64EncodedString(), expiresAt: presentation.expiresAt, signedAt: clock.wall())
        // Read the slot again before taking it: an unsettled command that arrived meanwhile keeps it.
        switch slot() {
        case .unreadable: return .failed(.recordUnreadable)
        case .undecodable: return .failed(.recordUndecodable)
        case .held(let open) where open.phase != .resolved: return .failed(.busy)
        case .held, .empty: break
        }
        do {
            try store.save(command)
        } catch {
            return .failed(.notStored)
        }
        return await send(command, first: true)
    }

    /// Look the pending command up again, as at launch, on foreground or when the person asks.
    /// It never sends anything.
    /// A record that cannot be decoded is reported each time, and kept.
    public func refresh() async -> CommandProgress? {
        let command: PendingCommand
        switch slot() {
        case .undecodable: return .failed(.recordUndecodable)
        case .unreadable, .empty: return nil
        case .held(let held): command = held
        }
        if command.phase == .resolved, let resolution = Self.resolution(of: command) {
            return .resolved(command, resolution)
        }
        switch await client.get(commandId: command.commandId, bearer: enrollment.token) {
        case .success(let receipt):
            return settle(command, receipt) ?? absent(command)
        case .failure(.revoked):
            return .failed(.revoked)
        case .failure:
            return .unknown(command, canSendAgain: false)
        }
    }

    /// The person asked to send the pending command again: the same id and the same signature.
    /// Only while its nonce can still be answered, and only when the daemon has no record of it.
    public func sendAgain() async -> CommandProgress {
        guard !confirming else { return .failed(.busy) }
        let command: PendingCommand
        switch slot() {
        case .unreadable: return .failed(.recordUnreadable)
        case .undecodable: return .failed(.recordUndecodable)
        case .held(let held) where held.phase == .sent: command = held
        case .held, .empty: return .failed(.busy)
        }
        switch await client.get(commandId: command.commandId, bearer: enrollment.token) {
        case .success(let receipt):
            if let settled = settle(command, receipt) { return settled }
            guard nonceLives(command) else { return absent(command) }
            return await send(command, first: false)
        case .failure(.revoked): return .failed(.revoked)
        case .failure: return .unknown(command, canSendAgain: nonceLives(command))
        }
    }

    /// The person has seen how it ended: forget it.
    public func dismiss() {
        guard let command = pending() else { return }
        // An unsettled command is kept: its outcome is still owed.
        if command.phase == .resolved { clear(command) }
    }

    /// The person checked the earlier command on the desktop and chose to discard this phone's
    /// record of it. Only a record that cannot be decoded is discarded here, and never while a
    /// confirmation is under way; a readable record settles through its receipt. Returns whether
    /// the record was let go.
    @discardableResult
    public func discardUnreadableRecord() -> Bool {
        guard !confirming, case .undecodable = slot() else { return false }
        do {
            try store.clear()
            return true
        } catch {
            return false
        }
    }

    /// Whether the slot still holds `command`: the same enrollment and the same command id. A
    /// receipt that arrives late writes or clears only its own command, never one that took the
    /// slot since.
    private func owns(_ command: PendingCommand) -> Bool {
        guard command.enrollmentId == enrollment.enrollmentId, let stored = try? store.load() else { return false }
        return stored.enrollmentId == command.enrollmentId && stored.commandId == command.commandId
    }

    /// Record `command`'s new phase, only while it still owns the slot.
    private func record(_ command: PendingCommand) {
        guard owns(command) else { return }
        try? store.save(command)
    }

    /// Let `command` go, only while it still owns the slot.
    private func clear(_ command: PendingCommand) {
        guard owns(command) else { return }
        try? store.clear()
    }

    /// Forget an unsettled command after the daemon said it has none and its nonce has lapsed.
    private func absent(_ command: PendingCommand) -> CommandProgress {
        if nonceLives(command) { return .unknown(command, canSendAgain: command.phase == .sent) }
        clear(command)
        return .notSent(command)
    }

    private func nonceLives(_ command: PendingCommand) -> Bool {
        let expiry = command.expiresAt.flatMap(ISOTime.seconds) ?? (command.signedAt + MobileCommandContract.nonceSeconds)
        return clock.wall() < expiry
    }

    private func send(_ command: PendingCommand, first: Bool) async -> CommandProgress {
        switch await client.submit(command, bearer: enrollment.token) {
        case .success(let receipt):
            return settle(command, receipt) ?? .unknown(command, canSendAgain: false)
        case .failure(let failure):
            switch failure {
            case .refused(let reason) where first || reason != .nonce:
                // Refused: before any effect on a first submission (its id is let go), or the same
                // id with another command or signature. Either way nothing of this command stands.
                clear(command)
                return .failed(.refused(reason))
            case .rateLimited where first:
                // Refused at the door, before anything was read or recorded.
                clear(command)
                return .failed(failure)
            case .forbidden:
                // Commands were turned off for this phone. A lookup needs only reading: if the
                // command was recorded before that, its receipt says what became of it.
                switch await client.get(commandId: command.commandId, bearer: enrollment.token) {
                case .success(let receipt):
                    if let settled = settle(command, receipt) { return settled }
                    clear(command)
                    return .failed(.forbidden)
                case .failure(.revoked):
                    return .failed(.revoked)
                case .failure:
                    return .unknown(command, canSendAgain: false)
                }
            case .revoked:
                return .failed(.revoked)
            default:
                // The answer was lost, or a retry was turned away: ask what became of it.
                return await lookUp(command)
            }
        }
    }

    /// A lost submission: look it up by its id; send the same signed command again only while
    /// the daemon has none and its nonce lives.
    private func lookUp(_ command: PendingCommand) async -> CommandProgress {
        for attempt in 0..<lookups {
            if attempt > 0 { await clock.sleep(1) }
            switch await client.get(commandId: command.commandId, bearer: enrollment.token) {
            case .success(let receipt):
                if let settled = settle(command, receipt) { return settled }
                // Absent: it never landed, or it was let go before any effect.
                guard nonceLives(command) else { return absent(command) }
                switch await client.submit(command, bearer: enrollment.token) {
                case .success(let again):
                    if let settled = settle(command, again) { return settled }
                case .failure(.refused(let reason)) where reason != .nonce:
                    clear(command)
                    return .failed(.refused(reason))
                case .failure(.revoked):
                    return .failed(.revoked)
                case .failure:
                    continue
                }
            case .failure(.revoked):
                return .failed(.revoked)
            case .failure:
                continue
            }
        }
        return .unknown(command, canSendAgain: false)
    }

    /// Record a receipt. Nil for `absent`, which settles nothing.
    private func settle(_ command: PendingCommand, _ receipt: MobileCommandReceipt) -> CommandProgress? {
        var next = command
        switch receipt {
        case .absent:
            return nil
        case .inProgress:
            next.phase = .inProgress
            record(next)
            return .unknown(next, canSendAgain: false)
        case .resolved(let resolution):
            next.phase = .resolved
            next.outcome = resolution.outcome.rawValue
            next.status = resolution.status
            record(next)
            return .resolved(next, resolution)
        }
    }

    /// The resolution a stored resolved command holds.
    private static func resolution(of command: PendingCommand) -> MobileCommandResolution? {
        guard let word = command.outcome, let outcome = MobileCommandOutcome(rawValue: word) else { return nil }
        return MobileCommandResolution(
            commandId: command.commandId, kind: command.kind, replayed: true, outcome: outcome,
            runId: command.target["runId"], status: command.status,
            attribution: MobileCommandAttribution(principalId: "", enrollmentId: command.enrollmentId), asOf: "")
    }
}
