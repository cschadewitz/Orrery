// The gates every delivery passes, one at a time.
package com.schadewitz.orrery.companion.state

import com.schadewitz.orrery.companion.wire.Capability
import com.schadewitz.orrery.companion.wire.Decoded
import com.schadewitz.orrery.companion.wire.Delivery
import com.schadewitz.orrery.companion.wire.GenericAttentionItem
import com.schadewitz.orrery.companion.wire.InvalidatedCollection
import com.schadewitz.orrery.companion.wire.Invalidation
import com.schadewitz.orrery.companion.wire.InvalidationDecoder
import com.schadewitz.orrery.companion.wire.Packet
import com.schadewitz.orrery.companion.wire.PacketDecoder
import com.schadewitz.orrery.companion.wire.ReadResource
import com.schadewitz.orrery.companion.wire.RunStatus
import com.schadewitz.orrery.companion.wire.RunSummary
import com.schadewitz.orrery.companion.wire.RunsPage
import com.schadewitz.orrery.companion.wire.WireRejection
import java.time.Instant
import java.time.ZoneId
import java.util.Locale
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNull
import kotlin.test.assertSame
import kotlin.test.assertTrue

class ReducerTest {
    private val catalog = ScenarioTest.Contract.catalog

    private fun packet(id: String): Delivery = catalog.decode(id) ?: error("no fixture $id")

    private val start = CompanionState(trusted = FixturePlayback.trustedEnrollment(catalog), synthetic = true)

    private fun CompanionState.then(vararg ids: String): CompanionState = ids.fold(this) { state, id -> state.deliver(packet(id), state.generation) }

    @Test
    fun `nothing is shown without a pairing`() {
        val unpaired = CompanionState(trusted = null, synthetic = false)
        val state = unpaired.then("session", "runs", "attention")
        assertSame(unpaired, state)
        assertEquals(Listing.NotPaired, state.runsListing())
        assertEquals(Listing.NotPaired, state.attentionListing())
        assertEquals(false, state.connectionView().paired)
        assertEquals(Listing.NotPaired, UnpairedRepository().state.value.runsListing())
    }

    @Test
    fun `a reply needs an open ticket for the resource it answers`() {
        val shown = start.then("session")
        // Never issued: dropped, and nothing changes.
        assertSame(shown, shown.deliver(packet("runs"), shown.generation, "never-issued"))
        // A failure needs a ticket too: an unmatched revocation neither purges nor blocks.
        assertSame(shown, shown.deliver(packet("revoked"), shown.generation, "never-issued"))
        val asked = shown.beginRead("runs-1", ReadResource.RUNS, shown.generation)
        // Another resource's reply leaves the read open.
        assertSame(asked, asked.deliver(packet("attention"), asked.generation, "runs-1"))
        val answered = asked.deliver(packet("runs"), asked.generation, "runs-1")
        assertTrue(answered.outstanding.isEmpty())
        assertIs<Listing.Shown<*>>(answered.runsListing())
        // A duplicate on the answered ticket changes nothing.
        assertSame(answered, answered.deliver(packet("newer-run"), answered.generation, "runs-1"))
        // A refused reply names no resource, so it answers the read its ticket began.
        val refused = answered.beginRead("runs-2", ReadResource.RUNS, answered.generation).deliver(packet("unknown-status"), answered.generation, "runs-2")
        assertTrue(refused.outstanding.isEmpty())
        // Notifications answer no read and need no ticket.
        assertTrue(answered.deliver(packet("gap"), answered.generation, "no-ticket").runs!!.invalidated)
    }

    @Test
    fun `a new generation cancels the reads still outstanding`() {
        val asked = start.then("session").beginRead("runs-1", ReadResource.RUNS, 1)
        val next = asked.beginRead(2)
        assertTrue(next.outstanding.isEmpty())
        assertSame(next, next.deliver(packet("runs"), 2, "runs-1"))
        // A read begun in a closed generation starts nothing.
        assertSame(next, next.beginRead("late", ReadResource.RUNS, 1))
        assertTrue(asked.then("revoked").outstanding.isEmpty())
        assertTrue(asked.hints(HINT_BUFFER + 1).outstanding.isEmpty())
    }

