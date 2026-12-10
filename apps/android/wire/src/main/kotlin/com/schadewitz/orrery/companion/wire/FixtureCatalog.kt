// Fixture playback: the shared synthetic packets, their named case variants and the scenarios.
package com.schadewitz.orrery.companion.wire

/**
 * The shared contract fixtures (`packets.json`, `cases.json`, `scenarios.json`), resolved the way
 * the fixture README describes: a case is a deep copy of its base packet with its changes applied
 * in order. Every packet or case still goes through [PacketDecoder], so playback is held to the
 * same rules as the network path will be.
 *
 * This exists for fixture playback and tests, which every screen labels "Synthetic preview".
 * Nothing on the network path uses it.
 */
public class FixtureCatalog private constructor(
    private val packets: Map<String, JsonValue>,
    private val cases: Map<String, Case>,
    /** The ordered deliveries and lifecycle events from `scenarios.json`. */
    public val scenarios: List<Scenario>,
) {
    /** Every packet and case id this catalog can resolve. */
    public val ids: Set<String> get() = packets.keys + cases.keys

    /** The packet or case with this id, decoded; null when the catalog has no such id. */
    public fun decode(id: String): Decoded? = resolve(id)?.let(PacketDecoder::decodeValue)

    private fun resolve(id: String): JsonValue? {
        packets[id]?.let { return it }
        val case = cases[id] ?: return null
        val base = packets[case.base] ?: return null
        return case.changes.fold(base) { value, change -> FixturePatch.apply(value, change.pointer, change.value) }
    }

    private class Case(val base: String, val changes: List<Change>)

    private class Change(val pointer: List<String>, val value: JsonValue?)

    public companion object {
        /**
         * @param packets the bytes of `packets.json`.
         * @param cases the bytes of `cases.json`, or null to resolve packets alone.
         * @param scenarios the bytes of `scenarios.json`, or null for none.
         * @throws IllegalArgumentException when a file is not in the fixture shape.
         */
        public fun load(packets: ByteArray, cases: ByteArray? = null, scenarios: ByteArray? = null): FixtureCatalog =
            try {
                FixtureCatalog(
                    packets = obj(StrictJson.parse(packets)).members,
                    cases = cases?.let { parseCases(StrictJson.parse(it)) }.orEmpty(),
                    scenarios = scenarios?.let { parseScenarios(StrictJson.parse(it)) }.orEmpty(),
                )
            } catch (refused: WireRejected) {
                throw IllegalArgumentException("fixture file refused: ${refused.reason}")
            }

        private fun parseCases(root: JsonValue): Map<String, Case> =
            arr(root).items.associate { item ->
                val members = obj(item).members
                str(members["id"]) to
                    Case(
                        base = str(members["base"]),
                        changes =
                            arr(members["changes"]).items.map { change ->
                                val c = obj(change).members
                                val remove = (c["remove"] as? JsonValue.Bool)?.value == true
                                Change(
                                    pointer = str(c["path"]).split('/').drop(1),
                                    value = if (remove) null else requireNotNull(c["value"]) { "case change without a value" },
                                )
                            },
                    )
            }

        private fun parseScenarios(root: JsonValue): List<Scenario> =
            arr(root).items.map { item ->
                val members = obj(item).members
                Scenario(
                    id = str(members["id"]),
                    steps = arr(members["steps"]).items.map { step(obj(it).members) },
                    expected = arr(members["expected"]).items.map { str(it) },
                )
            }

        private fun step(members: Map<String, JsonValue>): ScenarioStep =
            when (val event = str(members["event"])) {
                "deliver" -> ScenarioStep.Deliver(str(members["fixture"]), str(members["ticket"]), long(members["generation"]))
                "begin-read" -> ScenarioStep.BeginRead(str(members["ticket"]), long(members["generation"]))
                "background" -> ScenarioStep.Background
                "foreground" -> ScenarioStep.Foreground(long(members["generation"]))
                "advance-monotonic-seconds" -> ScenarioStep.AdvanceSeconds(long(members["seconds"]))
                "notification-hint" -> ScenarioStep.NotificationHint(str(members["route"]))
                "invalidation-burst" -> ScenarioStep.InvalidationBurst(long(members["count"]))
                else -> throw IllegalArgumentException("unknown scenario event $event")
            }

        private fun obj(value: JsonValue?): JsonValue.Obj = value as? JsonValue.Obj ?: throw IllegalArgumentException("expected an object")

        private fun arr(value: JsonValue?): JsonValue.Arr = value as? JsonValue.Arr ?: throw IllegalArgumentException("expected an array")

        private fun str(value: JsonValue?): String = (value as? JsonValue.Str)?.value ?: throw IllegalArgumentException("expected a string")

        private fun long(value: JsonValue?): Long =
            (value as? JsonValue.Num)?.value?.longValueExact() ?: throw IllegalArgumentException("expected an integer")
    }
}

/** One scenario from `scenarios.json`: what a harness delivers, and what it should then show. */
public data class Scenario(val id: String, val steps: List<ScenarioStep>, val expected: List<String>)

/**
 * A scenario step. `ticket` and `generation` model the client's own request ordering, never
 * server authority: a delivery from an older generation than the client's current one is late.
 */
public sealed interface ScenarioStep {
    /** A packet or case arrives as the answer to the read [ticket] began. */
    public data class Deliver(val fixture: String, val ticket: String, val generation: Long) : ScenarioStep

    /** The client starts a read. */
    public data class BeginRead(val ticket: String, val generation: Long) : ScenarioStep

    /** The app leaves the foreground. */
    public data object Background : ScenarioStep

    /** The app returns to the foreground and starts a new generation of reads. */
    public data class Foreground(val generation: Long) : ScenarioStep

    /** The device's monotonic clock moves on with no read in between. */
    public data class AdvanceSeconds(val seconds: Long) : ScenarioStep

    /** A notification tap arrives naming [route]: an untrusted hint, never content or authority. */
    public data class NotificationHint(val route: String) : ScenarioStep

    /** [count] invalidation hints arrive while reads are pending. */
    public data class InvalidationBurst(val count: Long) : ScenarioStep
}

/** The fixture README's small patch dialect: set, or remove, the value at a JSON Pointer. */
internal object FixturePatch {
    /** Sets the value at [pointer] to [replacement], or removes it when [replacement] is null. */
    fun apply(value: JsonValue, pointer: List<String>, replacement: JsonValue?): JsonValue {
        require(pointer.isNotEmpty()) { "empty pointer" }
        val head = pointer.first()
        val rest = pointer.drop(1)
        return when (value) {
            is JsonValue.Obj -> {
                val members = LinkedHashMap(value.members)
                if (rest.isEmpty()) {
                    if (replacement == null) members.remove(head) else members[head] = replacement
                } else {
                    members[head] = apply(members[head] ?: throw IllegalArgumentException("pointer names no member"), rest, replacement)
                }
                JsonValue.Obj(members)
            }
            is JsonValue.Arr -> {
                val items = value.items.toMutableList()
                val index = head.toInt()
                if (rest.isEmpty()) {
                    if (replacement == null) items.removeAt(index) else items[index] = replacement
                } else {
                    items[index] = apply(items[index], rest, replacement)
                }
                JsonValue.Arr(items)
            }
            else -> throw IllegalArgumentException("pointer walks into a scalar")
        }
    }
}
