// Test support: reads the repository's canonical contract fixtures, never a copy.
package com.schadewitz.orrery.companion.wire

import java.io.File

/**
 * The canonical fixtures (packages/protocol/fixtures/mobile-v1) are read from the repository; the
 * build passes their location in a system property.
 */
internal object Fixtures {
    val dir = File(System.getProperty("orrery.contract.fixtures") ?: error("orrery.contract.fixtures is not set"))

    fun file(name: String): ByteArray = File(dir, "$name.json").readBytes()

    val catalog: FixtureCatalog =
        FixtureCatalog.load(
            packets = file("packets"),
            notifications = file("notifications"),
            local = file("local"),
            cases = file("cases"),
            scenarios = file("scenarios"),
        )

    private fun members(name: String): Map<String, JsonValue> = (StrictJson.parse(file(name)) as JsonValue.Obj).members

    val packets: Map<String, JsonValue> = members("packets")

    val notifications: Map<String, JsonValue> = members("notifications")

    val local: Map<String, JsonValue> = members("local")

    /** Each case's id and outcome, as `cases.json` states them. */
    val cases: List<Case> =
        (StrictJson.parse(file("cases"), maxDepth = 64) as JsonValue.Arr).items.map { item ->
            val members = (item as JsonValue.Obj).members
            Case(
                id = (members.getValue("id") as JsonValue.Str).value,
                base = (members.getValue("base") as JsonValue.Str).value,
                accept =
                    when (val decode = (members.getValue("decode") as JsonValue.Str).value) {
                        "accept" -> true
                        "reject" -> false
                        else -> error("unknown decode expectation $decode")
                    },
                reason = (members["reason"] as? JsonValue.Str)?.value,
            )
        }

    class Case(val id: String, val base: String, val accept: Boolean, val reason: String?)

    fun packetBytes(name: String): ByteArray = JsonWriter.write(packets.getValue(name)).toByteArray(Charsets.UTF_8)

    /** Sets (or, with a null [replacement], removes) the value at a JSON Pointer. */
    fun patch(value: JsonValue, pointer: List<String>, replacement: JsonValue?): JsonValue = FixturePatch.apply(value, pointer, replacement)

    fun encode(value: JsonValue): ByteArray = JsonWriter.write(value).toByteArray(Charsets.UTF_8)

    /** The decoded packet of a fixture or case; fails the test for anything else. */
    fun reply(id: String): Decoded<Packet> = (catalog.decode(id) as? Delivery.Reply ?: error("$id is not a reply")).decoded

    fun notification(id: String): Decoded<Invalidation> = (catalog.decode(id) as? Delivery.Notification ?: error("$id is not a notification")).decoded
}
