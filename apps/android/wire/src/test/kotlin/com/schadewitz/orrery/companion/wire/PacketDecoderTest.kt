// Bounds and consistency rules the shared cases do not each spell out.
package com.schadewitz.orrery.companion.wire

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertTrue
import kotlin.time.measureTimedValue

class PacketDecoderTest {
    private fun decode(base: String, path: String, value: JsonValue?): Decoded =
        PacketDecoder.decode(Fixtures.encode(Fixtures.patch(Fixtures.packets.getValue(base), path.split('/').drop(1), value)))

    private fun reason(base: String, path: String, value: JsonValue?): WireRejection =
        assertIs<Decoded.Rejected>(decode(base, path, value), "$path = $value").reason

    @Test
    fun `artifact text is bounded in UTF-8 bytes, not characters`() {
        // 16 KiB of ASCII fits; the same number of two-byte characters does not.
        assertIs<Decoded.Accepted>(decode("artifact", "/data/text", JsonValue.Str("a".repeat(WireLimits.MAX_TEXT_BYTES))))
        assertEquals(WireRejection.OUT_OF_RANGE, reason("artifact", "/data/text", JsonValue.Str("é".repeat(WireLimits.MAX_TEXT_BYTES))))
        assertEquals(WireRejection.OUT_OF_RANGE, reason("artifact", "/data/text", JsonValue.Str("a".repeat(WireLimits.MAX_TEXT_BYTES + 1))))
    }

    @Test
    fun `available needs text, and every other availability forbids it`() {
        assertEquals(WireRejection.INCONSISTENT, reason("artifact", "/data/text", null))
        assertEquals(WireRejection.INCONSISTENT, reason("artifact", "/data/availability", JsonValue.Str("redacted")))
    }

    @Test
    fun `a page holds at most one hundred rows`() {
        val runs = Fixtures.packets.getValue("runs")
        val row = (((runs as JsonValue.Obj).members.getValue("data") as JsonValue.Obj).members.getValue("items") as JsonValue.Arr).items[0]
        assertIs<Decoded.Accepted>(decode("runs", "/data/items", JsonValue.Arr(List(WireLimits.MAX_ROWS) { row })))
        assertEquals(WireRejection.OUT_OF_RANGE, reason("runs", "/data/items", JsonValue.Arr(List(WireLimits.MAX_ROWS + 1) { row })))
    }

    @Test
    fun `only an error may arrive without identity`() {
        assertEquals(WireRejection.WRONG_TYPE, reason("runs", "/context", JsonValue.Null))
        assertEquals(WireRejection.MISSING_FIELD, reason("runs", "/context", null))
        assertIs<Decoded.Accepted>(decode("revoked", "/context", JsonValue.Null))
    }

    @Test
    fun `ids and timestamps are checked`() {
        assertEquals(WireRejection.WRONG_TYPE, reason("runs", "/context/workspaceId", JsonValue.Str("not-a-uuid")))
        assertEquals(WireRejection.OUT_OF_RANGE, reason("runs", "/data/items/0/id", JsonValue.Str("")))
        assertEquals(WireRejection.OUT_OF_RANGE, reason("runs", "/data/items/0/id", JsonValue.Str("x".repeat(WireLimits.MAX_ID_LENGTH + 1))))
        assertEquals(WireRejection.WRONG_TYPE, reason("runs", "/asOf", JsonValue.Str("yesterday")))
        assertEquals(WireRejection.WRONG_TYPE, reason("runs", "/data/truncated", JsonValue.Str("false")))
        assertEquals(WireRejection.OUT_OF_RANGE, reason("runs", "/data/items/0/observedSeq", JsonValue.Num("-1")))
    }

    @Test
    fun `an integer written with a zero fraction or an exponent is still that integer`() {
        fun seq(token: String) = (assertIs<Decoded.Accepted>(decode("runs", "/data/items/0/observedSeq", JsonValue.Num(token)), token).packet.data as RunsPage).items[0].observedSeq
        assertEquals(10L, seq("1.0e1"))
        assertEquals(10L, seq("10.000"))
        assertEquals(10L, seq("1000e-2"))
        assertEquals(0L, seq("0e-999999999"))
        assertEquals(0L, seq("-0.0"))
        assertEquals(WireLimits.MAX_SAFE_INTEGER, seq("9007199254740991"))
        assertEquals(WireLimits.MAX_SAFE_INTEGER, seq("9.007199254740991e15"))
    }