    @Test
    fun `a session alone is loading, never an empty list`() {
        val state = start.then("session")
        assertEquals(Listing.Loading, state.runsListing())
        assertEquals(Listing.Loading, state.attentionListing())
    }

    @Test
    fun `runs that belong to another person are blocked and purge what was shown`() {
        // Well formed: blocked for whose it is, not refused for its shape.
        assertIs<Decoded.Accepted<Packet>>(assertIs<Delivery.Reply>(packet("wrong-principal")).decoded)
        val shown = start.then("session", "runs", "attention")
        val state = shown.then("wrong-principal")
        assertEquals(Access.IDENTITY_MISMATCH, state.access)
        assertNull(state.runs)
        assertNull(state.attention)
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
        val tooLarge = shown.deliver(Delivery.Reply(PacketDecoder.decode(ByteArray(300 * 1024) { ' '.code.toByte() })), shown.generation)
        assertEquals(Failure(FailureKind.TOO_LARGE, retryable = true), tooLarge.failure)
        assertEquals(Decoded.Rejected(WireRejection.TOO_LARGE), PacketDecoder.decode(ByteArray(300 * 1024)))
        // A newer schema or protocol major is an incompatibility, not a malformed reply.
        assertEquals(Failure(FailureKind.INCOMPATIBLE, retryable = false), shown.then("incompatible-schema").failure)
        // The next successful read clears it.
        assertNull(state.then("runs").failure)
    }

    @Test
    fun `an older observation of a run never overwrites a newer one`() {
        val newer = start.then("session", "newer-run")
        val state = newer.then("runs")
        val waiting = state.runs!!.items.single { it.runId == "synthetic-run-waiting" }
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
        val shown = start.then("session", "runs", "attention", "artifact", "connected")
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
        val state = start.then("session", "runs", "attention", "artifact", "unknown-source")
        for (text in listOf(state.toString(), state.runsListing().toString(), state.runDetail("synthetic-run-waiting").toString())) {
            assertTrue("Synthetic" !in text && "synthetic-" !in text, text)
        }
    }

    private fun Delivery.packet(): Packet = assertIs<Decoded.Accepted<Packet>>(assertIs<Delivery.Reply>(this).decoded).value

    /** The same fixture reply, as if the daemon had sent it under another boot or policy. */
    private fun Delivery.under(boot: String? = null, policy: String? = null): Delivery {
        val p = packet()
        val c = p.context
        val context = c.copy(instanceId = boot ?: c.instanceId, policyRevision = policy ?: c.policyRevision)
        return Delivery.Reply(Decoded.Accepted(Packet(p.schema, p.kind, context, p.asOf, p.revision, p.data)))
    }

    /** A runs reply whose per-run sequences are [seqOf] of each fixture row: a fresh boot counts from low again. */
    private fun Delivery.withSeqs(seqOf: (RunSummary) -> Long): Delivery {
        val p = packet()
        val page = assertIs<RunsPage>(p.data)
        val items = page.items.map { it.withObservedSeq(seqOf(it)) }
        return Delivery.Reply(Decoded.Accepted(Packet(p.schema, p.kind, p.context, p.asOf, p.revision, page.copy(items = items))))
    }

    private val policy2 = "synthetic-policy-2"
    private val boot2 = "44444444-4444-4444-8444-444444444444"

