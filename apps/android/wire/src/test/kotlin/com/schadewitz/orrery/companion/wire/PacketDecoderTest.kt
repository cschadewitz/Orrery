// The contract's generated rules: those the shared cases do not each spell out.
package com.schadewitz.orrery.companion.wire

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertTrue
import kotlin.time.measureTimedValue

class PacketDecoderTest {
    private fun patched(base: String, path: String, value: JsonValue?): ByteArray =
        Fixtures.encode(Fixtures.patch(Fixtures.packets.getValue(base), path.split('/').drop(1), value))

    private fun decode(base: String, path: String, value: JsonValue?): Decoded<Packet> = PacketDecoder.decode(patched(base, path, value))

    /** The base packet with [literal] written verbatim at [path], as a `raw` case change does. */
    private fun decodeRaw(base: String, path: String, literal: String): Decoded<Packet> {
        val text = String(patched(base, path, JsonValue.Str("@raw@")), Charsets.UTF_8).replace("\"@raw@\"", literal)
        return PacketDecoder.decode(text.toByteArray(Charsets.UTF_8))
    }

    private fun refused(base: String, path: String, value: JsonValue?): Decoded.Rejected = assertIs<Decoded.Rejected>(decode(base, path, value), "$path = $value")

    private fun invalid(path: String?) = Decoded.Rejected(WireRejection.INVALID, path)

    private fun str(text: String) = JsonValue.Str(text)

    private fun rows(size: Int, make: (Int) -> JsonValue) = JsonValue.Arr(List(size, make))

    private fun item(base: String, vararg path: String): JsonValue =
        path.fold(Fixtures.packets.getValue(base)) { at, key ->
            when (at) {
                is JsonValue.Obj -> at.members.getValue(key)
                is JsonValue.Arr -> at.items[key.toInt()]
                else -> error("no $key")
            }
        }

    private fun withMember(value: JsonValue, name: String, member: JsonValue) = JsonValue.Obj((value as JsonValue.Obj).members + (name to member))

    @Test
    fun `artifact text is bounded in UTF-8 bytes, not characters`() {
        assertIs<Decoded.Accepted<Packet>>(decode("artifact", "/data/text", str("é".repeat(WireLimits.MAX_TEXT_BYTES / 2))))
        assertEquals(Decoded.Rejected(WireRejection.TEXT_TOO_LARGE), decode("artifact", "/data/text", str("é".repeat(WireLimits.MAX_TEXT_BYTES / 2 + 1))))
        assertEquals(Decoded.Rejected(WireRejection.TEXT_TOO_LARGE), decode("artifact", "/data/text", str("x".repeat(WireLimits.MAX_TEXT_BYTES + 1))))
    }

    @Test
    fun `a page holds at most one hundred rows, and so do a run's steps and artifacts`() {
        val run = item("runs", "data", "items", "0")
        val row = { index: Int -> withMember(run, "runId", str("synthetic-row-$index")) }
        assertIs<Decoded.Accepted<Packet>>(decode("runs", "/data/items", rows(WireLimits.MAX_ROWS, row)))
        assertEquals(invalid("data.items"), decode("runs", "/data/items", rows(WireLimits.MAX_ROWS + 1, row)))
        val step = item("runs", "data", "items", "1", "steps", "0")
        val ref = item("runs", "data", "items", "1", "artifacts", "0")
        for ((field, child) in listOf("steps" to step, "artifacts" to ref)) {
            assertIs<Decoded.Accepted<Packet>>(decode("runs", "/data/items/1/$field", rows(WireLimits.MAX_ROWS) { child }), field)
            assertEquals(invalid("data.items.1.$field"), decode("runs", "/data/items/1/$field", rows(WireLimits.MAX_ROWS + 1) { child }), field)
        }
        val attention = item("attention", "data", "items", "0")
        assertEquals(invalid("data.items"), decode("attention", "/data/items", rows(WireLimits.MAX_ROWS + 1) { attention }))
        assertEquals(WireRejection.INVALID, refused("attention", "/data/items/0/evidence/artifactIds", rows(WireLimits.MAX_ROWS + 1) { str("synthetic-$it") }).reason)
    }

