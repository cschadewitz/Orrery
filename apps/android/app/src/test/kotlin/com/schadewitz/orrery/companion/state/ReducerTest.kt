// The gates every delivery passes, one at a time.
package com.schadewitz.orrery.companion.state

import com.schadewitz.orrery.companion.wire.Decoded
import com.schadewitz.orrery.companion.wire.PacketDecoder
import com.schadewitz.orrery.companion.wire.WireRejection
import java.time.Instant
import java.time.ZoneId
import java.util.Locale
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertNull
import kotlin.test.assertSame
import kotlin.test.assertTrue

class ReducerTest {
    private val catalog = ScenarioTest.Contract.catalog

    private fun packet(id: String): Decoded = catalog.decode(id) ?: error("no fixture $id")

    private val start = CompanionState(trusted = FixturePlayback.trustedEnrollment(catalog), synthetic = true)

    private fun CompanionState.then(vararg ids: String): CompanionState = ids.fold(this) { state, id -> state.deliver(packet(id), state.generation) }

    @Test
    fun `nothing is shown without a pairing`() {
        val unpaired = CompanionState(trusted = null, synthetic = false)
        val state = unpaired.then("session", "runs", "approvals")
        assertSame(unpaired, state)
        assertEquals(Listing.NotPaired, state.runsListing())
        assertEquals(Listing.NotPaired, state.attentionListing())
        assertEquals(false, state.connectionView().paired)
        assertEquals(Listing.NotPaired, UnpairedRepository().state.value.runsListing())
    }

    @Test
    fun `a session alone is loading, never an empty list`() {
        val state = start.then("session")
        assertEquals(Listing.Loading, state.runsListing())
        assertEquals(Listing.Loading, state.attentionListing())
    }

    @Test
    fun `runs that belong to another person are blocked and purge what was shown`() {
        val shown = start.then("session", "runs", "approvals")
        val state = shown.then("wrong-principal")
        assertEquals(Access.IDENTITY_MISMATCH, state.access)
        assertNull(state.runs)
        assertNull(state.approvals)
        assertEquals(shown.generation + 1, state.generation)
        // A fresh session for the trusted enrollment reopens the screens, empty until read.
        val reopened = state.deliver(packet("session"), state.generation)
        assertEquals(Access.OPEN, reopened.access)
        assertEquals(Listing.Loading, reopened.runsListing())
    }

    @Test
    fun `a late answer from an older generation changes nothing`() {
        val shown = start.then("session").beginRead(3)
        assertSame(shown, shown.deliver(packet("runs"), 2))
        assertIs<Listing.Shown<*>>(shown.deliver(packet("runs"), 3).runsListing())
    }

    @Test
    fun `a refused packet keeps the rows and records only a category`() {
        val shown = start.then("session", "runs")
        val state = shown.deliver(packet("unknown-status"), shown.generation)
        assertEquals(shown.runs, state.runs)
        assertEquals(Failure(FailureKind.MALFORMED, retryable = true), state.failure)
        val tooLarge = shown.deliver(PacketDecoder.decode(ByteArray(300 * 1024) { ' '.code.toByte() }), shown.generation)
        assertEquals(Failure(FailureKind.TOO_LARGE, retryable = true), tooLarge.failure)
        assertEquals(Decoded.Rejected(WireRejection.TOO_LARGE, ""), PacketDecoder.decode(ByteArray(300 * 1024)))
        // The next successful read clears it.
        assertNull(state.then("runs").failure)
    }

    @Test
    fun `an older observation of a run never overwrites a newer one`() {
        val newer = start.then("session", "newer-run")
        val state = newer.then("runs")
        val waiting = state.runs!!.items.single { it.id == "synthetic-run-waiting" }
        assertEquals(20, waiting.observedSeq)
    }

    @Test
    fun `a partial page is never the whole list, and a restart discards the pages`() {
        val partial = start.then("session", "partial-page")
        assertTrue(assertIs<Listing.Shown<*>>(partial.runsListing()).partial)
        assertEquals(Listing.Loading, partial.then("restart-page").runsListing())
    }

    @Test
    fun `leaving the foreground drops artifact bodies and marks everything last observed`() {
        val shown = start.then("session", "runs", "approvals", "artifact", "connected")
        assertEquals(1, shown.artifacts.size)
        val away = shown.background()
        assertTrue(away.artifacts.isEmpty())
        assertEquals(DataAge.STALE, assertIs<Listing.Shown<*>>(away.runsListing()).age)
        // Returning is not evidence of fresh data; only a read is.
        val back = away.foreground(2)
        assertEquals(DataAge.STALE, assertIs<Listing.Shown<*>>(back.runsListing()).age)
        assertEquals(DataAge.CURRENT, assertIs<Listing.Shown<*>>(back.then("session", "runs").runsListing()).age)
    }

    @Test
    fun `a connection that is not live and fresh never shows data as current`() {
        val reconnecting = start.then("session", "runs", "reconnecting")
        assertEquals(DataAge.STALE, assertIs<Listing.Shown<*>>(reconnecting.runsListing()).age)
        val mismatch = start.then("session", "runs", "mismatch-state")
        assertEquals(DataAge.STALE, assertIs<Listing.Shown<*>>(mismatch.runsListing()).age)
    }

    @Test
    fun `an unavailable daemon keeps the rows, marked stale, with a retryable failure`() {
        val state = start.then("session", "runs", "connected", "unavailable")
        val runs = assertIs<Listing.Shown<*>>(state.runsListing())
        assertEquals(DataAge.STALE, runs.age)
        assertEquals(Failure(FailureKind.UNAVAILABLE, retryable = true), runs.failure)
        assertEquals(Failure(FailureKind.MALFORMED, retryable = false), state.then("malformed-error").failure)
    }

    @Test
    fun `a run that is not held has no detail, and its existence is not implied`() {
        val state = start.then("session", "runs")
        assertIs<RunDetailView.Unavailable>(state.runDetail("synthetic-run-unknown"))
        val revoked = state.then("revoked")
        assertEquals(RunDetailView.Unavailable(Listing.Blocked(Access.REVOKED)), revoked.runDetail("synthetic-run-waiting"))
    }

    @Test
    fun `state and listings never print free text`() {
        val state = start.then("session", "runs", "approvals", "artifact")
        for (text in listOf(state.toString(), state.runsListing().toString(), state.runDetail("synthetic-run-waiting").toString())) {
            assertTrue("Synthetic" !in text && "synthetic-" !in text, text)
        }
    }

    @Test
    fun `times are absolute and name their zone`() {
        val label = absoluteTime(Instant.parse("2026-10-04T10:00:00Z"), ZoneId.of("UTC"), Locale.US)
        assertTrue("2026" in label && label.endsWith("UTC"), label)
    }
}
