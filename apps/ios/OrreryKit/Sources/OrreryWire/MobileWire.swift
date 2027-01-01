// The entry points a client puts in front of every mobile reply and notification: strict bytes
// to JSON, then JSON to a packet, with the same checks in the same order as `decodeMobileJson`,
// `parseMobilePacket` and `parseMobileInvalidated` in packages/protocol/src/mobile.ts.

import Foundation

public enum MobileWire {
    /// Decode one reply body or frame, strictly, before anything reads it. Takes bytes on purpose:
    /// the cap applies to what arrived (after any decompression), not to a string built from it.
    public static func decodeJSON(_ bytes: [UInt8]) -> Result<JSONValue, MobileRefusal> {
        StrictJSONReader.read(bytes)
    }

    public static func decodeJSON(_ data: Data) -> Result<JSONValue, MobileRefusal> {
        decodeJSON([UInt8](data))
    }

    /// Bytes an RPC envelope (`kind`, `id`, `ok`, an error) may add around the largest packet.
    public static let envelopeAllowance = 4096

    /// Decode one response or notification envelope: the same strict rules as
    /// ``decodeJSON(_:)``, one level deeper and ``envelopeAllowance`` bytes larger, because the
    /// packet sits one level inside it. Its `result` or `params` still goes through
    /// ``parsePacket(_:expecting:)`` or ``parseInvalidated(_:)``, which hold it to the contract's
    /// own depth from its root. `maxBytes` is larger for one reply only, a file piece
    /// (``MobileFileContract/pieceReplyBytes``).
    public static func decodeEnvelope(
        _ bytes: [UInt8], maxBytes: Int = MobileContract.packetBytes + envelopeAllowance
    ) -> Result<JSONValue, MobileRefusal> {
        StrictJSONReader.read(bytes, maxDepth: MobileContract.maxDepth + 1, maxBytes: maxBytes)
    }

    /// ``decodeJSON(_:)``, then ``parsePacket(_:expecting:)``: one reply body to one packet.
    public static func decodePacket(
        _ bytes: [UInt8], expecting expected: MobilePacketKind? = nil
    ) -> Result<AnyMobilePacket, MobileRefusal> {
        decodeJSON(bytes).flatMap { parsePacket($0, expecting: expected) }
    }

    public static func decodePacket(
        _ data: Data, expecting expected: MobilePacketKind? = nil
    ) -> Result<AnyMobilePacket, MobileRefusal> {
        decodePacket([UInt8](data), expecting: expected)
    }

    /// Validate one decoded packet. With `expected`, a well-formed packet of another kind is
    /// refused as `unexpected-kind`. The value returned holds only the fields the contract names.
    ///
    /// Passing says the packet is well formed. It does not say it may be shown: the caller still
    /// compares `context` with its enrollment and the ids in `data` with what it asked for.
    public static func parsePacket(
        _ value: JSONValue, expecting expected: MobilePacketKind? = nil
    ) -> Result<AnyMobilePacket, MobileRefusal> {
        if let reason = outOfBounds(value) { return .failure(MobileRefusal(reason)) }
        if isOtherMajor(value[member: "schema"]?[member: "major"], MobileContract.schemaMajor) {
            return .failure(MobileRefusal(.schemaMajor))
        }
        guard case .string(let kindText)? = value[member: "kind"] else {
            return .failure(MobileRefusal(.invalid, path: "kind"))
        }
        guard let kind = MobilePacketKind.allCases.first(where: { sameScalars($0.rawValue, kindText) }) else {
            return .failure(MobileRefusal(.unknownKind))
        }
        if let expected, expected != kind { return .failure(MobileRefusal(.unexpectedKind)) }
        let data = value[member: "data"]
        if kind == .session, isOtherMajor(data?[member: "protocol"]?[member: "major"], MobileContract.protocolMajor) {
            return .failure(MobileRefusal(.protocolMajor))
        }
        if kind == .artifact, case .string(let text)? = data?[member: "text"], text.utf8.count > MobileContract.textBytes {
            return .failure(MobileRefusal(.textTooLarge))
        }
        var checker = SchemaChecker()
        let packet: AnyMobilePacket?
        switch kind {
        case .session: packet = Schemas.packet(&checker, value, kind, Schemas.session).map(AnyMobilePacket.session)
        case .runs: packet = Schemas.packet(&checker, value, kind, Schemas.runs).map(AnyMobilePacket.runs)
        case .attention: packet = Schemas.packet(&checker, value, kind, Schemas.attention).map(AnyMobilePacket.attention)
        case .artifact: packet = Schemas.packet(&checker, value, kind, Schemas.artifact).map(AnyMobilePacket.artifact)
        }
        return finish(packet, checker)
    }

