// The byte-level refusals: what must fail before any model object exists.
package com.schadewitz.orrery.companion.wire

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertTrue
import kotlin.time.measureTimedValue

class StrictJsonTest {
    private fun reason(bytes: ByteArray): WireRejection = assertIs<Decoded.Rejected>(PacketDecoder.decode(bytes)).reason

    private fun reason(json: String): WireRejection = reason(json.toByteArray(Charsets.UTF_8))

    private val session = String(Fixtures.packetBytes("session"), Charsets.UTF_8)

    /** The session packet with one more member spliced in at the top level. */
    private fun withMember(member: String) = "{$member," + session.drop(1)

    @Test
    fun `a duplicate key is refused, wherever it is`() {
        assertEquals(WireRejection.DUPLICATE_KEY, reason(withMember("\"kind\":\"session\"")))
        assertEquals(WireRejection.DUPLICATE_KEY, reason(withMember("\"future\":{\"a\":1,\"a\":2}")))
    }

    @Test
    fun `a number no double can hold is refused even in an unknown field`() {
        assertEquals(WireRejection.NONFINITE_NUMBER, reason(withMember("\"future\":1e400")))
        assertEquals(WireRejection.NONFINITE_NUMBER, reason(withMember("\"future\":[{\"deep\":-1E+999999999999}]")))
        assertEquals(WireRejection.INVALID_JSON, reason(withMember("\"future\":NaN")))
        assertEquals(WireRejection.INVALID_JSON, reason(withMember("\"future\":Infinity")))
    }

    @Test
    fun `a finite fraction in an unknown field is compatible`() {
        assertIs<Decoded.Accepted<Packet>>(PacketDecoder.decode(withMember("\"future\":1.5e-3").toByteArray()))
    }

    @Test
    fun `a huge literal in an unknown field is checked in bounded time`() {
        // 200,000 digits. Building an exact decimal of one took over a second; only its
        // finiteness matters here, and that is read in linear time.
        val zeros = "0".repeat(200_000)
        for ((literal, expected) in listOf(
            "1.$zeros" to null,
            "0.${"7".repeat(200_000)}e-3" to null,
            "1$zeros" to WireRejection.NONFINITE_NUMBER,
        )) {
            val (decoded, took) = measureTimedValue { PacketDecoder.decode(withMember("\"future\":$literal").toByteArray()) }
            if (expected == null) assertIs<Decoded.Accepted<Packet>>(decoded) else assertEquals(expected, assertIs<Decoded.Rejected>(decoded).reason)
            assertTrue(took.inWholeMilliseconds < 2_000L, "took $took")
        }
    }

    @Test
    fun `nesting is bounded at sixteen below the root`() {
        // The packet's own object is depth 0 and "future" is depth 1, as in @orrery/protocol: a
        // value at depth 16 is accepted and one at depth 17 is refused, an empty container too.
        fun nested(depth: Int, inner: String = "") = withMember("\"future\":" + "[".repeat(depth) + inner + "]".repeat(depth))
        assertIs<Decoded.Accepted<Packet>>(PacketDecoder.decode(nested(16).toByteArray()))
        assertEquals(WireRejection.TOO_DEEP, reason(nested(17)))
        // A scalar counts as a value too.
        assertIs<Decoded.Accepted<Packet>>(PacketDecoder.decode(nested(15, "1").toByteArray()))
        assertEquals(WireRejection.TOO_DEEP, reason(nested(16, "1")))
        assertEquals(WireRejection.TOO_DEEP, reason(nested(16, "{}")))
    }

    @Test
    fun `an oversized packet is refused before it is parsed`() {
        val padding = " ".repeat(WireLimits.MAX_PACKET_BYTES)
        assertEquals(WireRejection.TOO_LARGE, reason(session + padding))
        assertEquals(WireRejection.TOO_LARGE, reason(ByteArray(WireLimits.MAX_PACKET_BYTES + 1) { 0xFF.toByte() }))
    }

    @Test
    fun `invalid UTF-8 is refused`() {
        val bytes = session.toByteArray(Charsets.UTF_8)
        val at = session.indexOf("synthetic-revision-1")
        bytes[at] = 0xC3.toByte() // a lead byte with no continuation
        assertEquals(WireRejection.INVALID_UTF8, reason(bytes))
        assertEquals(WireRejection.INVALID_UTF8, reason(byteArrayOf(0xFF.toByte())))
        assertEquals(WireRejection.INVALID_UTF8, reason(byteArrayOf(0x22, 0xC3.toByte(), 0x28, 0x22)))
        // A surrogate encoded in UTF-8 (CESU) is not UTF-8.
        assertEquals(WireRejection.INVALID_UTF8, reason(byteArrayOf(0x22, 0xED.toByte(), 0xA0.toByte(), 0x80.toByte(), 0x22)))
    }

    @Test
    fun `a lone surrogate escape is invalid JSON, in a value or a member name`() {
        for (escaped in listOf("\"\\ud800\"", "\"\\udc00x\"", "\"x\\ud800\"", "{\"\\ud800\":1}", "\"\\udef0\\ud83d\"")) {
            assertEquals(WireRejection.INVALID_JSON, reason(withMember("\"future\":$escaped")), escaped)
        }
        assertIs<Decoded.Accepted<Packet>>(PacketDecoder.decode(withMember("\"future\":\"\\ud83d\\ude00\"").toByteArray()))
    }

    @Test
    fun `a byte order mark is not whitespace`() {
        assertEquals(WireRejection.INVALID_JSON, reason(byteArrayOf(0xEF.toByte(), 0xBB.toByte(), 0xBF.toByte()) + session.toByteArray()))
    }

    @Test
    fun `grammar violations are refused`() {
        for (json in listOf(
            "",
            "null",
            "[]",
            "$session x",
            "$session$session",
            "\uFEFF$session",
            withMember("\"future\":01"),
            withMember("\"future\":1."),
            withMember("\"future\":.5"),
            withMember("\"future\":+1"),
            withMember("\"future\":'single'"),
            withMember("\"future\":\"tab\there\""),
            withMember("\"future\":\"\\x41\""),
            withMember("\"future\":[1,]"),
            withMember("\"future\":{\"a\":1,}"),
            withMember("future:1"),
            session.dropLast(1),
        )) {
            val rejected = assertIs<Decoded.Rejected>(PacketDecoder.decode(json.toByteArray()), json.take(40))
            // `null` and `[]` are JSON, and not a packet: they have no `kind`.
            val expected = if (json == "null" || json == "[]") Decoded.Rejected(WireRejection.INVALID, "kind") else Decoded.Rejected(WireRejection.INVALID_JSON)
            assertEquals(expected, rejected, json.take(40))
        }
    }

    @Test
    fun `a unicode escape takes four ASCII hex digits and nothing else`() {
        for (escape in listOf("\\u0041", "\\u00e9", "\\u00E9", "\\uFFFD")) {
            assertIs<Decoded.Accepted<Packet>>(PacketDecoder.decode(withMember("\"future\":\"$escape\"").toByteArray()), escape)
        }
        for (escape in listOf(
            "\\u\uFF10\uFF10\uFF14\uFF11", // fullwidth 0041
            "\\u\u0660\u0660\u0664\u0661", // Arabic-Indic 0041
            "\\u004\uFF21", // fullwidth A
            "\\u00g1",
            "\\u+041",
            "\\u 041",
            "\\u041",
            "\\U0041",
        )) {
            assertEquals(WireRejection.INVALID_JSON, reason(withMember("\"future\":\"$escape\"")), escape)
        }
    }
}
