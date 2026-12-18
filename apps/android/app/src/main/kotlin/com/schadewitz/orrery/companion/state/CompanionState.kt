// Everything the read-only screens can show, held in one immutable value.
package com.schadewitz.orrery.companion.state

import com.schadewitz.orrery.companion.wire.ArtifactData
import com.schadewitz.orrery.companion.wire.AttentionRow
import com.schadewitz.orrery.companion.wire.Capability
import com.schadewitz.orrery.companion.wire.ConnectionData
import com.schadewitz.orrery.companion.wire.PacketContext
import com.schadewitz.orrery.companion.wire.ReadResource
import com.schadewitz.orrery.companion.wire.RunSummary
import com.schadewitz.orrery.companion.wire.RunVisibility
import com.schadewitz.orrery.companion.wire.TrustedEnrollment
import com.schadewitz.orrery.companion.wire.Version
import java.time.Instant

/**
 * The state behind every screen. It is built only by [deliver] and the lifecycle functions in
 * Reducer.kt, from replies that passed the decoder and the identity check, notifications that
 * passed the decoder, and the client's own local events, so a screen never sees a packet directly. There is no write state: nothing here can approve, launch, cancel or
 * resume anything.
 *
 * Time is two clocks, kept apart as the contract asks: [now] is the device's monotonic seconds,
 * used only for local freshness and cache expiry; every `asOf` is the server's observation time,
 * shown to the reader and never used as authority.
 */
data class CompanionState(
    /** The enrollment this phone trusts, or null before pairing: then nothing may be shown. */
    val trusted: TrustedEnrollment?,
    /** True for fixture playback, which every screen labels "Synthetic preview". */
    val synthetic: Boolean,
    /** The client's read generation. An answer from an older generation is late, and dropped. */
    val generation: Long = 1,
    /** Monotonic seconds since this state began. */
    val now: Long = 0,
    val session: SessionView? = null,
    val access: Access = Access.OPEN,
    val connection: ConnectionData? = null,
    val runs: Section<RunSummary>? = null,
    /** The attention page as last read: every row, answered and expired ones included. */
    val attention: Section<AttentionRow>? = null,
    /**
     * Artifact text, memory only, keyed by the run, step and artifact that authorized it, and
     * bound to the daemon boot it was read under. Ids can repeat across boots, so a body is shown
     * only for the boot it came from (see [runDetail]); a boot change discards every body.
     */
    val artifacts: Map<ArtifactKey, HeldArtifact> = emptyMap(),
    /** The highest sequence an invalidation hint named, per run. Never compared across runs. */
    val hintedSeq: Map<String, Long> = emptyMap(),
    /** The last read that failed, sanitized to a category. Cleared by the next successful read. */
    val failure: Failure? = null,
    /**
     * A reply reported a policy revision the verified session does not hold. The old policy's
     * rows and bodies are already gone and its generation is closed; until a new session read
     * verifies, nothing but a session (or an error that purges) is applied.
     */
    val rediscovering: Boolean = false,
    /**
     * The reads begun in this generation and not yet answered, by ticket, with what each reads.
     * A reply is applied only on an open ticket for the resource it answers, and closes it; a
     * duplicate, or a reply for another resource, changes nothing. A new generation cancels them.
     */
    val outstanding: Map<String, ReadResource> = emptyMap(),
    /**
     * Whether the app is in the foreground. Only a foregrounded app with a verified session
     * schedules the periodic reread ([PERIODIC_REREAD_SECONDS]); a backgrounded one reads nothing.
     */
    val foregrounded: Boolean = true,
) {
    override fun toString(): String =
        "CompanionState(generation=$generation, access=$access, rediscovering=$rediscovering, failure=$failure, outstanding=${outstanding.size}, foregrounded=$foregrounded)"
}

/** What the verified session says this phone may read. */
data class SessionView(
    val context: PacketContext,
    val schema: Version,
    val protocol: Version,
    val capabilities: Set<Capability>,
    val visibility: RunVisibility,
    val asOf: Instant,
)

/** Which artifact a body belongs to: the run and step that list it, and its id. */
data class ArtifactKey(val runId: String, val stepRunId: String, val artifactId: String)

/** An artifact body as read, and the daemon boot ([PacketContext.instanceId]) that sent it. */
data class HeldArtifact(val body: ArtifactData, val instanceId: String) {
    override fun toString(): String = "HeldArtifact(state=${body.state})"
}

/**
 * One collection as last read. [invalidated] means something newer is known to exist: the rows
 * are still the last observed ones, and the screen says so until a read replaces them.
 */
data class Section<T>(
    val items: List<T>,
    val asOf: Instant,
    /** [CompanionState.now] when this page arrived. */
    val receivedAt: Long,
    /** More rows exist than were read: never presented as the whole list. */
    val partial: Boolean,
    val invalidated: Boolean = false,
    /**
     * The daemon boot these rows were observed in. A run's `observedSeq` restarts with each boot,
     * so a held row is compared with an incoming row or hint only when both come from this boot.
     */
    val instanceId: String? = null,
) {
    override fun toString(): String = "Section(size=${items.size}, partial=$partial, invalidated=$invalidated)"
}

/** Whether protected content may be shown at all. Anything but [OPEN] purges it. */
enum class Access {
    OPEN,

    /** The enrollment was revoked. Recovery is a new enrollment from the desktop. */
    REVOKED,

    /** The server refused the read. Whether the resource exists is not revealed. */
    DENIED,

    /** A packet named another workspace, person or enrollment. It was blocked before display. */
    IDENTITY_MISMATCH,
}

/** A read that failed, as a fixed category: never a server message, path or packet value. */
data class Failure(val kind: FailureKind, val retryable: Boolean)

enum class FailureKind {
    UNAVAILABLE,
    MALFORMED,
    TOO_LARGE,
    CAPABILITY_MISSING,

    /** The daemon speaks a schema or protocol major this app does not read. */
    INCOMPATIBLE,
}

/** Proposed UI policy (contract.md, recovery step 5): quiet data is stale after this. */
const val QUIET_STALE_SECONDS: Long = 60

/**
 * While foregrounded with a verified session, a collection held this long after local receipt is
 * marked due for a reread (#2112). The daemon's watch intake drops notifications silently past its
 * bound (#2070), so no hint is a promise that nothing changed: a periodic reread picks up a change
 * whose notification was dropped. It equals [QUIET_STALE_SECONDS], so the mark changes nothing on
 * screen: data that is due for a reread is already shown as last observed. The client's scheduler
 * adds its own jitter and stays within the per-enrollment rate limits; this model only says what
 * is due ([rereadsDue]).
 */
const val PERIODIC_REREAD_SECONDS: Long = QUIET_STALE_SECONDS

/** Summaries expire this long after local receipt; a failed read never extends it. */
const val SUMMARY_TTL_SECONDS: Long = 15 * 60

/** More invalidation hints than this while reads are pending force a full refresh. */
const val HINT_BUFFER: Long = 100