    /// Validate the `params` of a `mobile.invalidated` notification. A refusal is not a reason to
    /// ignore the notification: a phone that cannot read one rereads everything.
    public static func parseInvalidated(_ value: JSONValue) -> Result<MobileInvalidatedParams, MobileRefusal> {
        if let reason = outOfBounds(value) { return .failure(MobileRefusal(reason)) }
        var checker = SchemaChecker()
        return finish(Schemas.invalidated(&checker, value, []), checker)
    }

    private static func finish<T>(_ value: T?, _ checker: SchemaChecker) -> Result<T, MobileRefusal> {
        if let issue = checker.first { return .failure(MobileRefusal(.invalid, path: issue.path.joined(separator: "."))) }
        guard let value else { return .failure(MobileRefusal(.invalid, path: "")) }
        return .success(value)
    }

    /// The depth and number rules again, for a value that did not come through ``decodeJSON(_:)``.
    static func outOfBounds(_ value: JSONValue, depth: Int = 0) -> MobileRejectReason? {
        if depth > MobileContract.maxDepth { return .tooDeep }
        switch value {
        case .number(let number): return number.isFinite ? nil : .nonfiniteNumber
        case .array(let items):
            for item in items {
                if let reason = outOfBounds(item, depth: depth + 1) { return reason }
            }
        case .object(let members):
            for member in members {
                if let reason = outOfBounds(member.value, depth: depth + 1) { return reason }
            }
        default: break
        }
        return nil
    }

    /// A well-formed major that is simply not `supported`: a version mismatch, not a malformed packet.
    private static func isOtherMajor(_ value: JSONValue?, _ supported: Int) -> Bool {
        guard case .number(let number)? = value else { return false }
        return number.rounded(.towardZero) == number && abs(number) <= Double(MobileContract.maxSafeInteger)
            && number >= 0 && number != Double(supported)
    }
}

/// The schemas of packages/protocol/src/mobile.ts, member by member and in the same order. Those of
/// a run's files are in MobileFiles.swift.
enum Schemas {
    typealias Reader<T> = (inout SchemaChecker, JSONValue?, [String]) -> T?

    static func packet<D>(
        _ c: inout SchemaChecker, _ value: JSONValue, _ kind: MobilePacketKind, _ data: Reader<D>
    ) -> MobilePacket<D>? {
        guard let value = c.object(value, []) else { return nil }
        let schema = version(&c, value[member: "schema"], ["schema"], major: MobileContract.schemaMajor)
        // `kind` was checked before the schema ran.
        let context = context(&c, value[member: "context"], ["context"])
        let asOf = c.instant(value[member: "asOf"], ["asOf"])
        let revision = c.id(value[member: "revision"], ["revision"])
        let payload = data(&c, value[member: "data"], ["data"])
        guard let schema, let context, let asOf, let revision, let payload else { return nil }
        return MobilePacket(schema: schema, kind: kind, context: context, asOf: asOf, revision: revision, data: payload)
    }

