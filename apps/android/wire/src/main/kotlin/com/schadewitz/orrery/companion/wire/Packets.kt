// The typed model of the mobile read contract v1: what a packet may hold after it is accepted.
package com.schadewitz.orrery.companion.wire

import java.time.Instant

/**
 * One accepted packet. Only the v1 allowlist is kept: unknown fields were dropped by the decoder
 * and can reach neither the screen, the cache nor a log.
 *
 * `toString` on this and on every type holding free text names the kind and nothing else, so a
 * stray log line or crash report cannot carry a title, a summary or artifact text.
 */
public class Packet(
    public val schema: Version,
    public val kind: PacketKind,
    /** Null only on an [ErrorData] packet whose identity could not be verified. */
    public val context: PacketContext?,
    /** The server's observation time. Presentation only; never authority. */
    public val asOf: Instant,
    /** Opaque. Compare for equality only. */
    public val revision: String,
    public val data: PacketData,
) {
    override fun toString(): String = "Packet(kind=$kind, schema=${schema.major}.${schema.minor})"
}

public data class Version(val major: Long, val minor: Long)

public enum class PacketKind(public val wire: String) {
    SESSION("session"),
    RUNS("runs"),
    APPROVALS("approvals"),
    ARTIFACT("artifact"),
    CONNECTION("connection"),
    INVALIDATION("invalidation"),
    ERROR("error"),
}

/**
 * Who and what a packet is about, as the server derived it from the verified session. The app
 * compares it with the enrollment it already trusts before showing or caching anything
 * ([checkIdentity]). These are locators, never credentials.
 */
public data class PacketContext(
    val workspaceId: String,
    /** The daemon boot. A change resets cursors; it is not a different identity. */
    val instanceId: String,
    val principalId: String,
    val enrollmentId: String,
    val policyRevision: String,
)

public sealed interface PacketData

/** The read capabilities this app knows. Anything else a session advertises is dropped. */
public enum class ReadCapability(public val wire: String) {
    RUNS("runs.read"),
    APPROVALS("approvals.read"),
    ARTIFACTS("artifacts.read"),
    INVALIDATIONS("invalidations.read"),
}

public enum class RunVisibility(public val wire: String) {
    OWNED("owned"),
    ALL("all"),
}

/**
 * A session is read-only by construction: the decoder refuses any other mode, and a capability
 * that is not a known read capability is not kept, so nothing can switch a write path on.
 */
public data class SessionData(
    val protocol: Version,
    val capabilities: Set<ReadCapability>,
    val visibility: RunVisibility,
    val workflowIds: List<String>,
) : PacketData

/**
 * The eight run statuses, in the order of `runStatus` in packages/design/semantics.json. The
 * list is not this file's to extend: a test compares it with that file, and a ninth value on the
 * wire is a protocol incompatibility, refused.
 */
public enum class RunStatus(public val wire: String) {
    RUNNING("running"),
    WAITING("waiting"),
    SUCCEEDED("succeeded"),
    FAILED("failed"),
    CANCELLED("cancelled"),
    BLOCKED("blocked"),
    HELD("held"),
    STALE("stale"),
}

/** How much of a nested collection the projection carried. Never inferred from its length. */
public enum class Completeness(public val wire: String) {
    COMPLETE("complete"),
    TRUNCATED("truncated"),
    OMITTED("omitted"),
}

public data class ArtifactRef(val runId: String, val stepRunId: String, val artifactId: String)

public data class StepSummary(val stepRunId: String, val nodeId: String, val status: RunStatus)

public class RunSummary(
    public val id: String,
    public val workflowId: String,
    public val title: String,
    public val status: RunStatus,
    public val updatedAt: Instant,
    /** Source event position within this run. Never compared across runs. */
    public val observedSeq: Long,
    public val steps: List<StepSummary>,
    public val artifacts: List<ArtifactRef>,
    public val stepsCompleteness: Completeness,
    public val artifactsCompleteness: Completeness,
) {
    override fun toString(): String = "RunSummary(status=$status)"
}

public data class RunsPage(
    val items: List<RunSummary>,
    val nextCursor: String?,
    val truncated: Boolean,
    val restartRequired: Boolean,
) : PacketData

public enum class ApprovalLifetime(public val wire: String) {
    DURABLE("durable"),
    LIVE("live"),
}

public enum class ApprovalStatus(public val wire: String) {
    PENDING("pending"),
    ANSWERED("answered"),
    EXPIRED("expired"),
}