    @Test
    fun `a non-session reply under a new policy clears the old policy's data at once`() {
        val shown = start.then("session", "runs", "attention", "artifact")
        assertEquals(1, shown.artifacts.size)
        // Three reads go out together in generation 2.
        val reading = shown.beginRead(2)
        // The attention answer arrives first, and the daemon now runs under policy 2.
        val changed = reading.deliver(packet("attention").under(policy = policy2), 2)
        assertNull(changed.runs)
        assertNull(changed.attention)
        assertTrue(changed.artifacts.isEmpty())
        assertTrue(changed.hintedSeq.isEmpty())
        assertTrue(changed.rediscovering)
        assertEquals(3, changed.generation)
        // Nothing stale from policy 1 stays on screen: the lists wait for a read, never old rows.
        assertEquals(Listing.Loading, changed.runsListing())
        assertEquals(Listing.Loading, changed.attentionListing())
        assertIs<RunDetailView.Unavailable>(changed.runDetail("synthetic-run-waiting"))

        // The other two answers from that generation arrive late, under policy 1: both dropped.
        assertSame(changed, changed.deliver(packet("runs"), 2))
        assertSame(changed, changed.deliver(packet("artifact"), 2))
        // Even tagged with the new generation, nothing but a session applies before one verifies:
        // not a policy-1 answer, and not a policy-2 page the session has not yet scoped.
        assertSame(changed, changed.deliver(packet("runs"), 3))
        assertSame(changed, changed.deliver(packet("runs").under(policy = policy2), 3))
        assertSame(changed, changed.deliver(packet("unavailable"), 3))
        // A late policy-1 session from the closed generation does not verify anything.
        assertSame(changed, changed.deliver(packet("session"), 2))

        // The rediscovery session verifies policy 2 without closing its own generation again.
        val verified = changed.deliver(packet("new-policy"), 3)
        assertFalse(verified.rediscovering)
        assertEquals(policy2, verified.session!!.context.policyRevision)
        assertEquals(3, verified.generation)
        assertEquals(Listing.Loading, verified.runsListing())
        // Its reads apply; an old answer arriving after them still restores nothing.
        val fresh = verified.deliver(packet("runs").under(policy = policy2), 3)
        assertEquals(DataAge.CURRENT, assertIs<Listing.Shown<*>>(fresh.runsListing()).age)
        assertSame(fresh, fresh.deliver(packet("attention"), 2))
        assertSame(fresh, fresh.deliver(packet("artifact"), 2))
    }

    @Test
    fun `a revocation still purges while a new policy is being rediscovered`() {
        val changed = start.then("session", "runs").deliver(packet("attention").under(policy = policy2), 1)
        assertTrue(changed.rediscovering)
        val revoked = changed.deliver(packet("revoked"), changed.generation)
        assertEquals(Access.REVOKED, revoked.access)
        assertFalse(revoked.rediscovering)
    }

    @Test
    fun `a session that reveals a new policy closes the generation its old-scope answers were in`() {
        val shown = start.then("session", "runs", "attention", "artifact")
        val changed = shown.deliver(packet("new-policy"), 1)
        assertNull(changed.runs)
        assertTrue(changed.artifacts.isEmpty())
        assertFalse(changed.rediscovering)
        assertEquals(2, changed.generation)
        assertSame(changed, changed.deliver(packet("runs"), 1))
    }