    static func version(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String], major: Int) -> MobileVersion? {
        guard let value = c.object(value, path) else { return nil }
        let majorValue = c.literal(value[member: "major"], path + ["major"], major)
        let minor = c.count(value[member: "minor"], path + ["minor"])
        guard let majorValue, let minor else { return nil }
        return MobileVersion(major: majorValue, minor: minor)
    }

    static func context(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileContext? {
        guard let value = c.object(value, path) else { return nil }
        let workspaceId = c.uuid(value[member: "workspaceId"], path + ["workspaceId"])
        let instanceId = c.uuid(value[member: "instanceId"], path + ["instanceId"])
        let principalId = c.id(value[member: "principalId"], path + ["principalId"])
        let enrollmentId = c.id(value[member: "enrollmentId"], path + ["enrollmentId"])
        let policyRevision = c.id(value[member: "policyRevision"], path + ["policyRevision"])
        guard let workspaceId, let instanceId, let principalId, let enrollmentId, let policyRevision else { return nil }
        return MobileContext(
            workspaceId: workspaceId, instanceId: instanceId, principalId: principalId, enrollmentId: enrollmentId,
            policyRevision: policyRevision)
    }

    // MARK: session

    static func session(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileSessionData? {
        guard let value = c.object(value, path) else { return nil }
        let proto = version(&c, value[member: "protocol"], path + ["protocol"], major: MobileContract.protocolMajor)
        let mode = c.word(value[member: "mode"], path + ["mode"], MobileSessionMode.self)
        let policy = c.optional(value[member: "policy"]) { c, policy in sessionPolicy(&c, policy, path + ["policy"]) }
        let visibility = visibility(&c, value[member: "visibility"], path + ["visibility"])
        let capabilities = c.array(value[member: "capabilities"], path + ["capabilities"], max: MobileContract.maxCapabilities) {
            c, item, at in c.name(item, at)
        }
        let expires = c.instant(value[member: "credentialExpiresAt"], path + ["credentialExpiresAt"])
        let limits = limits(&c, value[member: "limits"], path + ["limits"])
        guard let proto, let mode, let policy, let visibility, let capabilities, let expires, let limits else { return nil }
        return MobileSessionData(
            protocol: proto, mode: mode, policy: policy, visibility: visibility, capabilities: capabilities,
            credentialExpiresAt: expires, limits: limits)
    }

    static func sessionPolicy(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileSessionPolicy? {
        guard let value = c.object(value, path) else { return nil }
        guard let mode = c.name(value[member: "mode"], path + ["mode"]) else { return nil }
        return MobileSessionPolicy(mode: mode)
    }

    static func visibility(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileVisibility? {
        guard let value = c.object(value, path) else { return nil }
        let runs = c.word(value[member: "runs"], path + ["runs"], MobileRunVisibility.self)
        let workflowsValue = value[member: "workflows"]
        let workflowsPath = path + ["workflows"]
        let workflows: MobileWorkflowScope? = c.union(workflowsPath, [
            { c in
                if case .string(let star)? = workflowsValue, star == "*" { return .all }
                c.fail(workflowsPath, aborts: true)
                return nil
            },
            { c in
                c.array(workflowsValue, workflowsPath, max: MobileContract.maxPageSize) { c, item, at in c.id(item, at) }
                    .map(MobileWorkflowScope.only)
            },
        ])
        guard let runs, let workflows else { return nil }
        return MobileVisibility(runs: runs, workflows: workflows)
    }

    static func limits(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileSessionLimits? {
        guard let value = c.object(value, path) else { return nil }
        let pageSize = c.literal(value[member: "pageSize"], path + ["pageSize"], MobileContract.pageSize)
        let maxPageSize = c.literal(value[member: "maxPageSize"], path + ["maxPageSize"], MobileContract.maxPageSize)
        let textBytes = c.literal(value[member: "textBytes"], path + ["textBytes"], MobileContract.textBytes)
        let packetBytes = c.literal(value[member: "packetBytes"], path + ["packetBytes"], MobileContract.packetBytes)
        guard let pageSize, let maxPageSize, let textBytes, let packetBytes else { return nil }
        return MobileSessionLimits(pageSize: pageSize, maxPageSize: maxPageSize, textBytes: textBytes, packetBytes: packetBytes)
    }

    // MARK: runs

    static func runs(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileRunsData? {
        guard let value = c.object(value, path) else { return nil }
        let items = c.array(value[member: "items"], path + ["items"], max: MobileContract.maxPageSize) { c, item, at in
            run(&c, item, at)
        }
        let nextCursor = c.nullable(value[member: "nextCursor"]) { c, v in c.cursor(v, path + ["nextCursor"]) }
        let truncated = c.bool(value[member: "truncated"], path + ["truncated"])
        let restart = c.bool(value[member: "restartRequired"], path + ["restartRequired"])
        guard let items, let nextCursor, let truncated, let restart else { return nil }
        return MobileRunsData(items: items, nextCursor: nextCursor, truncated: truncated, restartRequired: restart)
    }

    static func run(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileRun? {
        guard let value = c.object(value, path) else { return nil }
        let start = c.issues.count
        let runId = c.id(value[member: "runId"], path + ["runId"])
        let workflowId = c.id(value[member: "workflowId"], path + ["workflowId"])
        let status = c.word(value[member: "status"], path + ["status"], MobileDisplayStatus.self)
        let title = c.string(value[member: "title"], path + ["title"], max: MobileContract.summaryLength)
        let updatedAt = c.instant(value[member: "updatedAt"], path + ["updatedAt"])
        let observedSeq = c.count(value[member: "observedSeq"], path + ["observedSeq"])
        let steps = c.array(value[member: "steps"], path + ["steps"], max: MobileContract.maxPageSize) { c, item, at in
            step(&c, item, at)
        }
        let artifacts = c.array(value[member: "artifacts"], path + ["artifacts"], max: MobileContract.maxPageSize) {
            c, item, at in artifactReference(&c, item, at)
        }
        let detail = detailCompleteness(&c, value[member: "detailCompleteness"], path + ["detailCompleteness"])
        let files = c.optional(value[member: "files"]) { c, v in fileList(&c, v, path + ["files"]) }
        if let detail, let steps {
            c.refine(since: start, path + ["steps"]) { detail.steps != .omitted || steps.isEmpty }
        }
        if let detail, let artifacts {
            c.refine(since: start, path + ["artifacts"]) { detail.artifacts != .omitted || artifacts.isEmpty }
        }
        guard let runId, let workflowId, let status, let title, let updatedAt, let observedSeq, let steps, let artifacts,
            let detail, let files, c.issues.count == start
        else { return nil }
        return MobileRun(
            runId: runId, workflowId: workflowId, status: status, title: title, updatedAt: updatedAt,
            observedSeq: observedSeq, steps: steps, artifacts: artifacts, detailCompleteness: detail, files: files)
    }

    static func step(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileStep? {
        guard let value = c.object(value, path) else { return nil }
        let stepRunId = c.id(value[member: "stepRunId"], path + ["stepRunId"])
        let nodeId = c.id(value[member: "nodeId"], path + ["nodeId"])
        let status = c.word(value[member: "status"], path + ["status"], MobileDisplayStatus.self)
        let updatedAt = c.instant(value[member: "updatedAt"], path + ["updatedAt"])
        guard let stepRunId, let nodeId, let status, let updatedAt else { return nil }
        return MobileStep(stepRunId: stepRunId, nodeId: nodeId, status: status, updatedAt: updatedAt)
    }

    static func artifactReference(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileArtifactReference? {
        guard let value = c.object(value, path) else { return nil }
        let artifactId = c.id(value[member: "artifactId"], path + ["artifactId"])
        let stepRunId = c.id(value[member: "stepRunId"], path + ["stepRunId"])
        let mediaType = c.string(value[member: "mediaType"], path + ["mediaType"], min: 1, max: MobileContract.mediaTypeLength)
        let revision = c.id(value[member: "revision"], path + ["revision"])
        guard let artifactId, let stepRunId, let mediaType, let revision else { return nil }
        return MobileArtifactReference(artifactId: artifactId, stepRunId: stepRunId, mediaType: mediaType, revision: revision)
    }

    static func detailCompleteness(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileDetailCompleteness? {
        guard let value = c.object(value, path) else { return nil }
        let steps = c.word(value[member: "steps"], path + ["steps"], MobileCompleteness.self)
        let artifacts = c.word(value[member: "artifacts"], path + ["artifacts"], MobileCompleteness.self)
        guard let steps, let artifacts else { return nil }
        return MobileDetailCompleteness(steps: steps, artifacts: artifacts)
    }

    // MARK: attention

    static func attention(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileAttentionData? {
        guard let value = c.object(value, path) else { return nil }
        let items = c.array(value[member: "items"], path + ["items"], max: MobileContract.maxPageSize) { c, item, at in
            c.union(at, [
                { c in attentionItem(&c, item, at).map(MobileAttentionRow.known) },
                { c in genericItem(&c, item, at).map(MobileAttentionRow.generic) },
            ])
        }
        let waiting = c.count(value[member: "waiting"], path + ["waiting"])
        let nextCursor = c.nullable(value[member: "nextCursor"]) { c, v in c.cursor(v, path + ["nextCursor"]) }
        let truncated = c.bool(value[member: "truncated"], path + ["truncated"])
        guard let items, let waiting, let nextCursor, let truncated else { return nil }
        return MobileAttentionData(items: items, waiting: waiting, nextCursor: nextCursor, truncated: truncated)
    }

    static func attentionItem(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileAttentionItem? {
        guard let value = c.object(value, path) else { return nil }
        let start = c.issues.count
        let source = c.word(value[member: "source"], path + ["source"], MobileAttentionSource.self)
        let runId = c.id(value[member: "runId"], path + ["runId"])
        let stepRunId = c.optional(value[member: "stepRunId"]) { c, v in c.id(v, path + ["stepRunId"]) }
        let requestId = c.optional(value[member: "requestId"]) { c, v in c.id(v, path + ["requestId"]) }
        let lifetime = c.word(value[member: "lifetime"], path + ["lifetime"], MobileAttentionLifetime.self)
        let state = c.word(value[member: "state"], path + ["state"], MobileAttentionState.self)
        let summary = c.string(value[member: "summary"], path + ["summary"], max: MobileContract.summaryLength)
        let openedAt = c.instant(value[member: "openedAt"], path + ["openedAt"])
        let owner = c.word(value[member: "owner"], path + ["owner"], MobileAttentionOwner.self)
        let evidence = evidence(&c, value[member: "evidence"], path + ["evidence"])
        let files = c.optional(value[member: "files"]) { c, v in fileList(&c, v, path + ["files"]) }
        let phoneGate = c.optional(value[member: "phoneGate"]) { c, v in Self.phoneGate(&c, v, path + ["phoneGate"]) }
        // In the contract's order: the phone gate's refinement, then the evidence's.
        if value[member: "phoneGate"] != nil {
            c.refine(since: start, path + ["phoneGate"]) { source == .gate && lifetime == .durable }
        }
        if let evidence {
            c.refine(since: start, path + ["evidence", "artifactIds"]) {
                evidence.completeness != .omitted || evidence.artifactIds.isEmpty
            }
        }
        guard let source, let runId, let stepRunId, let requestId, let lifetime, let state, let summary, let openedAt,
            let owner, let evidence, let files, let phoneGate, c.issues.count == start
        else { return nil }
        return MobileAttentionItem(
            source: source, runId: runId, stepRunId: stepRunId, requestId: requestId, lifetime: lifetime, state: state,
            summary: summary, openedAt: openedAt, owner: owner, evidence: evidence, files: files,
            phoneGate: phoneGate)
    }

    /// `MobilePhoneGateSchema` (protocol 2.172), member by member, then its one refinement.
    static func phoneGate(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobilePhoneGate? {
        guard let value = c.object(value, path) else { return nil }
        let start = c.issues.count
        let shape = c.name(value[member: "shape"], path + ["shape"])
        let workflowId = c.id(value[member: "workflowId"], path + ["workflowId"])
        let stepName = c.string(
            value[member: "stepName"], path + ["stepName"], min: 1, max: MobileContract.phoneGateStepNameLength)
        let continueOptionId = c.id(value[member: "continueOptionId"], path + ["continueOptionId"])
        let stopOptionId = c.id(value[member: "stopOptionId"], path + ["stopOptionId"])
        c.refine(since: start, path + ["stopOptionId"]) {
            guard case .string(let proceed)? = value[member: "continueOptionId"],
                case .string(let stop)? = value[member: "stopOptionId"]
            else { return true }
            return !sameScalars(proceed, stop)
        }
        guard let shape, let workflowId, let stepName, let continueOptionId, let stopOptionId, c.issues.count == start
        else { return nil }
        return MobilePhoneGate(
            shape: shape, workflowId: workflowId, stepName: stepName, continueOptionId: continueOptionId,
            stopOptionId: stopOptionId)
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

    static func genericItem(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileGenericAttentionItem? {
        guard let value = c.object(value, path) else { return nil }
        let sourcePath = path + ["source"]
        let start = c.issues.count
        var source: String?
        if case .string(let text)? = value[member: "source"] {
            _ = c.name(value[member: "source"], sourcePath)
            // A known source is held to its full shape; it never degrades to a generic row.
            c.refine(since: start, sourcePath) {
                !MobileAttentionSource.allCases.contains { sameScalars($0.rawValue, text) }
            }
            if c.issues.count == start { source = text }
        } else {
            c.fail(sourcePath, aborts: true)
        }
        let runId = c.id(value[member: "runId"], path + ["runId"])
        let lifetime = c.word(value[member: "lifetime"], path + ["lifetime"], MobileAttentionLifetime.self)
        let state = c.word(value[member: "state"], path + ["state"], MobileAttentionState.self)
        let openedAt = c.instant(value[member: "openedAt"], path + ["openedAt"])
        guard let source, let runId, let lifetime, let state, let openedAt else { return nil }
        return MobileGenericAttentionItem(source: source, runId: runId, lifetime: lifetime, state: state, openedAt: openedAt)
    }

    // MARK: artifact

    static func artifact(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileArtifactData? {
        guard let value = c.object(value, path) else { return nil }
        let start = c.issues.count
        let runId = c.id(value[member: "runId"], path + ["runId"])
        let stepRunId = c.id(value[member: "stepRunId"], path + ["stepRunId"])
        let artifactId = c.id(value[member: "artifactId"], path + ["artifactId"])
        let revision = c.id(value[member: "revision"], path + ["revision"])
        let mediaType = c.string(value[member: "mediaType"], path + ["mediaType"], min: 1, max: MobileContract.mediaTypeLength)
        let state = c.word(value[member: "state"], path + ["state"], MobileArtifactState.self)
        let text = c.optional(value[member: "text"]) { c, v in c.string(v, path + ["text"], max: MobileContract.textBytes) }
        let truncated = c.bool(value[member: "truncated"], path + ["truncated"])
        if let state, let text {
            c.refine(since: start, path + ["text"]) { (state == .available) == (text != nil) }
        }
        guard let runId, let stepRunId, let artifactId, let revision, let mediaType, let state, let text, let truncated,
            c.issues.count == start
        else { return nil }
        return MobileArtifactData(
            runId: runId, stepRunId: stepRunId, artifactId: artifactId, revision: revision, mediaType: mediaType,
            state: state, text: text, truncated: truncated)
    }

    // MARK: mobile.invalidated

    static func invalidated(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileInvalidatedParams? {
        guard let value = c.object(value, path) else { return nil }
        let start = c.issues.count
        let collection = c.word(value[member: "collection"], path + ["collection"], MobileInvalidatedCollection.self)
        let runId = c.optional(value[member: "runId"]) { c, v in c.id(v, path + ["runId"]) }
        let seq = c.optional(value[member: "seq"]) { c, v in c.count(v, path + ["seq"]) }
        let reason = c.name(value[member: "reason"], path + ["reason"])
        // `seq` is a run's position and needs that run; only runs and attention narrow to one run.
        c.refine(since: start, path + ["seq"]) { value[member: "seq"] == nil || value[member: "runId"] != nil }
        c.refine(since: start, path + ["runId"]) { value[member: "runId"] == nil || collection != .session }
        guard let collection, let runId, let seq, let reason, c.issues.count == start else { return nil }
        return MobileInvalidatedParams(collection: collection, runId: runId, seq: seq, reason: reason)
    }
}
