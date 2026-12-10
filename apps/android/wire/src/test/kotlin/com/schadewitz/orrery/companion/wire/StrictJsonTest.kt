// The byte-level refusals: what must fail before any model object exists.
package com.schadewitz.orrery.companion.wire

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs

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
        assertEquals(WireRejection.MALFORMED_JSON, reason(withMember("\"future\":NaN")))
        assertEquals(WireRejection.MALFORMED_JSON, reason(withMember("\"future\":Infinity")))
    }

    @Test
    fun `a finite fraction in an unknown field is compatible`() {
        assertIs<Decoded.Accepted>(PacketDecoder.decode(withMember("\"future\":1.5e-3").toByteArray()))
    }

    @Test
    fun `nesting is bounded at sixteen`() {
        fun nested(depth: Int) = withMember("\"future\":" + "[".repeat(depth) + "]".repeat(depth))
        // The packet's own object is level one, so fifteen more arrays reach the bound.
        assertIs<Decoded.Accepted>(PacketDecoder.decode(nested(15).toByteArray()))
        assertEquals(WireRejection.TOO_DEEP, reason(nested(16)))
    }

    @Test
    fun `an oversized packet is refused before it is parsed`() {
        val padding = " ".repeat(WireLimits.MAX_PACKET_BYTES)
        assertEquals(WireRejection.TOO_LARGE, reason(session + padding))
        assertEquals(WireRejection.TOO_LARGE, reason(ByteArray(WireLimits.MAX_PACKET_BYTES + 1) { 0xFF.toByte() }))
    }

    @Test
    fun `invalid UTF-8 is refused, raw or escaped`() {
        val bytes = session.toByteArray(Charsets.UTF_8)
        val at = session.indexOf("synthetic-revision-1")
        bytes[at] = 0xC3.toByte() // a lead byte with no continuation
        assertEquals(WireRejection.INVALID_UTF8, reason(bytes))
        assertEquals(WireRejection.INVALID_UTF8, reason(withMember("\"future\":\"\\ud800\"")))
        assertEquals(WireRejection.INVALID_UTF8, reason(withMember("\"future\":\"\\udc00x\"")))
        assertIs<Decoded.Accepted>(PacketDecoder.decode(withMember("\"future\":\"\\ud83d\\ude00\"").toByteArray()))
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
            assertEquals(if (json == "null" || json == "[]") WireRejection.WRONG_TYPE else WireRejection.MALFORMED_JSON, rejected.reason, json.take(40))
        }
    }

    @Test
    fun `a unicode escape takes four ASCII hex digits and nothing else`() {
        for (escape in listOf("\\u0041", "\\u00e9", "\\u00E9", "\\uFFFD")) {
            assertIs<Decoded.Accepted>(PacketDecoder.decode(withMember("\"future\":\"$escape\"").toByteArray()), escape)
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
            assertEquals(WireRejection.MALFORMED_JSON, reason(withMember("\"future\":\"$escape\"")), escape)
        }
    }
}