    @Test
    fun `a new boot's lower sequences replace rows held from the old boot`() {
        // Boot 1: the waiting run was last observed succeeded at seq 20.
        val old = start.then("session", "runs", "newer-run")
        assertEquals(20, old.runs!!.items.single { it.runId == "synthetic-run-waiting" }.observedSeq)
        val reading = old.beginRead(2)
        // The daemon restarts. Boot 2's session arrives; the boot-1 rows stay, last observed only.
        val rebooted = reading.deliver(packet("new-boot"), 2)
        assertEquals(boot2, rebooted.session!!.context.instanceId)
        assertTrue(rebooted.runs!!.invalidated)
        assertTrue(rebooted.hintedSeq.isEmpty())
        // A boot-2 hint at seq 13 is not "covered" by the boot-1 row at seq 20. A notification
        // carries no context: it speaks for the boot of the session it arrived on.
        val hinted = rebooted.deliver(packet("changed"), 2)
        assertEquals(mapOf("synthetic-run-waiting" to 13L), hinted.hintedSeq)
        // Boot 2 counts from 1: its page is behind the boot-2 hint, so the rows show, but stale.
        val lowSeqs = packet("runs").under(boot = boot2).withSeqs { it.observedSeq - 9 }
        val behind = hinted.deliver(lowSeqs, 2)
        val waiting = behind.runs!!.items.single { it.runId == "synthetic-run-waiting" }
        assertEquals(2, waiting.observedSeq)
        assertEquals(RunStatus.WAITING, waiting.status)
        assertEquals(boot2, behind.runs!!.instanceId)
        assertEquals(DataAge.STALE, assertIs<Listing.Shown<*>>(behind.runsListing()).age)
        // The boot-1 answer from the old read arrives last, with its higher seq: it is late.
        assertSame(behind, behind.deliver(packet("newer-run"), 1))
        // Tagged with the current generation it is still from another boot: it replaces nothing.
        val stillBoot2 = behind.deliver(packet("newer-run"), 2)
        assertEquals(2, stillBoot2.runs!!.items.single { it.runId == "synthetic-run-waiting" }.observedSeq)
        // A boot-2 read that reaches the hinted seq is current.
        val caughtUp = hinted.deliver(packet("runs").under(boot = boot2).withSeqs { if (it.runId == "synthetic-run-waiting") 13 else 1 }, 2)
        assertEquals(DataAge.CURRENT, assertIs<Listing.Shown<*>>(caughtUp.runsListing()).age)
        // Within boot 2, an older observation still never overwrites a newer one.
        val reordered = caughtUp.deliver(lowSeqs, 2)
        assertEquals(13, reordered.runs!!.items.single { it.runId == "synthetic-run-waiting" }.observedSeq)
    }

    /** The waiting run's detail evidence: each body the detail screen would attach. */
    private fun CompanionState.waitingEvidence() =
        assertIs<RunDetailView.Shown>(runDetail("synthetic-run-waiting")).evidence.map { it.second }

    @Test
    fun `a new boot drops artifact bodies, and a same-id row from it has none until a fresh read`() {
        // Boot 1: the waiting run's evidence was read, and the detail screen shows its text.
        val old = start.then("session", "runs", "artifact")
        val oldBody = old.artifacts.values.single()
        assertEquals(old.session!!.context.instanceId, oldBody.instanceId)
        assertEquals(listOf(oldBody.body), old.waitingEvidence())

        // The daemon restarts. Boot 2's session arrives: the bodies go now, the rows stay stale.
        val rebooted = old.beginRead(2).deliver(packet("new-boot"), 2)
        assertEquals(boot2, rebooted.session!!.context.instanceId)
        assertTrue(rebooted.artifacts.isEmpty())
        assertEquals(DataAge.STALE, assertIs<RunDetailView.Shown>(rebooted.runDetail("synthetic-run-waiting")).age)
        assertEquals(listOf(null), rebooted.waitingEvidence())

        // Boot 2 lists the same run, step and artifact ids. The newly read row has no body.
        val reread = rebooted.deliver(packet("runs").under(boot = boot2), 2)
        assertEquals(boot2, reread.runs!!.instanceId)
        assertEquals(DataAge.CURRENT, assertIs<RunDetailView.Shown>(reread.runDetail("synthetic-run-waiting")).age)
        assertEquals(listOf(null), reread.waitingEvidence())
        // A late boot-1 artifact answer restores nothing, in the old generation or the new one.
        assertSame(reread, reread.deliver(packet("artifact"), 1))
        assertTrue(reread.deliver(packet("artifact"), 2).artifacts.isEmpty())

        // Only a fresh artifact reply under boot 2 attaches text again, bound to boot 2.
        val fresh = reread.deliver(packet("artifact").under(boot = boot2), 2)
        assertEquals(boot2, fresh.artifacts.values.single().instanceId)
        assertEquals(listOf(fresh.artifacts.values.single().body), fresh.waitingEvidence())

        // The display enforces the binding too: a boot-1 body that somehow survived stays hidden.
        val smuggled = reread.copy(artifacts = old.artifacts)
        assertEquals(listOf(null), smuggled.waitingEvidence())
    }

