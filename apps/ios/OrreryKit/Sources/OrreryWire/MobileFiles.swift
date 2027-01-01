// A run's files on the phone (#2548, protocol 2.198): the lists of names in `mobile.run` and
// `mobile.attention`, and the results of `mobile.fileStat` and `mobile.filePiece`, mirroring
// packages/protocol/src/mobile-files.ts and the file schemas of mobile.ts. The two results are not
// packets: they are read by ``MobileWire/parseFileStat(_:)`` and ``MobileWire/parseFilePiece(_:)``,
// with the same first refusal path zod reports.

import Foundation

public enum MobileFileContract {
    /// `MOBILE_FILES_CAPABILITY`: the daemon names files to phones.
    public static let filesCapability = "files"
    /// `MOBILE_FILE_BODIES_CAPABILITY`: the owner lets this phone have their bytes too.
    public static let bodiesCapability = "fileBodies"
    public static let statMethod = "mobile.fileStat"
    public static let pieceMethod = "mobile.filePiece"
    /// `MOBILE_FILE_PIECE_BYTES`: the most bytes of a file in one piece, before base64.
    public static let pieceBytes = 256 * 1024
    /// `MOBILE_FILE_PIECE_REPLY_BYTES`: the cap of a piece reply, the one that may pass
    /// ``MobileContract/packetBytes``.
    public static let pieceReplyBytes = 352 * 1024
    /// Unicode code points in a file name.
    public static let nameLength = 255
    /// The longest base64 text of a piece.
    static let pieceTextLength = 4 * ((pieceBytes + 2) / 3)

    /// `FileContentHashSchema`: SHA-256 as 64 lower-case hex digits.
    public static func isContentHash(_ text: String) -> Bool {
        text.utf8.count == 64
            && text.utf8.allSatisfy { (UInt8(ascii: "0")...UInt8(ascii: "9")).contains($0) || (UInt8(ascii: "a")...UInt8(ascii: "f")).contains($0) }
    }
}

/// What names a file: an artifact or a media item of a run, and no other kind. The phone sends back
/// the ref it was given and never builds one from a name.
public enum MobileFileRef: Sendable, Hashable, Codable {
    case artifact(artifactId: String)
    case media(runId: String, mediaId: String)

    private enum CodingKeys: String, CodingKey { case kind, artifactId, runId, mediaId }

    public init(from decoder: any Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        switch try container.decode(MobileFileRefKind.self, forKey: .kind) {
        case .artifact: self = .artifact(artifactId: try container.decode(String.self, forKey: .artifactId))
        case .media:
            self = .media(
                runId: try container.decode(String.self, forKey: .runId), mediaId: try container.decode(String.self, forKey: .mediaId))
        }
    }

    public func encode(to encoder: any Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .artifact(let artifactId):
            try container.encode(MobileFileRefKind.artifact, forKey: .kind)
            try container.encode(artifactId, forKey: .artifactId)
        case .media(let runId, let mediaId):
            try container.encode(MobileFileRefKind.media, forKey: .kind)
            try container.encode(runId, forKey: .runId)
            try container.encode(mediaId, forKey: .mediaId)
        }
    }

    /// The ref as a request names it.
    public var json: JSONValue {
        switch self {
        case .artifact(let artifactId):
            .object([JSONMember("kind", .string("artifact")), JSONMember("artifactId", .string(artifactId))])
        case .media(let runId, let mediaId):
            .object([
                JSONMember("kind", .string("media")), JSONMember("runId", .string(runId)), JSONMember("mediaId", .string(mediaId)),
            ])
        }
    }
}

enum MobileFileRefKind: String, Codable, CaseIterable {
    case artifact, media
}

/// One file in a list: a name, never bytes.
public struct MobileFileItem: Sendable, Hashable, Codable {
    public var ref: MobileFileRef
    /// The step that made it.
    public var stepRunId: String
    /// A file name without folders. Untrusted text: shown as written, never used as a path.
    public var name: String
    /// What the producer said. ``MobileFileStat`` has the one the daemon checked.
    public var mediaType: String
    public var size: Int

