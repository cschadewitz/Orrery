// The mobile read contract's constants and its fixed refusal words, mirroring the exports of
// packages/protocol/src/mobile.ts one for one.

/// The limits and names of the mobile read contract, v1.
public enum MobileContract {
    /// The workstream's incubating flag.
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
    /// UTF-16 code units in an id or an opaque revision.
    public static let idLength = 512
    /// UTF-16 code units in a run title or an attention summary.
    public static let summaryLength = 500
    /// UTF-16 code units in an opaque page cursor.
    public static let cursorLength = 2048
    /// UTF-16 code units in a capability, an attention source or an invalidation reason.
    public static let nameLength = 80
    /// Capabilities one session may list.
    public static let maxCapabilities = 32
    /// UTF-16 code units in a media type.
    public static let mediaTypeLength = 255
    /// The largest integer every consumer language holds exactly (JavaScript's MAX_SAFE_INTEGER).
    public static let maxSafeInteger = 9_007_199_254_740_991
    /// The notification a watching phone receives.
    public static let invalidatedMethod = "mobile.invalidated"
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
