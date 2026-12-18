// Fixture playback: the shared synthetic packets, notifications, local events, cases and scenarios.
package com.schadewitz.orrery.companion.wire

/** One thing a client receives, as the reducer takes it. */
public sealed interface Delivery {
    /** The answer to a `mobile.*` read: a packet, or the refusal of its body. */
    public data class Reply(val decoded: Decoded<Packet>) : Delivery

    /** A `mobile.invalidated` notification, or the refusal of its frame. */
    public data class Notification(val decoded: Decoded<Invalidation>) : Delivery

    /** Something the client's own transport reports: the connection, or a sanitized failure. */
    public data class Local(val event: LocalEvent) : Delivery
}

/**
 * The shared contract fixtures in `packages/protocol/fixtures/mobile-v1` (`packets.json`,
 * `notifications.json`, `local.json`, `cases.json`, `scenarios.json`), resolved the way its README
 * describes: a case is a deep copy of its base with its changes applied in order, a `raw` change
 * is spliced into the serialized body verbatim, and `bytePrefix` goes in front of the bytes. Every
 * packet and notification, case or not, is then decoded from those bytes by [PacketDecoder] or
 * [InvalidationDecoder], so playback is held to the same rules as the network path will be.
 *
 * This exists for fixture playback and tests, which every screen labels "Synthetic preview".
 * Nothing on the network path uses it.
 */