    public init(ref: MobileFileRef, stepRunId: String, name: String, mediaType: String, size: Int) {
        self.ref = ref
        self.stepRunId = stepRunId
        self.name = name
        self.mediaType = mediaType
        self.size = size
    }
}

/// The files that belong to a run or an attention item.
public struct MobileFiles: Sendable, Hashable, Codable {
    public var completeness: MobileCompleteness
    public var items: [MobileFileItem]

    public init(completeness: MobileCompleteness, items: [MobileFileItem]) {
        self.completeness = completeness
        self.items = items
    }
}

/// `MOBILE_FILE_STATES`: what this phone may do with a file.
public enum MobileFileState: String, Sendable, Codable, CaseIterable {
    /// Its bytes may be asked for.
    case available
    /// It is there, and this phone gets no bytes of it: the owner's policy, or its type.
    case withheld
    /// Nobody is sent these bytes.
    case tooLarge, protected, gone
}

public struct MobileFileDescription: Sendable, Hashable, Codable {
    public var name: String
    public var mediaType: String
    public var size: Int

    public init(name: String, mediaType: String, size: Int) {
        self.name = name
        self.mediaType = mediaType
        self.size = size
    }
}

/// The result of `mobile.fileStat`.
public struct MobileFileStat: Sendable, Hashable {
    public var context: MobileContext
    public var asOf: String
    public var ref: MobileFileRef
    public var state: MobileFileState
    /// Always present when `available`, sometimes when `withheld`, otherwise nil.
    public var file: MobileFileDescription?
    /// Present exactly when `available`: the version to ask for, and what its bytes must hash to.
    public var contentHash: String?
}

/// The result of `mobile.filePiece`, its base64 already decoded.
public struct MobileFilePiece: Sendable, Hashable {
    public var context: MobileContext
    public var contentHash: String
    public var offset: Int
    public var bytes: [UInt8]
    /// The whole file's size.
    public var size: Int
}

extension MobileWire {
    /// Validate the `result` of `mobile.fileStat`.
    public static func parseFileStat(_ value: JSONValue) -> Result<MobileFileStat, MobileRefusal> {
        parseFile(value, Schemas.fileStat)
    }

    /// Validate the `result` of `mobile.filePiece`.
    public static func parseFilePiece(_ value: JSONValue) -> Result<MobileFilePiece, MobileRefusal> {
        parseFile(value, Schemas.filePiece)
    }

    private static func parseFile<T>(_ value: JSONValue, _ read: Schemas.Reader<T>) -> Result<T, MobileRefusal> {
        if let reason = outOfBounds(value) { return .failure(MobileRefusal(reason)) }
        var checker = SchemaChecker()
        let result = read(&checker, value, [])
        if let issue = checker.first { return .failure(MobileRefusal(.invalid, path: issue.path.joined(separator: "."))) }
        guard let result else { return .failure(MobileRefusal(.invalid, path: "")) }
        return .success(result)
    }
}

