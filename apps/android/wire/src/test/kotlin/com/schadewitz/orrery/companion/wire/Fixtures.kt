// Test support: reads the repository's shared contract fixtures and applies their case patches.
package com.schadewitz.orrery.companion.wire

import java.io.File

/**
 * The shared fixtures (docs/archive/preparation/swiftui-readonly-pilot/fixtures) are read from
 * the repository, never from a copy; the build passes their location in a system property.
 */
internal object Fixtures {
    private val dir = File(System.getProperty("orrery.contract.fixtures") ?: error("orrery.contract.fixtures is not set"))

    val packets: Map<String, JsonValue> = (parseFile(File(dir, "packets.json")) as JsonValue.Obj).members

    val cases: List<Case> =
        (parseFile(File(dir, "cases.json")) as JsonValue.Arr).items.map { item ->
            val members = (item as JsonValue.Obj).members
            Case(
                id = (members.getValue("id") as JsonValue.Str).value,
                base = (members.getValue("base") as JsonValue.Str).value,
                changes = (members.getValue("changes") as JsonValue.Arr).items.map { (it as JsonValue.Obj).members },
                accept =
                    when (val decode = (members.getValue("decode") as JsonValue.Str).value) {
                        "accept" -> true
                        "reject" -> false
                        else -> error("unknown decode expectation $decode")
                    },
            )
        }

    class Case(val id: String, val base: String, val changes: List<Map<String, JsonValue>>, val accept: Boolean) {
        /** The base packet with this case's changes applied in order, as the fixture README says. */
        fun build(): JsonValue =
            changes.fold(packets.getValue(base)) { value, change ->
                val pointer = (change.getValue("path") as JsonValue.Str).value.split('/').drop(1)
                val remove = (change["remove"] as? JsonValue.Bool)?.value == true
                patch(value, pointer, if (remove) null else change.getValue("value"))
            }
    }

    fun case(id: String): Case = cases.single { it.id == id }

    fun packetBytes(name: String): ByteArray = encode(packets.getValue(name))

    /** Both fixture files are themselves within the packet byte and depth bounds. */
    private fun parseFile(file: File): JsonValue = StrictJson.parse(file.readBytes())

    /** Sets (or, with a null [replacement], removes) the value at a JSON Pointer. */
    fun patch(value: JsonValue, pointer: List<String>, replacement: JsonValue?): JsonValue {
        val head = pointer.first()
        val rest = pointer.drop(1)
        return when (value) {
            is JsonValue.Obj -> {
                val members = LinkedHashMap(value.members)
                if (rest.isEmpty()) {
                    if (replacement == null) members.remove(head) else members[head] = replacement
                } else {
                    members[head] = patch(members.getValue(head), rest, replacement)
                }
                JsonValue.Obj(members)
            }
            is JsonValue.Arr -> {
                val items = value.items.toMutableList()
                val index = head.toInt()
                if (rest.isEmpty()) {
                    if (replacement == null) items.removeAt(index) else items[index] = replacement
                } else {
                    items[index] = patch(items[index], rest, replacement)
                }
                JsonValue.Arr(items)
            }
            else -> error("pointer walks into a scalar")
        }
    }

    fun encode(value: JsonValue): ByteArray = StringBuilder().also { write(value, it) }.toString().toByteArray(Charsets.UTF_8)

    private fun write(value: JsonValue, out: StringBuilder) {
        when (value) {
            JsonValue.Null -> out.append("null")
            is JsonValue.Bool -> out.append(value.value)
            is JsonValue.Num -> out.append(value.value.toString())
            is JsonValue.Str -> writeString(value.value, out)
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
                    writeString(key, out)
                    out.append(':')
                    write(member, out)
                }
                out.append('}')
            }
        }
    }

    private fun writeString(text: String, out: StringBuilder) {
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
