// Bounds and consistency rules the shared cases do not each spell out.
package com.schadewitz.orrery.companion.wire

import java.math.BigDecimal
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs

class PacketDecoderTest {
    private fun decode(base: String, path: String, value: JsonValue?): Decoded =
        PacketDecoder.decode(Fixtures.encode(Fixtures.patch(Fixtures.packets.getValue(base), path.split('/').drop(1), value)))

    private fun reason(base: String, path: String, value: JsonValue?): WireRejection =
        assertIs<Decoded.Rejected>(decode(base, path, value)).reason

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
        assertEquals(WireRejection.OUT_OF_RANGE, reason("runs", "/data/items/0/observedSeq", JsonValue.Num(BigDecimal(-1))))
    }

    @Test
    fun `an integer written with a zero fraction or an exponent is still that integer`() {
        val exact = decode("runs", "/data/items/0/observedSeq", JsonValue.Num(BigDecimal("1.0e1")))
        assertEquals(10L, ((assertIs<Decoded.Accepted>(exact).packet.data) as RunsPage).items[0].observedSeq)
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
}