/// The file schemas, member by member and in the same order as the TypeScript ones.
extension Schemas {
    static func fileList(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileFiles? {
        guard let value = c.object(value, path) else { return nil }
        let start = c.issues.count
        let completeness = c.word(value[member: "completeness"], path + ["completeness"], MobileCompleteness.self)
        let items = c.array(value[member: "items"], path + ["items"], max: MobileContract.maxPageSize) { c, item, at in
            fileItem(&c, item, at)
        }
        if let completeness, let items {
            c.refine(since: start, path + ["items"]) { completeness != .omitted || items.isEmpty }
        }
        guard let completeness, let items, c.issues.count == start else { return nil }
        return MobileFiles(completeness: completeness, items: items)
    }

    static func fileItem(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileFileItem? {
        guard let value = c.object(value, path) else { return nil }
        let ref = fileRef(&c, value[member: "ref"], path + ["ref"])
        let stepRunId = c.id(value[member: "stepRunId"], path + ["stepRunId"])
        let described = fileDescription(&c, value, path)
        guard let ref, let stepRunId, let described else { return nil }
        return MobileFileItem(
            ref: ref, stepRunId: stepRunId, name: described.name, mediaType: described.mediaType, size: described.size)
    }

    static func fileRef(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileFileRef? {
        guard let value = c.object(value, path),
            let kind = c.word(value[member: "kind"], path + ["kind"], MobileFileRefKind.self)
        else { return nil }
        switch kind {
        case .artifact:
            return c.id(value[member: "artifactId"], path + ["artifactId"]).map(MobileFileRef.artifact)
        case .media:
            let runId = c.id(value[member: "runId"], path + ["runId"])
            let mediaId = c.id(value[member: "mediaId"], path + ["mediaId"])
            guard let runId, let mediaId else { return nil }
            return .media(runId: runId, mediaId: mediaId)
        }
    }

    static func fileDescription(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileFileDescription? {
        guard let value = c.object(value, path) else { return nil }
        let name = c.string(value[member: "name"], path + ["name"], min: 1, max: MobileFileContract.nameLength)
        let mediaType = c.string(value[member: "mediaType"], path + ["mediaType"], min: 1, max: MobileContract.mediaTypeLength)
        let size = c.count(value[member: "size"], path + ["size"])
        guard let name, let mediaType, let size else { return nil }
        return MobileFileDescription(name: name, mediaType: mediaType, size: size)
    }

    static func contentHash(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> String? {
        c.formatted(value, path, MobileFileContract.isContentHash)
    }

    static func fileStat(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileFileStat? {
        // The union is told apart by `state`, which is read before the members.
        guard let value = c.object(value, path),
            let state = c.word(value[member: "state"], path + ["state"], MobileFileState.self)
        else { return nil }
        let context = context(&c, value[member: "context"], path + ["context"])
        let asOf = c.instant(value[member: "asOf"], path + ["asOf"])
        let ref = fileRef(&c, value[member: "ref"], path + ["ref"])
        guard let context, let asOf, let ref else { return nil }
        var stat = MobileFileStat(context: context, asOf: asOf, ref: ref, state: state)
        switch state {
        case .available:
            let file = fileDescription(&c, value[member: "file"], path + ["file"])
            let hash = contentHash(&c, value[member: "contentHash"], path + ["contentHash"])
            guard let file, let hash else { return nil }
            stat.file = file
            stat.contentHash = hash
        case .withheld:
            guard let file = c.optional(value[member: "file"], { c, v in fileDescription(&c, v, path + ["file"]) }) else { return nil }
            stat.file = file
        case .tooLarge, .protected, .gone: break
        }
        return stat
    }

    static func filePiece(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> MobileFilePiece? {
        guard let value = c.object(value, path) else { return nil }
        let context = context(&c, value[member: "context"], path + ["context"])
        let hash = contentHash(&c, value[member: "contentHash"], path + ["contentHash"])
        let offset = c.count(value[member: "offset"], path + ["offset"])
        let data = base64(&c, value[member: "data"], path + ["data"])
        let size = c.count(value[member: "size"], path + ["size"])
        guard let context, let hash, let offset, let data, let size else { return nil }
        return MobileFilePiece(context: context, contentHash: hash, offset: offset, bytes: data, size: size)
    }

    /// RFC 4648 base64 with its padding, at most one piece long.
    private static func base64(_ c: inout SchemaChecker, _ value: JSONValue?, _ path: [String]) -> [UInt8]? {
        guard case .string(let text)? = value else {
            c.fail(path, aborts: true)
            return nil
        }
        guard text.utf8.count <= MobileFileContract.pieceTextLength, let data = Data(base64Encoded: text) else {
            c.fail(path, aborts: false)
            return nil
        }
        return [UInt8](data)
    }
}