public class FixtureCatalog private constructor(
    private val packets: Map<String, JsonValue>,
    private val notifications: Map<String, JsonValue>,
    private val local: Map<String, JsonValue>,
    private val cases: Map<String, Case>,
    /** The ordered deliveries and lifecycle events from `scenarios.json`. */
    public val scenarios: List<Scenario>,
) {
    /** Every fixture and case id this catalog can resolve. */
    public val ids: Set<String> get() = packets.keys + notifications.keys + local.keys + cases.keys

    /** The case ids, in file order. */
    public val caseIds: List<String> get() = cases.keys.toList()

    /** Whether [id] (a fixture or a case) is a reply packet, a notification, or a local event. */
    public fun kindOf(id: String): FixtureKind? =
        when (val base = cases[id]?.base ?: id) {
            in packets -> FixtureKind.PACKET
            in notifications -> FixtureKind.NOTIFICATION
            in local -> FixtureKind.LOCAL
            else -> null
        }

    /** The fixture or case with this id, decoded; null when the catalog has no such id. */
    public fun decode(id: String): Delivery? = decode(id, emptyList())

    /** What a scenario's `deliver` step sends: its fixture or case, with the step's own changes applied. */
    public fun decode(step: ScenarioStep.Deliver): Delivery? = decode(step.fixture, step.changes)

    /**
     * The fixture or case with this id, with [changes] applied after the case's own, then decoded
     * like any other delivery; null when the catalog has no such id.
     */
    public fun decode(id: String, changes: List<FixtureChange>): Delivery? {
        val extra = changes.map(::change)
        return when (kindOf(id)) {
            FixtureKind.PACKET -> bytes(id, extra)?.let { Delivery.Reply(PacketDecoder.decode(it)) }
            FixtureKind.NOTIFICATION -> bytes(id, extra)?.let { Delivery.Notification(InvalidationDecoder.decode(it)) }
            FixtureKind.LOCAL -> value(id, extra)?.let(LocalEvents::parse)?.let(Delivery::Local)
            null -> null
        }
    }

    /**
     * The bytes a consumer decodes for a packet or notification fixture or case: the base with
     * the changes applied, serialized, each `raw` text in place, and `bytePrefix` in front.
     * Null for an unknown id or a local event, which has no bytes.
     */
    public fun bytes(id: String): ByteArray? = bytes(id, emptyList())

    private fun bytes(id: String, extra: List<Change>): ByteArray? {
        if (kindOf(id) == FixtureKind.LOCAL) return null
        val case = cases[id]
        val value = value(id, extra) ?: return null
        var text = JsonWriter.write(value)
        case?.changes?.forEachIndexed { index, change ->
            if (change.raw != null) text = text.replace(JsonWriter.write(JsonValue.Str(rawMarker(index))), change.raw)
        }
        return (case?.prefix ?: ByteArray(0)) + text.toByteArray(Charsets.UTF_8)
    }

    /**
     * The base with the case's changes applied, then [extra] (a scenario step's, which has no
     * `raw`); a `raw` change leaves a marker string for [bytes].
     */
    private fun value(id: String, extra: List<Change>): JsonValue? {
        val resolved = (packets[id] ?: notifications[id] ?: local[id]) ?: caseValue(id) ?: return null
        return extra.fold(resolved) { value, change -> FixturePatch.apply(value, change.pointer, if (change.remove) null else change.value) }
    }

    private fun caseValue(id: String): JsonValue? {
        val case = cases[id] ?: return null
        val base = packets[case.base] ?: notifications[case.base] ?: local[case.base] ?: return null
        return case.changes.foldIndexed(base) { index, value, change ->
            val replacement =
                when {
                    change.remove -> null
                    change.raw != null -> JsonValue.Str(rawMarker(index))
                    else -> change.value
                }
            FixturePatch.apply(value, change.pointer, replacement)
        }
    }

    private class Case(val base: String, val changes: List<Change>, val prefix: ByteArray)

    private class Change(val pointer: List<String>, val value: JsonValue?, val raw: String?, val remove: Boolean)

    private fun change(step: FixtureChange): Change =
        Change(
            pointer = pointer(step.path),
            value = step.json?.let { parse(it.toByteArray(Charsets.UTF_8)) },
            raw = null,
            remove = step.json == null,
        )

    public companion object {
        /** Fixture files hold packets inside cases, so they nest deeper than one packet may. */
        private const val FIXTURE_FILE_DEPTH = 64

        /** A string no fixture holds, standing in for a `raw` change until the case is serialized. */
        private fun rawMarker(index: Int) = "@@mobile-v1-raw-$index@@"

        /**
         * @param packets the bytes of `packets.json`.
         * @param notifications the bytes of `notifications.json`, or null for none.
         * @param local the bytes of `local.json`, or null for none.
         * @param cases the bytes of `cases.json`, or null to resolve the fixtures alone.
         * @param scenarios the bytes of `scenarios.json`, or null for none.
         * @throws IllegalArgumentException when a file is not in the fixture shape.
         */
        public fun load(
            packets: ByteArray,
            notifications: ByteArray? = null,
            local: ByteArray? = null,
            cases: ByteArray? = null,
            scenarios: ByteArray? = null,
        ): FixtureCatalog =
            try {
                FixtureCatalog(
                    packets = obj(parse(packets)).members,
                    notifications = notifications?.let { obj(parse(it)).members }.orEmpty(),
                    local = local?.let { obj(parse(it)).members }.orEmpty(),
                    cases = cases?.let { parseCases(parse(it)) }.orEmpty(),
                    scenarios = scenarios?.let { parseScenarios(parse(it)) }.orEmpty(),
                )
            } catch (refused: WireRejected) {
                throw IllegalArgumentException("fixture file refused: ${refused.reason.wire}")
            }

        private fun parse(bytes: ByteArray): JsonValue = StrictJson.parse(bytes, maxDepth = FIXTURE_FILE_DEPTH)

        private fun pointer(path: String): List<String> = path.split('/').drop(1).map { it.replace("~1", "/").replace("~0", "~") }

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
                                val raw = c["raw"]?.let { str(it) }
                                require(remove || raw != null || c["value"] != null) { "case change without a value" }
                                Change(
                                    pointer = pointer(str(c["path"])),
                                    value = c["value"],
                                    raw = raw,
                                    remove = remove,
                                )
                            },
                        prefix = members["bytePrefix"]?.let { hex(str(it)) } ?: ByteArray(0),
                    )
            }

        private fun hex(text: String): ByteArray {
            require(text.length % 2 == 0 && text.all { it in '0'..'9' || it in 'a'..'f' }) { "bytePrefix is not lowercase hex" }
            return ByteArray(text.length / 2) { text.substring(it * 2, it * 2 + 2).toInt(16).toByte() }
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
                "deliver" ->
                    ScenarioStep.Deliver(
                        str(members["fixture"]),
                        str(members["ticket"]),
                        long(members["generation"]),
                        changes = members["changes"]?.let { stepChanges(it) }.orEmpty(),
                    )
                "begin-read" ->
                    ScenarioStep.BeginRead(
                        str(members["ticket"]),
                        long(members["generation"]),
                        resource = members["resource"]?.let { ReadResource.parse(str(it)) },
                    )
                "background" -> ScenarioStep.Background
                "foreground" -> ScenarioStep.Foreground(long(members["generation"]))
                "advance-monotonic-seconds" -> ScenarioStep.AdvanceSeconds(long(members["seconds"]))
                "notification-hint" -> ScenarioStep.NotificationHint(str(members["route"]))
                "invalidation-burst" -> ScenarioStep.InvalidationBurst(long(members["count"]))
                else -> throw IllegalArgumentException("unknown scenario event $event")
            }

        /** A step's `changes`, in the shape `cases.json` uses: `path`, then `value` or `remove`. */
        private fun stepChanges(value: JsonValue): List<FixtureChange> =
            arr(value).items.map { change ->
                val c = obj(change).members
                val remove = (c["remove"] as? JsonValue.Bool)?.value == true
                require(c["raw"] == null) { "a scenario step's change has no raw form" }
                val json = c["value"]?.let(JsonWriter::write)
                require(remove != (json != null)) { "a scenario step's change needs a value or remove" }
                FixtureChange(str(c["path"]), json)
            }

        private fun obj(value: JsonValue?): JsonValue.Obj = value as? JsonValue.Obj ?: throw IllegalArgumentException("expected an object")

        private fun arr(value: JsonValue?): JsonValue.Arr = value as? JsonValue.Arr ?: throw IllegalArgumentException("expected an array")

        private fun str(value: JsonValue?): String = (value as? JsonValue.Str)?.value ?: throw IllegalArgumentException("expected a string")

        private fun long(value: JsonValue?): Long = Integers.exact(value) ?: throw IllegalArgumentException("expected an integer")
    }
}