    @Test
    fun `ids, titles, summaries, cursors and capabilities are bounded in code points`() {
        assertEquals(invalid("data.items.0.runId"), decode("runs", "/data/items/0/runId", str("x".repeat(513))))
        assertEquals(invalid("data.items.0.runId"), decode("runs", "/data/items/0/runId", str("")))
        assertEquals(invalid("data.items.0.title"), decode("runs", "/data/items/0/title", str("x".repeat(501))))
        assertEquals(invalid("data.nextCursor"), decode("runs", "/data/nextCursor", str("x".repeat(2049))))
        assertEquals(invalid("revision"), decode("runs", "/revision", str("x".repeat(513))))
        // A known source whose own field fails fits neither shape: the item is the issue.
        assertEquals(invalid("data.items.0"), decode("attention", "/data/items/0/summary", str("x".repeat(501))))
        assertEquals(invalid("data.capabilities"), decode("session", "/data/capabilities", rows(33) { str("capability-$it") }))
        assertEquals(invalid("data.capabilities.0"), decode("session", "/data/capabilities", rows(1) { str("x".repeat(81)) }))
        // Non-BMP characters are one code point each, two UTF-16 units.
        assertIs<Decoded.Accepted<Packet>>(decode("runs", "/data/items/0/runId", str("🛰".repeat(512))))
        assertEquals(invalid("data.items.0.runId"), decode("runs", "/data/items/0/runId", str("🛰".repeat(513))))
    }

    @Test
    fun `an unknown source that cannot be placed is refused, and a known one never passes as generic`() {
        for (source in listOf(JsonValue.Null, JsonValue.Num("7"), str(""), str("x".repeat(81)))) {
            assertEquals(WireRejection.INVALID, refused("attention", "/data/items/1/source", source).reason, "$source")
        }
        val noOwner = Fixtures.patch(Fixtures.packets.getValue("attention"), listOf("data", "items", "0", "owner"), null)
        // The item fails only as generic, on its known source: that issue stands, as in TypeScript.
        assertEquals(invalid("data.items.0.source"), PacketDecoder.decode(Fixtures.encode(noOwner)))
    }

    @Test
    fun `the body is capped before it is parsed`() {
        fun padded(size: Int) = Fixtures.packetBytes("session").copyOf(size).also { it.fill(' '.code.toByte(), Fixtures.packetBytes("session").size, size) }
        assertIs<Decoded.Accepted<Packet>>(PacketDecoder.decode(padded(WireLimits.MAX_PACKET_BYTES)))
        assertEquals(Decoded.Rejected(WireRejection.TOO_LARGE), PacketDecoder.decode(padded(WireLimits.MAX_PACKET_BYTES + 1)))
        assertEquals(Decoded.Rejected(WireRejection.TOO_LARGE), PacketDecoder.decode(ByteArray(WireLimits.MAX_PACKET_BYTES + 1) { 0xFF.toByte() }))
    }

    @Test
    fun `version components and sequences take the integer lexical form only`() {
        for (path in listOf("/schema/minor", "/data/protocol/minor")) {
            for ((literal, ok) in listOf(
                "0" to true,
                "9007199254740991" to true,
                "9007199254740992" to false,
                "1${"0".repeat(100)}" to false,
                "-1" to false,
                "-0" to true,
                "0.5" to false,
                "1.0" to false,
                "1e0" to false,
                "1e-400" to false,
                "true" to false,
            )) {
                val decoded = decodeRaw("session", path, literal)
                if (ok) {
                    assertIs<Decoded.Accepted<Packet>>(decoded, "$path $literal")
                } else {
                    assertEquals(invalid(path.drop(1).replace('/', '.')), decoded, "$path $literal")
                }
            }
        }
    }

