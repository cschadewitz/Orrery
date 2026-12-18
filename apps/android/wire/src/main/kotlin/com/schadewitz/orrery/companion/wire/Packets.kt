// The typed model of the mobile read contract v1: what a packet may hold after it is accepted.
package com.schadewitz.orrery.companion.wire

import java.time.Instant

/**
 * One accepted packet: the `result` of one `mobile.*` read method (packages/protocol/src/mobile.ts).
 * Only the v1 allowlist is kept: unknown fields were dropped by the decoder and can reach neither
 * the screen, the cache nor a log.
 *
 * `toString` on this and on every type holding free text names the kind and nothing else, so a
 * stray log line or crash report cannot carry a title, a summary or artifact text.
 */
public class Packet(
    public val schema: Version,
    public val kind: PacketKind,
    /** Who the packet was produced for. The app compares it with its enrollment ([checkIdentity]). */
    public val context: PacketContext,
    /** The server's observation time. Presentation only; never authority. */
    public val asOf: Instant,
    /** Opaque. Compare for equality only, never order. */
    public val revision: String,
    public val data: PacketData,
) {
    override fun toString(): String = "Packet(kind=$kind, schema=${schema.major}.${schema.minor})"
}

public data class Version(val major: Long, val minor: Long)

/** The packet kinds, each the answer to its method ([MobileMethod]). */
public enum class PacketKind(public val wire: String) {
    SESSION("session"),
    RUNS("runs"),
    ATTENTION("attention"),
    ARTIFACT("artifact"),
}

/**
 * The reserved read methods and the notification, and the capability each needs
 * (`MOBILE_CAPABILITIES`). `mobile.session` needs none. A client calls no method whose
 * capability the session does not list.
 */
public enum class MobileMethod(public val wire: String, public val answer: PacketKind?, public val capability: Capability?) {
    SESSION("mobile.session", PacketKind.SESSION, null),
    RUNS("mobile.runs", PacketKind.RUNS, Capability.RUNS),
    RUN("mobile.run", PacketKind.RUNS, Capability.RUNS),
    ATTENTION("mobile.attention", PacketKind.ATTENTION, Capability.ATTENTION),
    ARTIFACT("mobile.artifact", PacketKind.ARTIFACT, Capability.ARTIFACT),

    /** The notification a watching phone receives. Not a read: it answers nothing. */
    INVALIDATED("mobile.invalidated", null, Capability.WATCH),
}

/**
 * The capabilities this build knows (`MOBILE_CAPABILITIES`). A session may list others: they are
 * open names on the wire, and this decoder drops them, so an unknown capability enables nothing
 * and no later code can branch on one.
 */
public enum class Capability(public val wire: String) {
    RUNS("runs"),
    ATTENTION("attention"),
    ARTIFACT("artifact"),
    WATCH("watch"),
    ;

    /** What this capability enables: reserved methods, or for [WATCH] the notification. */
    public val methods: List<MobileMethod> get() = MobileMethod.entries.filter { it.capability == this }
}

/**
 * The `commands` capability (schema minor 1, protocol 2.124: `MOBILE_COMMANDS_CAPABILITY` and
 * `MOBILE_COMMAND_METHODS`). As in the TypeScript contract it is kept apart from [Capability], the
 * read capabilities, so no read path, screen or capability list can pick it up by enumerating them.
 *
 * It is modelled so a commands session decodes faithfully, and for nothing else: this build is a
 * read-only client (#1847). It offers no command and calls none of [METHODS]; commands are #1850.
 */
public object CommandsCapability {
    public const val WIRE: String = "commands"

    /** What the capability enables on a daemon that serves it. Never called by this build. */
    public val METHODS: List<String> = listOf("mobile.catalog", "mobile.commandPrepare", "mobile.commandSubmit", "mobile.commandGet")

    /** Whether this build offers commands at all. False: the Android companion stays read-only (#1847). */
    public const val OFFERED: Boolean = false
}