    @Test
    fun `a fraction or an out-of-range value in an integer field is refused`() {
        for (token in listOf("1.5", "0.5", "1e-1", "1e-999999999", "10.0001", "9007199254740990.5")) {
            assertEquals(WireRejection.WRONG_TYPE, reason("runs", "/data/items/0/observedSeq", JsonValue.Num(token)), token)
        }
        for (token in listOf("9007199254740992", "1e16", "1e300", "-1e-999999999")) {
            assertEquals(WireRejection.OUT_OF_RANGE, reason("runs", "/data/items/0/observedSeq", JsonValue.Num(token)), token)
        }
    }

    @Test
    fun `an exponent past BigDecimal's scale range is a typed refusal, not a crash`() {
        // Valid JSON grammar, finite as a double and short enough for the length cap, but
        // BigDecimal throws on the scale.
        for (token in listOf("1e-9999999999", "9e-2147483649", "0e9999999999")) {
            assertEquals(WireRejection.OUT_OF_RANGE, reason("runs", "/data/items/0/observedSeq", JsonValue.Num(token)), token)
        }
        // The same overflow upward is not finite as a double, and is refused before BigDecimal.
        for (token in listOf("1e9999999999", "1E+2147483648")) {
            assertEquals(WireRejection.NONFINITE_NUMBER, reason("runs", "/data/items/0/observedSeq", JsonValue.Num(token)), token)
        }
    }

    @Test
    fun `a huge-precision integer is refused in bounded time`() {
        // 1.000…0 with 200,000 zeros: small in value, huge in precision. Normalizing it digit by
        // digit took about 30 s on a desktop JVM; the decoder must answer without building it.
        val token = "1." + "0".repeat(200_000)
        val (decoded, took) = measureTimedValue { decode("runs", "/data/items/0/observedSeq", JsonValue.Num(token)) }
        assertEquals(WireRejection.OUT_OF_RANGE, assertIs<Decoded.Rejected>(decoded).reason)
        assertTrue(took.inWholeMilliseconds < TIME_BUDGET_MS, "took $took")
    }

    @Test
    fun `timestamps are RFC 3339 in UTC`() {
        for (time in listOf(
            "2026-12-10T10:00:00Z",
            "2026-12-10T10:00:00.5Z",
            "2026-12-10T10:00:00.123456789Z",
            "2026-12-10T10:00:00.1234567891234Z",
            "2024-02-29T23:59:59Z",
        )) {
            assertIs<Decoded.Accepted>(decode("runs", "/asOf", JsonValue.Str(time)), time)
        }
        for (time in listOf(
            "yesterday",
            "2026-12-10T10:00:00+05:00",
            "2026-12-10T10:00:00+00:00",
            "2026-12-10T10:00:00-00:00",
            "2026-12-10T10:00:00+05:00:30",
            "2026-12-10T10:00Z",
            "2026-12-10T10:00:00",
            "2026-12-10T10:00:00.Z",
            "2026-12-10t10:00:00z",
            "2026-12-10 10:00:00Z",
            "+12026-12-10T10:00:00Z",
            "2026-12-10",
            "2026-02-30T10:00:00Z",
            "2026-12-10T24:00:00Z",
            "2026-12-31T23:59:60Z",
            "2026-13-10T10:00:00Z",
            "2026-12-10T10:00:00Z ",
        )) {
            assertEquals(WireRejection.WRONG_TYPE, reason("runs", "/asOf", JsonValue.Str(time)), time)
        }
        assertEquals(WireRejection.WRONG_TYPE, reason("connected", "/data/lastSuccessAt", JsonValue.Str("2026-12-10T10:00:00+01:00")))
    }

    @Test
    fun `a rejection path names contract fields only`() {
        val rejected = assertIs<Decoded.Rejected>(decode("runs", "/data/items/3/status", JsonValue.Str("secret-canary")))
        assertEquals("/data/items/3/status", rejected.path)
        assertFalse(rejected.toString().contains("secret-canary"))
    }

    @Test
    fun `free text does not reach toString`() {
        for (name in Fixtures.packets.keys) {
            val packet = assertIs<Decoded.Accepted>(PacketDecoder.decode(Fixtures.packetBytes(name))).packet
            val printed = "$packet ${(packet.data as? RunsPage)?.items} ${(packet.data as? ApprovalsPage)?.items} ${packet.data as? ArtifactData}"
            for (canary in listOf("Synthetic", "synthetic test report", "doNotExecute", "example.invalid")) {
                assertFalse(printed.contains(canary), "$name leaks '$canary'")
            }
        }
    }

    private companion object {
        /** Generous for a slow CI runner; the unbounded paths took seconds to tens of seconds. */
        const val TIME_BUDGET_MS = 2_000L
    }
}
