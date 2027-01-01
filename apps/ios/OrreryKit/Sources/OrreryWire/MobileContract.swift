// The mobile read contract's constants and its fixed refusal words, mirroring the exports of
// packages/protocol/src/mobile.ts one for one.

/// The limits and names of the mobile read contract, v1.
public enum MobileContract {
    /// The workstream's experimental flag.
    public static let flag = "mobile-companion"
    /// The packet schema major this build reads.
    public static let schemaMajor = 1
    /// The daemon protocol major a session must report.
    public static let protocolMajor = 2
    /// Rows in a page when the caller names no `limit`.
    public static let pageSize = 50
    /// Rows in any one list: a page, a run's steps, a run's artifact references.
    public static let maxPageSize = 100
    /// UTF-8 bytes of artifact text in one packet.
    public static let textBytes = 16 * 1024
    /// Bytes of one decoded reply or frame, capped before parsing.
    public static let packetBytes = 256 * 1024
    /// Nesting of one body: the outermost value is depth 0, and nothing may sit deeper.
    public static let maxDepth = 16
    /// Unicode code points (not UTF-16 units, not graphemes) in an id or an opaque revision.
    public static let idLength = 512
    /// Unicode code points in a run title or an attention summary.
    public static let summaryLength = 500
    /// Unicode code points in an opaque page cursor.
    public static let cursorLength = 2048
    /// Unicode code points in a capability, an attention source or an invalidation reason.
    public static let nameLength = 80
    /// Unicode code points in a phone gate's step name (protocol 2.172).
    public static let phoneGateStepNameLength = 80
    /// Capabilities one session may list.
    public static let maxCapabilities = 32
    /// Unicode code points in a media type.
    public static let mediaTypeLength = 255
    /// The largest integer every consumer language holds exactly (JavaScript's MAX_SAFE_INTEGER).
    public static let maxSafeInteger = 9_007_199_254_740_991
    /// The notification a watching phone receives.
    public static let invalidatedMethod = "mobile.invalidated"
    /// `MOBILE_CAPABILITIES`: each capability this build knows, and the methods (or, for `watch`,
    /// the notification) it enables. A session that does not list a capability gets none of its
    /// methods called; `mobile.session` needs none; a capability not named here enables nothing.
    public static let capabilities: [String: [String]] = Dictionary(
        uniqueKeysWithValues: MobileCapability.allCases.map { ($0.rawValue, $0.methods) })
    /// The packet schema minor this build knows: minor 1 (protocol 2.124) adds the session's
    /// optional `policy` and the `commands` capability. A higher minor still decodes.
    public static let schemaMinor = 1
    /// `MOBILE_COMMANDS_CAPABILITY`: listed by a session whose enrollment may send commands. Kept
    /// apart from ``capabilities``, the read capabilities, as the TypeScript contract keeps it.
    public static let commandsCapability = "commands"
    /// `MOBILE_COMMAND_METHODS`: what the `commands` capability enables. This build calls none of
    /// them; a client offers commands only when a session lists ``commandsCapability``.
    public static let commandMethods = [
        "mobile.catalog", "mobile.commandPrepare", "mobile.commandSubmit", "mobile.commandGet",
    ]
}

/// A capability this build knows. Any other name a session lists enables nothing.
public enum MobileCapability: String, Sendable, Codable, CaseIterable {
    case runs, attention, artifact, watch

    /// The reserved methods, or for `watch` the notification, this capability enables.
    public var methods: [String] {
        switch self {
        case .runs: ["mobile.runs", "mobile.run"]
        case .attention: ["mobile.attention"]
        case .artifact: ["mobile.artifact"]
        case .watch: [MobileContract.invalidatedMethod]
        }
    }

    /// The capability a method needs, or nil for `mobile.session` (which needs none) and for any
    /// method this build does not know.
    public static func required(for method: String) -> MobileCapability? {
        allCases.first { $0.methods.contains(method) }
    }
}

/// Why a body, a packet or a notification was refused. The same fixed words as
/// `MOBILE_REJECT_REASONS`: safe to log and to show.
public enum MobileRejectReason: String, Sendable, Codable, CaseIterable {
    case tooLarge = "too-large"
    case invalidUTF8 = "invalid-utf8"
    case invalidJSON = "invalid-json"
    case duplicateKey = "duplicate-key"
    case nonfiniteNumber = "nonfinite-number"
    case tooDeep = "too-deep"
    case schemaMajor = "schema-major"
    case unknownKind = "unknown-kind"
    case unexpectedKind = "unexpected-kind"
    case protocolMajor = "protocol-major"
    case textTooLarge = "text-too-large"
    case invalid
}

/// A refusal: a fixed reason and, for `invalid`, where the value sits (dotted member names and
/// indices, `""` for the root). Never the refused text itself.
public struct MobileRefusal: Error, Sendable, Hashable, Codable {
    public let reason: MobileRejectReason
    public let path: String?

    public init(_ reason: MobileRejectReason, path: String? = nil) {
        self.reason = reason
        self.path = path
    }
}
