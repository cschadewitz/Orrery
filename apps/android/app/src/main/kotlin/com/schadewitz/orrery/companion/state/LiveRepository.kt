// The connected repository: the session driver's reads, applied by the same reducer fixture playback uses.
package com.schadewitz.orrery.companion.state

import com.schadewitz.orrery.companion.client.SessionDriver
import com.schadewitz.orrery.companion.client.SessionSink
import com.schadewitz.orrery.companion.client.SinkStatus
import com.schadewitz.orrery.companion.client.StoredEnrollment
import com.schadewitz.orrery.companion.wire.Delivery
import com.schadewitz.orrery.companion.wire.ReadResource
import com.schadewitz.orrery.companion.wire.TrustedEnrollment
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

/**
 * The [CompanionRepository] of a paired phone. It is the [SessionSink] a [SessionDriver] writes
 * into: every reply, failure, notification and connection event goes through [deliver] and the
 * lifecycle functions of Reducer.kt, exactly as fixture playback delivers them, so the screens
 * cannot tell the two apart except by the "Synthetic preview" label, which this never sets.
 *
 * The driver calls the sink from its own thread; the state is one [MutableStateFlow] changed only
 * by atomic [update]s, so the screens always collect a whole state.
 */
class LiveRepository(enrollment: StoredEnrollment) : CompanionRepository, SessionSink {
    private val mutableState =
        MutableStateFlow(
            CompanionState(
                trusted = TrustedEnrollment(enrollment.workspaceId, enrollment.principalId, enrollment.enrollmentId),
                synthetic = false,
            ),
        )

    override val state: StateFlow<CompanionState> = mutableState.asStateFlow()

    /** The driver that reads for this repository. Set once, right after both exist. */
    @Volatile var driver: SessionDriver? = null

    /** Milliseconds the driver reported that do not make a whole second yet. */
    private var pendingMillis = 0L

    override fun refresh() {
        driver?.retry()
    }

    override fun beginRead(ticket: String, resource: ReadResource): Long {
        var generation = 0L
        mutableState.update { state ->
            generation = state.generation
            state.beginRead(ticket, resource, state.generation)
        }
        return generation
    }

    override fun deliver(delivery: Delivery, generation: Long, ticket: String) {
        mutableState.update { it.deliver(delivery, generation, ticket) }
    }

    override fun notify(delivery: Delivery) {
        mutableState.update { it.deliver(delivery, it.generation) }
    }

    override fun foreground() {
        mutableState.update { it.foreground(it.generation + 1) }
    }

    override fun background() {
        mutableState.update { it.background() }
    }

    @Synchronized
    override fun advance(millis: Long) {
        val total = pendingMillis + millis
        val seconds = total / 1000
        pendingMillis = total % 1000
        if (seconds > 0) mutableState.update { it.advance(seconds) }
    }

    override fun status(): SinkStatus {
        val state = mutableState.value
        val session = state.session
        return SinkStatus(
            session = session?.context,
            capabilities = session?.capabilities.orEmpty(),
            needsSession = state.rediscovering,
            blocked =
                when (state.access) {
                    Access.OPEN -> null
                    Access.REVOKED -> SinkStatus.Blocked.REVOKED
                    Access.DENIED -> SinkStatus.Blocked.DENIED
                    Access.IDENTITY_MISMATCH -> SinkStatus.Blocked.IDENTITY_MISMATCH
                },
            due = state.rereadsDue(),
        )
    }
}
