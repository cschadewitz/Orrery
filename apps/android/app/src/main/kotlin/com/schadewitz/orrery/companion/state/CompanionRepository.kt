// Where the screens get their state: the live mobile.* client (LiveRepository) or fixture playback.
package com.schadewitz.orrery.companion.state

import com.schadewitz.orrery.companion.wire.Decoded
import com.schadewitz.orrery.companion.wire.Delivery
import com.schadewitz.orrery.companion.wire.FixtureCatalog
import com.schadewitz.orrery.companion.wire.Packet
import com.schadewitz.orrery.companion.wire.ReadResource
import com.schadewitz.orrery.companion.wire.Scenario
import com.schadewitz.orrery.companion.wire.ScenarioStep
import com.schadewitz.orrery.companion.wire.TrustedEnrollment
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * The one seam between the screens and a source of packets. The screens collect [state] and may
 * ask for [refresh], which is a read; there is no method that writes. [LiveRepository], fed by the
 * connected client for the `mobile.*` methods, and [FixturePlayback] both feed the same reducer,
 * so the screens cannot tell them apart but by the "Synthetic preview" label.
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
        fun play(catalog: FixtureCatalog, scenarioId: String): CompanionState =
            states(catalog, scenarioId).lastOrNull() ?: CompanionState(trusted = trustedEnrollment(catalog), synthetic = true)

        /**
         * The state after each step of [scenarioId], in order, from a fresh start; empty for an
         * unknown scenario.
         *
         * Every reply arrives on a ticket. A ticket a `begin-read` step names is opened only
         * there, for the step's `resource`, or else for the resource of the first reply the
         * scenario delivers on it. Any other ticket models a read the client began just before
         * its reply, in the generation the step names, for the resource that reply answers.
         */
        fun states(catalog: FixtureCatalog, scenarioId: String): List<CompanionState> {
            val scenario: Scenario = catalog.scenarios.firstOrNull { it.id == scenarioId } ?: return emptyList()
            val explicit = scenario.steps.filterIsInstance<ScenarioStep.BeginRead>().map { it.ticket }.toSet()
            val start = CompanionState(trusted = trustedEnrollment(catalog), synthetic = true)
            return scenario.steps.runningFold(start) { state, step -> state.step(catalog, scenario, explicit, step) }.drop(1)
        }

        private fun CompanionState.step(
            catalog: FixtureCatalog,
            scenario: Scenario,
            explicit: Set<String>,
            step: ScenarioStep,
        ): CompanionState =
            when (step) {
                is ScenarioStep.Deliver -> {
                    val delivery = catalog.decode(step)
                    if (delivery == null) {
                        this
                    } else {
                        val implicit =
                            answersARead(delivery) && step.ticket !in explicit && step.generation == generation && step.ticket !in outstanding
                        val ready = if (implicit) beginRead(step.ticket, resourceOf(delivery) ?: ReadResource.SESSION, step.generation) else this
                        ready.deliver(delivery, step.generation, step.ticket)
                    }
                }
                is ScenarioStep.BeginRead -> {
                    val resource =
                        step.resource
                            ?: scenario.steps
                                .filterIsInstance<ScenarioStep.Deliver>()
                                .firstOrNull { it.ticket == step.ticket }
                                ?.let { catalog.decode(it) }
                                ?.let(::resourceOf)
                            ?: ReadResource.SESSION
                    beginRead(step.ticket, resource, step.generation)
                }
                ScenarioStep.Background -> background()
                is ScenarioStep.Foreground -> foreground(step.generation)
                is ScenarioStep.AdvanceSeconds -> advance(step.seconds)
                // A notification is an untrusted hint: at most it prompts a read. It shows nothing.
                is ScenarioStep.NotificationHint -> this
                is ScenarioStep.InvalidationBurst -> hints(step.count)
            }
    }
}