    @Test
    fun `the session policy is optional, never null, and its mode an open name`() {
        // Each refusal's path is what decodeMobilePacket in packages/protocol/src/mobile.ts reports.
        val name80 = "x".repeat(WireLimits.MAX_NAME_LENGTH)
        val name81 = "x".repeat(WireLimits.MAX_NAME_LENGTH + 1)
        for ((literal, path) in listOf(
            "null" to "data.policy",
            "\"read-only\"" to "data.policy",
            "[]" to "data.policy",
            "{}" to "data.policy.mode",
            "{\"mode\":\"\"}" to "data.policy.mode",
            "{\"mode\":1}" to "data.policy.mode",
            "{\"mode\":null}" to "data.policy.mode",
            "{\"mode\":\"$name81\"}" to "data.policy.mode",
        )) {
            assertEquals(invalid(path), decodeRaw("session", "/data/policy", literal), literal)
        }
        for ((literal, mode) in listOf(
            "{\"mode\":\"read-only\"}" to PolicyMode.READ_ONLY,
            "{\"mode\":\"commands\",\"other\":1}" to PolicyMode.COMMANDS,
            "{\"mode\":\"$name80\"}" to null,
        )) {
            val data = assertIs<Decoded.Accepted<Packet>>(decodeRaw("session", "/data/policy", literal), literal).value.data as SessionData
            assertEquals(SessionPolicy(mode), data.policy, literal)
        }
        // `mode` is read first: a session with both wrong reports `mode`.
        val both = Fixtures.patch(Fixtures.patch(Fixtures.packets.getValue("session"), listOf("data", "mode"), JsonValue.Str("commands")), listOf("data", "policy"), JsonValue.Null)
        assertEquals(invalid("data.mode"), PacketDecoder.decode(Fixtures.encode(both)))
        assertEquals(invalid("data.policy"), decode("session", "/data/policy", JsonValue.Null))
    }

    @Test
    fun `a version this build does not speak is told from a malformed one`() {
        fun schema(major: String) = decodeRaw("session", "/schema/major", major)
        assertEquals(Decoded.Rejected(WireRejection.SCHEMA_MAJOR), schema("2"))
        assertEquals(Decoded.Rejected(WireRejection.SCHEMA_MAJOR), schema("0"))
        assertEquals(Decoded.Rejected(WireRejection.SCHEMA_MAJOR), schema("-0"))
        assertEquals(invalid("schema.major"), schema("\"1\""))
        assertEquals(invalid("schema.major"), schema("1.5"))
        assertEquals(invalid("schema.major"), schema("1.0"))
        assertEquals(invalid("schema.major"), schema("-1"))
        for (body in listOf("null", "[]", "\"runs\"", "7", "{}")) {
            assertEquals(invalid("kind"), PacketDecoder.decode(body.toByteArray()), body)
        }
        assertEquals(Decoded.Rejected(WireRejection.PROTOCOL_MAJOR), decodeRaw("session", "/data/protocol/major", "1"))
        assertEquals(invalid("data.protocol.major"), decodeRaw("session", "/data/protocol/major", "2.0"))
    }

    @Test
    fun `a huge-precision number in an integer field is refused in bounded time`() {
        // 1.000…0 with 200,000 zeros: small in value, huge in precision. An exact decimal of it
        // took seconds to tens of seconds to normalize; the decoder must answer without one.
        for ((literal, expected) in listOf(
            "1." + "0".repeat(200_000) to invalid("data.items.0.observedSeq"),
            "1" + "0".repeat(200_000) to Decoded.Rejected(WireRejection.NONFINITE_NUMBER),
            "1e-999999999" to invalid("data.items.0.observedSeq"),
            "1e9999999999" to Decoded.Rejected(WireRejection.NONFINITE_NUMBER),
        )) {
            val (decoded, took) = measureTimedValue { decodeRaw("runs", "/data/items/0/observedSeq", literal) }
            assertEquals(expected, decoded, literal.take(20))
            assertTrue(took.inWholeMilliseconds < TIME_BUDGET_MS, "took $took")
        }
    }

    @Test
    fun `timestamps are RFC 3339 in UTC, with whole seconds or exactly milliseconds`() {
        for (time in listOf(
            "2026-12-10T10:00:00Z",
            "2026-12-10T10:00:00.123Z",
            "2024-02-29T23:59:59Z",
            "2000-02-29T00:00:00Z",
            "0000-01-01T00:00:00Z",
        )) {
            assertIs<Decoded.Accepted<Packet>>(decode("runs", "/asOf", str(time)), time)
        }
        for (time in listOf(
            "yesterday",
            "2026-12-10T10:00:00.5Z",
            "2026-12-10T10:00:00.000000Z",
            "2026-12-10T10:00:00.123456789Z",
            "2026-12-10T10:00:00+05:00",
            "2026-12-10T10:00:00+00:00",
            "2026-12-10T10:00Z",
            "2026-12-10T10:00:00",
            "2026-12-10T10:00:00.Z",
            "2026-12-10t10:00:00z",
            "2026-12-10 10:00:00Z",
            "+12026-12-10T10:00:00Z",
            "2026-12-10",
            "2026-02-29T10:00:00Z",
            "1900-02-29T10:00:00Z",
            "2026-02-30T10:00:00Z",
            "2026-12-10T24:00:00Z",
            "2026-12-31T23:59:60Z",
            "2026-13-10T10:00:00Z",
            "2026-12-10T10:00:00Z ",
            "２026-12-10T10:00:00Z",
        )) {
            assertEquals(invalid("asOf"), decode("runs", "/asOf", str(time)), time)
        }
    }

