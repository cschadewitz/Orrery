// The size bounds of the mobile read contract v1, and the reasons a packet is refused.
package com.schadewitz.orrery.companion.wire

/**
 * Bounds from the platform-neutral read contract
 * (docs/archive/preparation/swiftui-readonly-pilot/contract.md). They are checked before any
 * model object is built, and the byte cap before parsing at all.
 */
public object WireLimits {
    /** Largest response or frame, in bytes, before decoding. */
    public const val MAX_PACKET_BYTES: Int = 256 * 1024

    /** Deepest value: the outermost value is depth 0, and each member or item one deeper. */
    public const val MAX_DEPTH: Int = 16

    /** Artifact text, in UTF-8 bytes. */
    public const val MAX_TEXT_BYTES: Int = 16 * 1024

    public const val MAX_ID_LENGTH: Int = 512
    public const val MAX_SUMMARY_LENGTH: Int = 500
    public const val MAX_CURSOR_LENGTH: Int = 2048
    public const val MAX_ROWS: Int = 100
    public const val MAX_CAPABILITIES: Int = 32
    public const val MAX_CAPABILITY_LENGTH: Int = 80

    /** 2^53 - 1: the largest integer every consumer language reads exactly. */
    public const val MAX_SAFE_INTEGER: Long = 9_007_199_254_740_991L

    /** The only schema major this decoder reads. */
    public const val SCHEMA_MAJOR: Long = 1

    /** The only daemon protocol major a session may advertise. */
    public const val PROTOCOL_MAJOR: Long = 2
}

/** Why a packet was refused. Safe to log: it never carries a value from the packet. */
public enum class WireRejection {
    TOO_LARGE,
    INVALID_UTF8,
    MALFORMED_JSON,
    DUPLICATE_KEY,
    TOO_DEEP,
    NONFINITE_NUMBER,
    MISSING_FIELD,
    WRONG_TYPE,
    OUT_OF_RANGE,
    UNKNOWN_VALUE,
    INCOMPATIBLE_SCHEMA,
    INCOMPATIBLE_PROTOCOL,
    NOT_READ_ONLY,
    INCONSISTENT,
}

/** Thrown inside the decoder; [PacketDecoder] turns it into [Decoded.Rejected]. */
internal class WireRejected(val reason: WireRejection, val path: String) : Exception(null, null, false, false)