public enum class OwnerAvailability(public val wire: String) {
    AVAILABLE("available"),
    UNAVAILABLE("unavailable"),
    UNKNOWN("unknown"),
}

public enum class EvidenceCompleteness(public val wire: String) {
    COMPLETE("complete"),
    MISSING("missing"),
    REDACTED("redacted"),
    TRUNCATED("truncated"),
}

/** A pending decision as a viewer sees it: no options, no answer value, nothing to act on. */
public class ApprovalSummary(
    public val runId: String,
    public val stepRunId: String,
    /** A human-input id, not a top-level Request. */
    public val requestId: String,
    public val lifetime: ApprovalLifetime,
    public val status: ApprovalStatus,
    public val summary: String,
    public val ownerAvailability: OwnerAvailability,
    public val evidence: EvidenceCompleteness,
    public val artifacts: List<ArtifactRef>,
) {
    override fun toString(): String = "ApprovalSummary(lifetime=$lifetime, status=$status)"
}

public data class ApprovalsPage(
    val items: List<ApprovalSummary>,
    val nextCursor: String?,
    val truncated: Boolean,
    val restartRequired: Boolean,
) : PacketData

public enum class MediaType(public val wire: String) {
    TEXT_PLAIN("text/plain"),
    TEXT_MARKDOWN("text/markdown"),
    OCTET_STREAM("application/octet-stream"),
}

public enum class ArtifactAvailability(public val wire: String) {
    AVAILABLE("available"),
    REDACTED("redacted"),
    MISSING("missing"),
    BINARY("binary"),
    TOO_LARGE("tooLarge"),
}

/**
 * Bounded artifact text, to be shown as literal text only: HTML, Markdown images and links in it
 * are characters, never content to fetch, render or follow.
 */
public class ArtifactData(
    public val runId: String,
    public val stepRunId: String,
    public val artifactId: String,
    public val contentRevision: String,
    public val mediaType: MediaType,
    public val availability: ArtifactAvailability,
    /** Present exactly when [availability] is [ArtifactAvailability.AVAILABLE]. */
    public val text: String?,
    public val truncated: Boolean,
) : PacketData {
    override fun toString(): String = "ArtifactData(availability=$availability, truncated=$truncated)"
}

/** The four connection states a phone can be in. Desktop's `file` mode does not exist here. */
public enum class ConnectionState(public val wire: String) {
    LIVE("live"),
    RECONNECTING("reconnecting"),
    DISCONNECTED("disconnected"),
    MISMATCH("mismatch"),
}

public enum class Freshness(public val wire: String) {
    FRESH("fresh"),
    STALE("stale"),
    NONE("none"),
}

public enum class ConnectionReason(public val wire: String) {
    NONE("none"),
    OFFLINE("offline"),
    RECOVERING("recovering"),
    EXPIRED_CACHE("expired-cache"),
    PROTOCOL("protocol"),
    DENIED("denied"),
    UNAVAILABLE("unavailable"),
}

/** A local adapter's view of the connection. Never a grant from the server. */
public data class ConnectionData(
    val state: ConnectionState,
    val freshness: Freshness,
    val lastSuccessAt: Instant?,
    val reason: ConnectionReason,
) : PacketData

public enum class InvalidatedCollection(public val wire: String) {
    RUNS("runs"),
    APPROVALS("approvals"),
}

public enum class InvalidationReason(public val wire: String) {
    CHANGED("changed"),
    LIVE_EXPIRED("live-expired"),
    MEMBERSHIP("membership"),
    POLICY("policy"),
}

/** A hint to read again. It carries no content, and its `seq` belongs to one run only. */
public data class InvalidationData(
    val collection: InvalidatedCollection,
    val runId: String?,
    val seq: Long?,
    val reason: InvalidationReason,
) : PacketData

public enum class ErrorCode(public val wire: String) {
    DENIED("DENIED"),
    REVOKED("REVOKED"),
    IDENTITY_MISMATCH("IDENTITY_MISMATCH"),
    UNAVAILABLE("UNAVAILABLE"),
    CAPABILITY_MISSING("CAPABILITY_MISSING"),
    MALFORMED("MALFORMED"),
    TOO_LARGE("TOO_LARGE"),
    PROTOCOL_MISMATCH("PROTOCOL_MISMATCH"),
}

/** A sanitized, fixed code. No message, stack, path or server text ever accompanies it. */
public data class ErrorData(val code: ErrorCode, val retryable: Boolean) : PacketData