    @Test
    fun `a reply that reports a new boot drops artifact bodies before any session`() {
        val old = start.then("session", "runs", "artifact")
        assertEquals(1, old.artifacts.size)
        // A runs answer from boot 2 arrives before the rediscovery session.
        val changed = old.deliver(packet("runs").under(boot = boot2), 1)
        assertTrue(changed.artifacts.isEmpty())
        assertTrue(changed.runs!!.invalidated)
        assertEquals(listOf(null), changed.waitingEvidence())
    }

    @Test
    fun `the detail view withholds artifact text when the session does not offer artifact reads`() {
        val shown = start.then("session", "runs", "artifact")
        assertTrue(Capability.ARTIFACT in shown.session!!.capabilities)
        assertEquals(listOf(shown.artifacts.values.single().body), shown.waitingEvidence())
        // The same held body, under a verified session that no longer lists the capability.
        val session = shown.session!!
        val withoutArtifacts = shown.copy(session = session.copy(capabilities = session.capabilities - Capability.ARTIFACT))
        assertEquals(1, withoutArtifacts.artifacts.size)
        assertEquals(listOf(null), withoutArtifacts.waitingEvidence())
        // Without a verified session at all, no body is attached either.
        assertEquals(listOf(null), shown.copy(session = null).waitingEvidence())
    }

    @Test
    fun `an unknown attention source is listed as open on desktop, and its state still counts`() {
        val listed = assertIs<Listing.Shown<*>>(start.then("session", "attention", "unknown-source").attentionListing())
        assertEquals(3, listed.items.size)
        assertIs<GenericAttentionItem>(listed.items[1])
        // Answered, it no longer waits on anyone.
        val answered = assertIs<Listing.Shown<*>>(start.then("session", "unknown-source-answered").attentionListing())
        assertEquals(2, answered.items.size)
    }

    @Test
    fun `an attention item's evidence binds an artifact only for its own run`() {
        // No runs read: the gate item alone cites the review artifact on the waiting run.
        val bound = start.then("session", "attention", "artifact")
        assertEquals(1, bound.artifacts.size)
        // The same artifact claimed for another run is bound to nothing.
        assertTrue(bound.then("artifact-substitution").artifacts.keys.none { it.runId == "synthetic-run-failed" })
        // Without the citation, nothing is held.
        assertTrue(start.then("session", "omitted-evidence", "artifact").artifacts.isEmpty())
    }

    @Test
    fun `a notification marks what it names, and a refused one marks everything`() {
        val shown = start.then("session", "runs", "attention")
        val runs = shown.then("invalidation-attention-run-seq")
        assertTrue(runs.attention!!.invalidated)
        assertFalse(runs.runs!!.invalidated)
        val session = shown.then("invalidation-session")
        assertTrue(session.runs!!.invalidated && session.attention!!.invalidated)
        val refused = shown.then("invalidation-seq-without-run")
        assertIs<Decoded.Rejected>(assertIs<Delivery.Notification>(packet("invalidation-seq-without-run")).decoded)
        assertTrue(refused.runs!!.invalidated && refused.attention!!.invalidated)
        // A hint shows nothing and removes nothing.
        assertEquals(shown.runs!!.items, refused.runs!!.items)
        val frame = """{"kind":"notification","method":"mobile.invalidated","params":{"collection":"runs","reason":"changed"}}"""
        val decoded = InvalidationDecoder.decode(frame.toByteArray())
        assertEquals(Invalidation(InvalidatedCollection.RUNS, null, null, "changed"), assertIs<Decoded.Accepted<Invalidation>>(decoded).value)
    }

