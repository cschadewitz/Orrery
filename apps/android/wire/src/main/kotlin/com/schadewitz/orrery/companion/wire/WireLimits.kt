// The size bounds of the mobile read contract v1, and the reasons a body is refused.
package com.schadewitz.orrery.companion.wire

/**
 * The bounds of the canonical contract, `packages/protocol/src/mobile.ts` (#472). Its README,
 * `packages/protocol/fixtures/mobile-v1/README.md`, lists the rules every consumer matches. The
 * byte cap is checked before parsing at all, and depth while parsing, before any model exists.
 */
public object WireLimits {
    /** Largest reply body or frame, in bytes, before decoding (`MOBILE_PACKET_BYTES`). */
    public const val MAX_PACKET_BYTES: Int = 256 * 1024

    /**
     * Bytes a JSON-RPC envelope (`kind`, `id`, `ok`, an error) may add around the largest packet:
     * a response body or a socket frame is read with this much more room, and one level deeper,
     * than the packet it carries. The packet inside is still held to the contract's own rules.
     */
    public const val ENVELOPE_ALLOWANCE_BYTES: Int = 4096

    /** Deepest value: the outermost value is depth 0, and each member or item one deeper. */
    public const val MAX_DEPTH: Int = 16

    /** Artifact text, in UTF-8 bytes (`MOBILE_TEXT_BYTES`). */
    public const val MAX_TEXT_BYTES: Int = 16 * 1024

    /** Rows in a page when the caller names no limit (`MOBILE_PAGE_SIZE`). */
    public const val PAGE_SIZE: Int = 50

    /** Rows in any one list: a page, a run's steps, a run's artifact references (`MOBILE_MAX_PAGE_SIZE`). */
    public const val MAX_ROWS: Int = 100

    /** Code points in an id or an opaque revision. Every string limit here counts code points. */
    public const val MAX_ID_LENGTH: Int = 512

    /** Code points in a run title or an attention summary. */
    public const val MAX_SUMMARY_LENGTH: Int = 500

    /** Code points in an opaque page cursor. */
    public const val MAX_CURSOR_LENGTH: Int = 2048

    /** Code points in a capability, an attention source or an invalidation reason. */
    public const val MAX_NAME_LENGTH: Int = 80

    /** Code points in a media type. */
    public const val MAX_MEDIA_TYPE_LENGTH: Int = 255

    /** Capabilities one session may list. */
    public const val MAX_CAPABILITIES: Int = 32

    /** 2^53 - 1: the largest integer every consumer language reads exactly. */
    public const val MAX_SAFE_INTEGER: Long = 9_007_199_254_740_991L

    /** The only packet schema major this decoder reads. */
    public const val SCHEMA_MAJOR: Long = 1

    /**
     * The newest schema minor this build models (`MOBILE_SCHEMA_MINOR`): minor 1 adds the
     * session's optional `policy` and the `commands` capability. Any minor of major 1 decodes, a
     * later one with its additions dropped, so this is documentation and a test anchor, not a gate.
     */
    public const val SCHEMA_MINOR: Long = 1

    /** The only daemon protocol major a session may report. */
    public const val PROTOCOL_MAJOR: Long = 2
}

/**
 * Why a body, a packet or a notification was refused: `MOBILE_REJECT_REASONS` in
 * `packages/protocol/src/mobile.ts`, word for word in [wire]. Safe to log: it never carries a
 * value from what was refused.
 */
public enum class WireRejection(public val wire: String) {
    TOO_LARGE("too-large"),
    INVALID_UTF8("invalid-utf8"),
    INVALID_JSON("invalid-json"),
    DUPLICATE_KEY("duplicate-key"),
    NONFINITE_NUMBER("nonfinite-number"),
    TOO_DEEP("too-deep"),
    SCHEMA_MAJOR("schema-major"),
    UNKNOWN_KIND("unknown-kind"),
    UNEXPECTED_KIND("unexpected-kind"),
    PROTOCOL_MAJOR("protocol-major"),
    TEXT_TOO_LARGE("text-too-large"),
    INVALID("invalid"),
}

/** Thrown inside the decoders; they turn it into [Decoded.Rejected]. */
internal class WireRejected(val reason: WireRejection, val path: String? = null) : Exception(null, null, false, false)