    @Test
    fun `workspace and instance ids are UUIDs as the contract reads them`() {
        for (uuid in listOf("AAAAAAAA-1111-4111-8111-111111111111", "00000000-0000-0000-0000-000000000000", "ffffffff-ffff-ffff-ffff-ffffffffffff")) {
            assertIs<Decoded.Accepted<Packet>>(decode("runs", "/context/workspaceId", str(uuid)), uuid)
        }
        for (uuid in listOf("not-a-uuid", "11111111-1111-1111-1111-111111111111", "11111111-1111-9111-8111-111111111111", "FFFFFFFF-FFFF-FFFF-FFFF-FFFFFFFFFFFF")) {
            assertEquals(invalid("context.workspaceId"), decode("runs", "/context/workspaceId", str(uuid)), uuid)
        }
    }

    @Test
    fun `the first issue in schema order is the one reported`() {
        // Two problems: the context comes before the data in the schema, whatever the byte order.
        val both = Fixtures.patch(Fixtures.patch(Fixtures.packets.getValue("runs"), listOf("data", "items", "0", "status"), str("x")), listOf("context", "principalId"), str(""))
        assertEquals(invalid("context.principalId"), PacketDecoder.decode(Fixtures.encode(both)))
        // A field's issue comes before an object's own rule.
        val rule = Fixtures.patch(Fixtures.patch(Fixtures.packets.getValue("runs"), listOf("data", "items", "1", "detailCompleteness", "steps"), str("omitted")), listOf("data", "items", "1", "observedSeq"), str("x"))
        assertEquals(invalid("data.items.1.observedSeq"), PacketDecoder.decode(Fixtures.encode(rule)))
        assertEquals(invalid("data.visibility.workflows.0"), decode("session", "/data/visibility/workflows", rows(1) { str("") }))
        assertEquals(invalid("data.visibility.workflows"), decode("session", "/data/visibility/workflows", str("some")))
    }

    @Test
    fun `a rejection names contract fields only, never a value`() {
        val rejected = refused("runs", "/data/items/3/status", str("secret-canary"))
        assertEquals("data.items.3.status", rejected.path)
        assertFalse(rejected.toString().contains("secret-canary"))
    }

    @Test
    fun `free text does not reach toString`() {
        for (name in Fixtures.packets.keys) {
            val packet = assertIs<Decoded.Accepted<Packet>>(PacketDecoder.decode(Fixtures.packetBytes(name))).value
            val printed = "$packet ${packet.data as? RunsPage} ${(packet.data as? AttentionPage)?.items} ${packet.data as? ArtifactData}"
            for (canary in listOf("Synthetic", "synthetic test report", "doNotExecute", "example.invalid")) {
                assertFalse(printed.contains(canary), "$name leaks '$canary'")
            }
        }
    }

    @Test
    fun `a notification frame must be mobile invalidated`() {
        fun frame(text: String) = InvalidationDecoder.decode(text.toByteArray())
        assertEquals(invalid("kind"), frame("""{"kind":"request","method":"mobile.invalidated","params":{}}"""))
        assertEquals(invalid("method"), frame("""{"kind":"notification","method":"mobile.other","params":{}}"""))
        assertEquals(invalid(""), frame("""{"kind":"notification","method":"mobile.invalidated"}"""))
        val extra = frame("""{"kind":"notification","method":"mobile.invalidated","params":{"collection":"runs","reason":"changed","title":"not for display"}}""")
        assertEquals(Invalidation(InvalidatedCollection.RUNS, null, null, "changed"), assertIs<Decoded.Accepted<Invalidation>>(extra).value)
        assertEquals(Decoded.Rejected(WireRejection.DUPLICATE_KEY), frame("""{"kind":"notification","kind":"notification"}"""))
    }

    private companion object {
        /** Generous for a slow CI runner; the unbounded paths took seconds to tens of seconds. */
        const val TIME_BUDGET_MS = 2_000L
    }
}