/**
 * The enrollment's policy mode as the owner set it (`policy.mode`, schema minor 1). An open name on
 * the wire: one this build does not know is held as null and enables nothing.
 */
public enum class PolicyMode(public val wire: String) {
    READ_ONLY("read-only"),
    COMMANDS("commands"),
}

/** The session's optional `policy` (schema minor 1). [mode] is null for a name this build does not know. */
public data class SessionPolicy(val mode: PolicyMode?)

/**
 * Who and what a packet is about, as the server derived it from the verified session. The app
 * compares it with the enrollment it already trusts before showing or caching anything
 * ([checkIdentity]). These are locators, never credentials.
 */
public data class PacketContext(
    val workspaceId: String,
    /** The daemon boot. A change resets cursors and live asks; it is not a different identity. */
    val instanceId: String,
    val principalId: String,
    val enrollmentId: String,
    val policyRevision: String,
)

public sealed interface PacketData

public enum class RunVisibility(public val wire: String) {
    OWNED("owned"),
    ALL("all"),
}

/** Which workflows the session may read: every one, or the listed ids. */
public sealed interface WorkflowScope {
    public data object All : WorkflowScope

    public data class Listed(val workflowIds: List<String>) : WorkflowScope
}

/**
 * A session is read-only by construction: `mode` is the literal `read-only` (anything else is
 * refused, `commands` included), and only the read capabilities this build knows are kept in
 * [capabilities], so nothing can switch a write path on. Schema minor 1 may add [policy] and list
 * the `commands` capability ([commandsListed]); both are held for what they say and enable nothing
 * here, because this build offers no command ([CommandsCapability.OFFERED]). The limits are the
 * fixed v1 ceilings ([WireLimits]); a session that states other values is refused, so they are not
 * repeated here.
 */
public data class SessionData(
    val protocol: Version,
    val visibility: RunVisibility,
    val workflows: WorkflowScope,
    val capabilities: Set<Capability>,
    /** When this phone's credential expires, by the daemon's clock. Presentation only. */
    val credentialExpiresAt: Instant,
    /** The enrollment's policy (schema minor 1). Null when absent, as in every minor 0 session. */
    val policy: SessionPolicy? = null,
    /** Whether the session lists the `commands` capability (schema minor 1). Enables nothing in this build. */
    val commandsListed: Boolean = false,
) : PacketData {
    /** Whether this session lets a client call [method] (README rule 11). */
    public fun allows(method: MobileMethod): Boolean = method.capability == null || method.capability in capabilities
}

/**
 * The eight run statuses, in the order of `runStatus` in packages/design/semantics.json. The
 * list is not this file's to extend: a test compares it with that file, and a ninth value on the
 * wire refuses the packet.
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

/** How much of a bounded collection a packet holds. Never inferred from its length. */
public enum class Completeness(public val wire: String) {
    COMPLETE("complete"),
    TRUNCATED("truncated"),
    OMITTED("omitted"),
}

public data class StepSummary(val stepRunId: String, val nodeId: String, val status: RunStatus, val updatedAt: Instant)

/** An artifact a run lists. The artifact read returns it only for this run and step. */
public data class ArtifactRef(val artifactId: String, val stepRunId: String, val mediaType: String, val revision: String)

public class RunSummary(
    public val runId: String,
    public val workflowId: String,
    public val status: RunStatus,
    /** The public projection of the run's title, never a launch variable or a prompt. */
    public val title: String,
    public val updatedAt: Instant,
    /** This run's own event position. Never compared with another run's. */
    public val observedSeq: Long,
    public val steps: List<StepSummary>,
    public val artifacts: List<ArtifactRef>,
    public val stepsCompleteness: Completeness,
    public val artifactsCompleteness: Completeness,
) {
    override fun toString(): String = "RunSummary(status=$status)"

    /** The same run with another position: for tests that model a new daemon boot. */
    public fun withObservedSeq(seq: Long): RunSummary =
        RunSummary(runId, workflowId, status, title, updatedAt, seq, steps, artifacts, stepsCompleteness, artifactsCompleteness)
}

