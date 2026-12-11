// What each screen shows, decided here in plain Kotlin so every state is tested without a device.
package com.schadewitz.orrery.companion.state

import com.schadewitz.orrery.companion.wire.ArtifactData
import com.schadewitz.orrery.companion.wire.ArtifactRef
import com.schadewitz.orrery.companion.wire.AttentionRow
import com.schadewitz.orrery.companion.wire.AttentionState
import com.schadewitz.orrery.companion.wire.Capability
import com.schadewitz.orrery.companion.wire.ConnectionData
import com.schadewitz.orrery.companion.wire.ConnectionState
import com.schadewitz.orrery.companion.wire.Freshness
import com.schadewitz.orrery.companion.wire.RunSummary
import java.time.Instant

/**
 * How current the rows on screen are. Never shown by colour alone: each has its own words.
 * A healthy connection does not make data current; only a recent read that nothing has
 * superseded does.
 */
enum class DataAge {
    CURRENT,

    /** Last observed: something newer may exist, or no read has succeeded for a while. */
    STALE,

    /** No connection. The rows are the last observed ones, with their time. */
    OFFLINE,
}

/** One list screen's content, or the one reason it has none. */
sealed interface Listing<out T> {
    /** This build holds no pairing. Nothing may be shown. */
    data object NotPaired : Listing<Nothing>

    /** Protected content was removed; [access] says why. Never shown as an empty list. */
    data class Blocked(val access: Access) : Listing<Nothing>

    /** The session does not offer this read. Other screens still work. */
    data object Unsupported : Listing<Nothing>

    /** A read is expected and nothing is held yet. Never shown as zero rows. */
    data object Loading : Listing<Nothing>

    /** Nothing is held and nothing can be read now: offline with no saved data, or a failed read. */
    data class NothingSaved(val offline: Boolean, val failure: Failure?) : Listing<Nothing>

    /**
     * Rows as last read. An empty [items] is a successful empty read, distinct from every case
     * above. [failure] is a later read that failed; the rows are kept, with their [asOf].
     */
    data class Shown<T>(
        val items: List<T>,
        val asOf: Instant,
        val age: DataAge,
        /** When the rows were last known good: the connection's last success, else the page's time. */
        val lastObserved: Instant,
        val partial: Boolean,
        val failure: Failure?,
    ) : Listing<T> {
        override fun toString(): String = "Shown(size=${items.size}, age=$age, partial=$partial, failure=$failure)"
    }
}

fun CompanionState.runsListing(): Listing<RunSummary> = listing(runs, Capability.RUNS) { it }

/**
 * Attention lists what is pending only: an answered or expired row is not waiting on anyone. A
 * row from a source this build does not know is listed too, as "open on desktop"; its state is
 * common to every source, so it is filtered the same way.
 */
fun CompanionState.attentionListing(): Listing<AttentionRow> =
    listing(attention, Capability.ATTENTION) { items -> items.filter { it.state == AttentionState.PENDING } }

private fun <T> CompanionState.listing(
    section: Section<T>?,
    capability: Capability,
    select: (List<T>) -> List<T>,
): Listing<T> {
    if (trusted == null) return Listing.NotPaired
    if (access != Access.OPEN) return Listing.Blocked(access)
    val session = session
    if (session != null && capability !in session.capabilities) return Listing.Unsupported
    if (section == null) {
        val offline = isOffline()
        return if (offline || failure != null) Listing.NothingSaved(offline, failure) else Listing.Loading
    }
    return Listing.Shown(
        items = select(section.items),
        asOf = section.asOf,
        age = ageOf(section),
        lastObserved = connection?.lastSuccessAt?.takeIf { isOffline() } ?: section.asOf,
        partial = section.partial,
        failure = failure,
    )
}

private fun CompanionState.isOffline(): Boolean = connection?.state == ConnectionState.DISCONNECTED

private fun CompanionState.ageOf(section: Section<*>): DataAge {
    if (isOffline()) return DataAge.OFFLINE
    val connection: ConnectionData? = connection
    val connectionCurrent = connection == null || (connection.state == ConnectionState.LIVE && connection.freshness == Freshness.FRESH)
    val quiet = now - section.receivedAt >= QUIET_STALE_SECONDS
    return if (section.invalidated || failure != null || !connectionCurrent || quiet) DataAge.STALE else DataAge.CURRENT
}

/** A run and what this phone may show about it, or the reason there is nothing. */
sealed interface RunDetailView {
    data class Shown(
        val run: RunSummary,
        val age: DataAge,
        val asOf: Instant,
        /** What waits on a person on this run, as last read. */
        val pending: List<AttentionRow>,
        /**
         * Each evidence reference the run lists, with its text if it has been read under the
         * verified session's boot and that session offers artifact reads; otherwise null.
         */
        val evidence: List<Pair<ArtifactRef, ArtifactData?>>,
        val failure: Failure?,
    ) : RunDetailView {
        override fun toString(): String = "RunDetailView.Shown(status=${run.status}, age=$age)"
    }

    /** The run is not in what was read, or no longer may be shown. Its existence is not implied. */
    data class Unavailable(val listing: Listing<RunSummary>) : RunDetailView
}

fun CompanionState.runDetail(runId: String): RunDetailView {
    val listing = runsListing()
    val shown = listing as? Listing.Shown ?: return RunDetailView.Unavailable(listing)
    val run = shown.items.firstOrNull { it.runId == runId } ?: return RunDetailView.Unavailable(listing)
    val pending = (attentionListing() as? Listing.Shown)?.items.orEmpty().filter { it.runId == runId }
    return RunDetailView.Shown(
        run = run,
        age = shown.age,
        asOf = shown.asOf,
        pending = pending,
        evidence = run.artifacts.map { it to artifactBody(ArtifactKey(run.runId, it.stepRunId, it.artifactId)) },
        failure = shown.failure,
    )
}

/**
 * The body held for [key], only if it may be shown beside the rows on screen now: the verified
 * session offers artifact reads, and the body, the session and the runs were all read under the
 * same daemon boot. Run, step and artifact ids can repeat across boots, so the key alone never
 * proves that a body belongs to the row it is shown with.
 */
private fun CompanionState.artifactBody(key: ArtifactKey): ArtifactData? {
    val session = session ?: return null
    if (Capability.ARTIFACT !in session.capabilities) return null
    val held = artifacts[key] ?: return null
    val boot = session.context.instanceId
    if (held.instanceId != boot || runs?.instanceId != boot) return null
    return held.body
}

/** The Connection screen: what this phone is connected to, and what it may read. */
data class ConnectionView(
    val paired: Boolean,
    val synthetic: Boolean,
    val access: Access,
    val connection: ConnectionData?,
    val session: SessionView?,
    /** The capabilities this session lists and this build knows, in a fixed order. */
    val capabilities: List<Capability>,
    val failure: Failure?,
)

fun CompanionState.connectionView(): ConnectionView =
    ConnectionView(
        paired = trusted != null,
        synthetic = synthetic,
        access = access,
        connection = connection,
        session = session,
        capabilities = Capability.entries.filter { session?.capabilities?.contains(it) == true },
        failure = failure,
    )
