// Where the screens get their state: fixture playback today, the mobile.* read client later.
package com.schadewitz.orrery.companion.state

import com.schadewitz.orrery.companion.wire.Decoded
import com.schadewitz.orrery.companion.wire.Delivery
import com.schadewitz.orrery.companion.wire.FixtureCatalog
import com.schadewitz.orrery.companion.wire.Packet
import com.schadewitz.orrery.companion.wire.Scenario
import com.schadewitz.orrery.companion.wire.ScenarioStep
import com.schadewitz.orrery.companion.wire.TrustedEnrollment
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * The one seam between the screens and a source of packets. The screens collect [state] and may
 * ask for [refresh], which is a read; there is no method that writes. The connected client for the
 * `mobile.*` methods (#472) implements this and feeds the same reducer, so nothing above it
 * changes when it lands.
 */
interface CompanionRepository {
    val state: StateFlow<CompanionState>

    /** Read again. With navigating, the only thing the app asks of its source. */
    fun refresh()
}

/** The repository for a build that holds no pairing and no fixtures: it shows that, and nothing else. */
class UnpairedRepository : CompanionRepository {
    override val state: StateFlow<CompanionState> = MutableStateFlow(CompanionState(trusted = null, synthetic = false))

    override fun refresh() = Unit
}

/**
 * Plays the shared synthetic scenarios through the reducer, exactly as a connected client will
 * deliver replies, notifications and its own local events: same decoders, same identity check,
 * same late-answer rule. Its state is always
 * marked synthetic, and every screen says "Synthetic preview".
 */
class FixturePlayback(private val catalog: FixtureCatalog, scenarioId: String = DEFAULT_SCENARIO) : CompanionRepository {
    /** The scenarios this catalog can play, by id. */
    val scenarios: List<String> = catalog.scenarios.map { it.id }

    private val current = MutableStateFlow(scenarioId.takeIf { it in scenarios } ?: scenarios.firstOrNull().orEmpty())

    /** The scenario on screen. Choosing one is local; it reads nothing. */
    val scenario: StateFlow<String> = current.asStateFlow()

    private val mutableState = MutableStateFlow(play(catalog, current.value))

    override val state: StateFlow<CompanionState> = mutableState.asStateFlow()

    fun select(id: String) {
        if (id !in scenarios) return
        current.value = id
        refresh()
    }

    override fun refresh() {
        mutableState.value = play(catalog, current.value)
    }

    companion object {
        const val DEFAULT_SCENARIO: String = "happy-read"

        /** The fixtures stand in for a pairing record: the enrollment the `session` packet names. */
        fun trustedEnrollment(catalog: FixtureCatalog): TrustedEnrollment? {
            val reply = (catalog.decode("session") as? Delivery.Reply)?.decoded as? Decoded.Accepted<Packet> ?: return null
            val context = reply.value.context
            return TrustedEnrollment(context.workspaceId, context.principalId, context.enrollmentId)
        }

        /** The state after every step of [scenarioId], from a fresh start. */
        fun play(catalog: FixtureCatalog, scenarioId: String): CompanionState {
            val start = CompanionState(trusted = trustedEnrollment(catalog), synthetic = true)
            val scenario: Scenario = catalog.scenarios.firstOrNull { it.id == scenarioId } ?: return start
            return scenario.steps.fold(start) { state, step -> state.step(catalog, step) }
        }

        private fun CompanionState.step(catalog: FixtureCatalog, step: ScenarioStep): CompanionState =
            when (step) {
                is ScenarioStep.Deliver -> catalog.decode(step.fixture)?.let { deliver(it, step.generation) } ?: this
                is ScenarioStep.BeginRead -> beginRead(step.generation)
                ScenarioStep.Background -> background()
                is ScenarioStep.Foreground -> foreground(step.generation)
                is ScenarioStep.AdvanceSeconds -> advance(step.seconds)
                // A notification is an untrusted hint: at most it prompts a read. It shows nothing.
                is ScenarioStep.NotificationHint -> this
                is ScenarioStep.InvalidationBurst -> hints(step.count)
            }
    }
}