    @Test
    fun `while foregrounded with a verified session, held data is due for a reread after a fixed interval`() {
        val shown = start.then("session", "runs", "attention", "connected")
        assertEquals(emptySet(), shown.rereadsDue())
        // Short of the interval: still current, nothing due.
        val early = shown.advance(PERIODIC_REREAD_SECONDS - 1)
        assertFalse(early.runs!!.invalidated || early.attention!!.invalidated)
        assertEquals(DataAge.CURRENT, assertIs<Listing.Shown<*>>(early.runsListing()).age)
        assertEquals(emptySet(), early.rereadsDue())
        // At the interval both collections are due, marked as a notification marks them, and shown
        // as last observed exactly as quiet data already is: the mark changes nothing on screen.
        val due = early.advance(1)
        assertTrue(due.runs!!.invalidated && due.attention!!.invalidated)
        assertEquals(setOf(ReadResource.RUNS, ReadResource.ATTENTION), due.rereadsDue())
        assertEquals(DataAge.STALE, assertIs<Listing.Shown<*>>(due.runsListing()).age)
        assertEquals(shown.runs!!.items, due.runs!!.items)
        // A read replaces the page and clears the mark for that collection only.
        val reread = due.then("runs")
        assertFalse(reread.runs!!.invalidated)
        assertEquals(setOf(ReadResource.ATTENTION), reread.rereadsDue())
        assertEquals(DataAge.CURRENT, assertIs<Listing.Shown<*>>(reread.runsListing()).age)
        // And the period restarts from that read.
        assertFalse(reread.advance(PERIODIC_REREAD_SECONDS - 1).runs!!.invalidated)
        assertTrue(reread.advance(PERIODIC_REREAD_SECONDS).runs!!.invalidated)
        // The summary lifetime still wins: past it the rows are gone, not due.
        assertNull(shown.advance(SUMMARY_TTL_SECONDS).runs)
    }

    @Test
    fun `no periodic reread in the background, without a verified session, or once access is lost`() {
        val shown = start.then("session", "runs", "attention", "connected")
        // Backgrounded: everything is already last observed, but no reread is scheduled.
        val away = shown.background()
        assertFalse(away.foregrounded)
        assertEquals(emptySet(), away.advance(PERIODIC_REREAD_SECONDS).rereadsDue())
        assertTrue(away.foreground(2).foregrounded)
        // No verified session (fixture playback before a session): nothing is marked by time.
        val unverified = start.then("runs").advance(PERIODIC_REREAD_SECONDS)
        assertFalse(unverified.runs!!.invalidated)
        assertEquals(emptySet(), unverified.rereadsDue())
        // Revoked: nothing is held and nothing is due.
        assertEquals(emptySet(), shown.then("revoked").advance(PERIODIC_REREAD_SECONDS).rereadsDue())
        // Rediscovering a new policy: only a session read is wanted, not the periodic one. (A real
        // policy change has already dropped the rows; held rows here show the guard alone.)
        assertTrue(shown.deliver(packet("attention").under(policy = policy2), shown.generation).rediscovering)
        val rediscovering = shown.copy(rediscovering = true).advance(PERIODIC_REREAD_SECONDS)
        assertFalse(rediscovering.runs!!.invalidated)
        assertEquals(emptySet(), rediscovering.rereadsDue())
        // A collection the session does not offer is never due.
        val session = shown.session!!
        val noAttention = shown.copy(session = session.copy(capabilities = session.capabilities - Capability.ATTENTION))
        assertEquals(setOf(ReadResource.RUNS), noAttention.advance(PERIODIC_REREAD_SECONDS).rereadsDue())
    }

    @Test
    fun `times are absolute and name their zone`() {
        val label = absoluteTime(Instant.parse("2026-10-04T10:00:00Z"), ZoneId.of("UTC"), Locale.US)
        assertTrue("2026" in label && label.endsWith("UTC"), label)
    }
}
