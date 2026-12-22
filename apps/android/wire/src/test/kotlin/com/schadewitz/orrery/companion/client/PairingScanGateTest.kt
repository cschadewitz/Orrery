// The scanner's gate: the first valid payload wins, repeats are quiet, other codes are refused once.
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.Timestamps
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertSame
import kotlin.test.assertTrue

class PairingScanGateTest {
    /** Before the vectors' payload expiry (10:10). */
    private val now = Timestamps.parse("2026-12-11T10:00:00Z")!!.toEpochMilli()
    private val valid = Vectors.text(Vectors.list("payloads")[0], "text")
    private val expiredClock = ManualClock(Timestamps.parse("2026-12-11T11:00:00Z")!!.toEpochMilli())

    private fun gate(clock: TransportClock = ManualClock(now)) = PairingScanGate(clock)

    @Test
    fun firstValidPayloadWinsAndEverythingAfterIsIgnored() {
        val gate = gate()
        assertFalse(gate.finished)
        val accepted = assertIs<ScanVerdict.Accepted>(gate.offer(valid))
        assertEquals(valid, accepted.text)
        assertTrue(gate.finished)
        assertSame(ScanVerdict.Ignored, gate.offer(valid), "the same code in the next frame")
        assertSame(ScanVerdict.Ignored, gate.offer("not a payload"), "nothing is refused once finished")
    }

    @Test
    fun aValidPayloadAmongOtherCodesInOneFrameWins() {
        val accepted = assertIs<ScanVerdict.Accepted>(gate().offer(listOf("https://example.com", null, valid)))
        assertEquals(valid, accepted.text)
    }

    @Test
    fun otherCodesAreRefusedOnceAndScanningGoesOn() {
        val gate = gate()
        assertEquals(ScanVerdict.Refused(PairingPayloadError.NOT_A_PAIRING_CODE), gate.offer("https://example.com"))
        assertSame(ScanVerdict.Ignored, gate.offer("https://example.com"), "the same code again is quiet")
        assertEquals(ScanVerdict.Refused(PairingPayloadError.NOT_A_PAIRING_CODE), gate.offer("WIFI:S:home;;"), "a different code is refused")
        assertEquals(ScanVerdict.Refused(PairingPayloadError.NOT_A_PAIRING_CODE), gate.offer("https://example.com"), "then the first again")
        assertFalse(gate.finished)
        assertIs<ScanVerdict.Accepted>(gate.offer(valid))
    }

    @Test
    fun blankTextsAreIgnored() {
        val gate = gate()
        assertSame(ScanVerdict.Ignored, gate.offer(listOf(null, "", "  \n")))
        assertSame(ScanVerdict.Ignored, gate.offer(emptyList()))
        assertFalse(gate.finished)
    }

    @Test
    fun anExpiredPayloadIsRefusedWithItsReason() {
        val gate = gate(expiredClock)
        assertEquals(ScanVerdict.Refused(PairingPayloadError.EXPIRED), gate.offer(valid))
        assertSame(ScanVerdict.Ignored, gate.offer(valid))
        assertFalse(gate.finished)
    }

    @Test
    fun theTokenIsNeverPrinted() {
        val accepted = assertIs<ScanVerdict.Accepted>(gate().offer(valid))
        val payload = assertIs<PairingParse.Parsed>(PairingPayload.parse(valid, now)).payload
        assertFalse(accepted.toString().contains(payload.pairingToken))
    }
}
