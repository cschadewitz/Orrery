// The scan session: a decode that completes after Stop, after disposal or after a newer scan is dropped.
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.Timestamps
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertSame
import kotlin.test.assertTrue

class ScanSessionTest {
    /** Before the vectors' payload expiry (10:10). */
    private val now = Timestamps.parse("2026-12-11T10:00:00Z")!!.toEpochMilli()
    private val valid = Vectors.text(Vectors.list("payloads")[0], "text")

    /**
     * Stands in for the scanner's analyzer: [submit] takes a frame under a ticket and holds its completion until the
     * test calls [complete], as an in-flight decode would. A completion goes through
     * [ScanSession.offer] and, like the screen, hands an accepted payload to [delivered].
     */
    private class FakeDecoder(private val session: ScanSession) {
        private val pending = ArrayDeque<Pair<ScanTicket, List<String?>>>()
        val delivered = mutableListOf<String>()
        val verdicts = mutableListOf<ScanVerdict>()

        fun submit(ticket: ScanTicket, texts: List<String?>) {
            pending.addLast(ticket to texts)
        }

        fun complete() {
            val (ticket, texts) = pending.removeFirst()
            val verdict = session.offer(ticket, texts)
            verdicts += verdict
            if (verdict is ScanVerdict.Accepted) delivered += verdict.text
        }
    }

    private fun session() = ScanSession(ManualClock(now))

    @Test
    fun aDecodeThatCompletesAfterStopDeliversNothing() {
        val session = session()
        val decoder = FakeDecoder(session)
        val ticket = session.start()
        decoder.submit(ticket, listOf(valid))
        session.stop() // Stop scanning pressed while the decode is in flight.
        assertFalse(session.isCurrent(ticket))
        decoder.complete()
        assertEquals(emptyList(), decoder.delivered)
        assertSame(ScanVerdict.Ignored, decoder.verdicts.single())
    }

    @Test
    fun aDecodeThatCompletesAfterDisposalDeliversNothing() {
        val session = session()
        val decoder = FakeDecoder(session)
        val ticket = session.start()
        decoder.submit(ticket, listOf(valid))
        decoder.submit(ticket, listOf("https://example.com"))
        session.end(ticket) // The scanner view left the composition.
        decoder.complete()
        decoder.complete()
        assertEquals(emptyList(), decoder.delivered)
        // Not even a refusal: the stale frame never reached a gate.
        assertEquals(listOf<ScanVerdict>(ScanVerdict.Ignored, ScanVerdict.Ignored), decoder.verdicts)
    }

    @Test
    fun aNewScanAfterStopGetsAFreshTicketAndWorks() {
        val session = session()
        val decoder = FakeDecoder(session)
        val first = session.start()
        decoder.submit(first, listOf(valid))
        session.stop()
        val second = session.start()
        assertTrue(session.isCurrent(second))
        assertFalse(session.isCurrent(first))
        decoder.complete() // The first scan's late decode.
        assertEquals(emptyList(), decoder.delivered)
        decoder.submit(second, listOf(valid))
        decoder.complete()
        assertEquals(listOf(valid), decoder.delivered)
    }

    @Test
    fun aNewScanHasItsOwnGate() {
        val session = session()
        val first = session.start()
        assertEquals(ScanVerdict.Refused(PairingPayloadError.NOT_A_PAIRING_CODE), session.offer(first, listOf("https://example.com")))
        session.stop()
        val second = session.start()
        // Refused again: the earlier scan's memory of this code went with it.
        assertEquals(ScanVerdict.Refused(PairingPayloadError.NOT_A_PAIRING_CODE), session.offer(second, listOf("https://example.com")))
    }

    @Test
    fun disposingAnOldScannerLeavesTheNewScanAlone() {
        val session = session()
        val first = session.start()
        val second = session.start()
        session.end(first) // The old view's disposal runs after the new scan began.
        assertTrue(session.isCurrent(second))
        assertIs<ScanVerdict.Accepted>(session.offer(second, listOf(valid)))
    }

    @Test
    fun acceptingEndsTheScanSoLaterFramesAreDropped() {
        val session = session()
        val decoder = FakeDecoder(session)
        val ticket = session.start()
        decoder.submit(ticket, listOf(valid))
        decoder.submit(ticket, listOf(valid))
        decoder.complete()
        assertFalse(session.isCurrent(ticket))
        decoder.complete()
        assertEquals(listOf(valid), decoder.delivered)
    }

    @Test
    fun nothingIsCurrentBeforeAScanStarts() {
        val session = session()
        val ticket = session.start()
        session.stop()
        session.stop()
        assertFalse(session.isCurrent(ticket))
        assertSame(ScanVerdict.Ignored, session.offer(ticket, listOf(valid)))
    }

    @Test
    fun aTicketDoesNotPrintAnyText() {
        assertEquals("ScanTicket(1)", session().start().toString())
    }
}