public data class RunsPage(
    val items: List<RunSummary>,
    val nextCursor: String?,
    /** About the page of runs only; each run says how complete its own detail is. */
    val truncated: Boolean,
    /** The page no longer continues the one before it: drop the cursors and read page one. */
    val restartRequired: Boolean,
) : PacketData

/** The attention sources this build renders in full. Any other source renders generically. */
public enum class AttentionSource(public val wire: String) {
    GATE("gate"),
    PERMISSION("permission"),
    FAILURE("failure"),
}

public enum class AttentionLifetime(public val wire: String) {
    DURABLE("durable"),
    LIVE("live"),
}

public enum class AttentionState(public val wire: String) {
    PENDING("pending"),
    ANSWERED("answered"),
    EXPIRED("expired"),
}

public enum class OwnerAvailability(public val wire: String) {
    AVAILABLE("available"),
    UNAVAILABLE("unavailable"),
    UNKNOWN("unknown"),
}

/**
 * One row of the attention page. Every row has a run, a lifetime, a state and a time, which are
 * common to every source, so an answered or expired row never reads as waiting.
 */
public sealed interface AttentionRow {
    public val runId: String
    public val lifetime: AttentionLifetime
    public val state: AttentionState
    public val openedAt: Instant
}

/** What waits on a person, as a viewer sees it: no options, no answer value, nothing to act on. */
public class AttentionItem(
    public val source: AttentionSource,
    override val runId: String,
    public val stepRunId: String?,
    /** A human-input id, not a Request id. */
    public val requestId: String?,
    override val lifetime: AttentionLifetime,
    override val state: AttentionState,
    public val summary: String,
    override val openedAt: Instant,
    public val owner: OwnerAvailability,
    public val evidenceCompleteness: Completeness,
    /** Artifacts of [runId] this item cites. The artifact read must still match one of them. */
    public val evidenceArtifactIds: List<String>,
) : AttentionRow {
    override fun toString(): String = "AttentionItem(source=$source, lifetime=$lifetime, state=$state)"
}

/**
 * A row whose `source` this build does not know (`MobileGenericAttentionItem`): enough to say
 * that something on [runId] waits on the desktop (or was answered, or expired), and nothing whose
 * meaning that source defines. The source name itself is an untrusted word, never shown.
 */
public class GenericAttentionItem(
    public val source: String,
    override val runId: String,
    override val lifetime: AttentionLifetime,
    override val state: AttentionState,
    override val openedAt: Instant,
) : AttentionRow {
    override fun toString(): String = "GenericAttentionItem(lifetime=$lifetime, state=$state)"
}

public data class AttentionPage(
    val items: List<AttentionRow>,
    /** The daemon's one count of what waits on a person. Never tallied from [items]. */
    val waiting: Long,
    val nextCursor: String?,
    val truncated: Boolean,
) : PacketData

public enum class ArtifactState(public val wire: String) {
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
    public val revision: String,
    public val mediaType: String,
    public val state: ArtifactState,
    /** Present exactly when [state] is [ArtifactState.AVAILABLE]. */
    public val text: String?,
    public val truncated: Boolean,
) : PacketData {
    override fun toString(): String = "ArtifactData(state=$state, truncated=$truncated)"
}

/** What a `mobile.invalidated` notification names: reread it, or one run of it. */
public enum class InvalidatedCollection(public val wire: String) {
    RUNS("runs"),
    ATTENTION("attention"),
    SESSION("session"),
}

/**
 * The params of `mobile.invalidated`: a hint to read again. It carries no content. [seq] is one
 * run's source event position, so it comes only with [runId], and [runId] narrows only
 * [InvalidatedCollection.RUNS] or [InvalidatedCollection.ATTENTION].
 */
public data class Invalidation(
    val collection: InvalidatedCollection,
    val runId: String?,
    val seq: Long?,
    /** A sanitized word for logs and tests (`changed`, `live-expired`, `policy`). Never shown. */
    val reason: String,
)