/** Which file a fixture id, or a case's base, comes from. */
public enum class FixtureKind {
    PACKET,
    NOTIFICATION,
    LOCAL,
}

/** One scenario from `scenarios.json`: what a harness delivers, and what it should then show. */
public data class Scenario(val id: String, val steps: List<ScenarioStep>, val expected: List<String>)

/**
 * A scenario step. `ticket` and `generation` model the client's own request ordering, never
 * server authority: a delivery from an older generation than the client's current one is late.
 */
public sealed interface ScenarioStep {
    /**
     * A fixture or case arrives as the answer to the read [ticket] began, with [changes] applied
     * to it first (the step's `changes`, which vary one reply without a case of its own).
     */
    public data class Deliver(
        val fixture: String,
        val ticket: String,
        val generation: Long,
        val changes: List<FixtureChange> = emptyList(),
    ) : ScenarioStep

    /**
     * The client starts a read. [resource] is what the ticket reads; null means the resource of
     * the first reply the scenario delivers on it.
     */
    public data class BeginRead(val ticket: String, val generation: Long, val resource: ReadResource? = null) : ScenarioStep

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

/**
 * One change a scenario step makes to the fixture it delivers: set the value at [path] (a JSON
 * Pointer) to [json], the value's JSON text, or remove it when [json] is null.
 */
public data class FixtureChange(val path: String, val json: String?)

/**
 * What a read asks for, and so which replies may answer it. A reply on a ticket for another
 * resource is dropped, and the ticket stays open for its own reply.
 */
public enum class ReadResource(public val wire: String) {
    SESSION("session"),
    RUNS("runs"),
    ATTENTION("attention"),
    ARTIFACT("artifact"),
    ;

    public companion object {
        /** The resource a packet of this kind answers. */
        public fun of(kind: PacketKind): ReadResource =
            when (kind) {
                PacketKind.SESSION -> SESSION
                PacketKind.RUNS -> RUNS
                PacketKind.ATTENTION -> ATTENTION
                PacketKind.ARTIFACT -> ARTIFACT
            }

        /** A scenario step's `resource`: `session`, `runs` or `attention`. */
        internal fun parse(text: String): ReadResource =
            entries.firstOrNull { it.wire == text && it != ARTIFACT } ?: throw IllegalArgumentException("unknown read resource $text")
    }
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
                val index = head.toIntOrNull() ?: throw IllegalArgumentException("pointer names no index")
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

/** Serializes a parsed value back to JSON text. Number tokens are written exactly as they were read. */
internal object JsonWriter {
    fun write(value: JsonValue): String = StringBuilder().also { write(value, it) }.toString()

    private fun write(value: JsonValue, out: StringBuilder) {
        when (value) {
            JsonValue.Null -> out.append("null")
            is JsonValue.Bool -> out.append(value.value)
            is JsonValue.Num -> out.append(value.token)
            is JsonValue.Str -> string(value.value, out)
            is JsonValue.Arr -> {
                out.append('[')
                value.items.forEachIndexed { index, item ->
                    if (index > 0) out.append(',')
                    write(item, out)
                }
                out.append(']')
            }
            is JsonValue.Obj -> {
                out.append('{')
                var first = true
                for ((key, member) in value.members) {
                    if (!first) out.append(',')
                    first = false
                    string(key, out)
                    out.append(':')
                    write(member, out)
                }
                out.append('}')
            }
        }
    }

    private fun string(text: String, out: StringBuilder) {
        out.append('"')
        for (c in text) {
            when {
                c == '"' -> out.append("\\\"")
                c == '\\' -> out.append("\\\\")
                c < ' ' -> out.append("\\u%04x".format(c.code))
                else -> out.append(c)
            }
        }
        out.append('"')
    }
}
