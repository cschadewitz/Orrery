// The shared scenarios, played through the same reducer a connected client will feed.
package com.schadewitz.orrery.companion.state

import com.schadewitz.orrery.companion.wire.ArtifactState
import com.schadewitz.orrery.companion.wire.AttentionLifetime
import com.schadewitz.orrery.companion.wire.AttentionItem
import com.schadewitz.orrery.companion.wire.AttentionState
import com.schadewitz.orrery.companion.wire.Capability
import com.schadewitz.orrery.companion.wire.Completeness
import com.schadewitz.orrery.companion.wire.FixtureCatalog
import com.schadewitz.orrery.companion.wire.RunStatus
import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertTrue

/**
 * Each test names a scenario in the canonical `scenarios.json` (packages/protocol/fixtures/mobile-v1)
 * and checks the outcome that file states for it, as far as fixture playback can show it. The
 * fixtures are read from the repository, never from a copy.
 */
class ScenarioTest {
    private val catalog = Contract.catalog

    private fun play(id: String): CompanionState = FixturePlayback.play(catalog, id)

    @Test
    fun `every scenario plays and stays synthetic`() {
        assertTrue(catalog.scenarios.size >= 18)
        assertEquals(TESTED, catalog.scenarios.map { it.id }.toSet(), "a scenario in scenarios.json has no test here")
        for (scenario in catalog.scenarios) {
            val state = play(scenario.id)
            assertTrue(state.synthetic, scenario.id)
            assertNotNull(state.trusted, scenario.id)
        }
    }

    @Test
    fun `happy-read shows all eight statuses, every pending row and current data`() {
        val state = play("happy-read")
        val runs = assertIs<Listing.Shown<*>>(state.runsListing())
        assertEquals(RunStatus.entries.toSet(), state.runs!!.items.map { it.status }.toSet())
        assertEquals(DataAge.CURRENT, runs.age)
        val attention = assertIs<Listing.Shown<*>>(state.attentionListing())
        // One row per known source; the daemon's own count of what waits is a separate number.
        assertEquals(3, attention.items.size)
        assertEquals(DataAge.CURRENT, attention.age)
        // The waiting run's evidence was read, and it stays literal text.
        val detail = assertIs<RunDetailView.Shown>(state.runDetail("synthetic-run-waiting"))
        val text = assertNotNull(detail.evidence.single().second?.text)
        assertTrue("<script>" in text)
        assertEquals(1, detail.pending.size)
    }

    @Test
    fun `cold-offline says there is no saved data, never zero rows`() {
        val state = play("cold-offline")
        assertEquals(Listing.NothingSaved(offline = true, failure = null), state.runsListing())
        assertEquals(Listing.NothingSaved(offline = true, failure = null), state.attentionListing())
    }

    @Test
    fun `cached-offline keeps the last observed rows and statuses, with their time`() {
        val state = play("cached-offline")
        val runs = assertIs<Listing.Shown<*>>(state.runsListing())
        assertEquals(DataAge.OFFLINE, runs.age)
        assertEquals(state.connection!!.lastSuccessAt, runs.lastObserved)
        // Offline does not turn any run into a lease-stale one.
        assertEquals(play("happy-read").runs!!.items.map { it.status }, state.runs!!.items.map { it.status })
        assertEquals(DataAge.OFFLINE, assertIs<Listing.Shown<*>>(state.attentionListing()).age)
    }

    @Test
    fun `empty-and-error keeps the empty successes distinct from the failed read`() {
        val state = play("empty-and-error")
        val runs = assertIs<Listing.Shown<*>>(state.runsListing())
        assertTrue(runs.items.isEmpty())
        assertEquals(Failure(FailureKind.UNAVAILABLE, retryable = true), runs.failure)
        assertEquals(DataAge.STALE, runs.age)
        assertTrue(assertIs<Listing.Shown<*>>(state.attentionListing()).items.isEmpty())
    }

    @Test
    fun `gap-and-old-response discards the late answer and keeps the newer run`() {
        val state = play("gap-and-old-response")
        val waiting = state.runs!!.items.single { it.runId == "synthetic-run-waiting" }
        assertEquals(RunStatus.SUCCEEDED, waiting.status)
        assertEquals(20, waiting.observedSeq)
        assertEquals(DataAge.CURRENT, assertIs<Listing.Shown<*>>(state.runsListing()).age)
        // No attention snapshot was read, so Attention is not current.
        assertEquals(Listing.Loading, state.attentionListing())
    }

    @Test
    fun `duplicate-and-independent-run invalidates only for a hint the snapshot does not cover`() {
        val catalogState = FixturePlayback.play(catalog, "duplicate-and-independent-run")
        assertTrue(catalogState.runs!!.invalidated)
        assertEquals(mapOf("synthetic-run-running" to 11L), catalogState.hintedSeq)
    }

    @Test
    fun `suspension-and-new-boot drops the old generation and claims nothing current`() {
        val state = play("suspension-and-new-boot")
        val attention = assertIs<Listing.Shown<*>>(state.attentionListing())
        assertEquals(DataAge.STALE, attention.age)
        assertEquals("44444444-4444-4444-8444-444444444444", state.session!!.context.instanceId)
        assertEquals(2, state.generation)
    }

    @Test
    fun `revocation-during-read purges everything, and the late answer restores nothing`() {
        val state = play("revocation-during-read")
        assertEquals(Access.REVOKED, state.access)
        assertEquals(Listing.Blocked(Access.REVOKED), state.runsListing())
        assertEquals(Listing.Blocked(Access.REVOKED), state.attentionListing())
        assertEquals(null, state.runs)
    }

    @Test
    fun `wrong-identity blocks before display, with no automatic switch`() {
        val state = play("wrong-identity")
        assertEquals(Listing.Blocked(Access.IDENTITY_MISMATCH), state.runsListing())
        assertEquals(null, state.runs)
        assertEquals(null, state.attention)
        assertEquals("synthetic-human-a", state.session!!.context.principalId)
    }

    @Test
    fun `policy-and-pagination discards the old scope's pages`() {
        val state = play("policy-and-pagination")
        assertEquals("synthetic-policy-2", state.session!!.context.policyRevision)
        assertEquals(Listing.Loading, state.runsListing())
    }

    @Test
    fun `ephemeral-invalidation removes the expired live ask and offers nothing to do`() {
        val state = play("ephemeral-invalidation")
        val attention = assertIs<Listing.Shown<*>>(state.attentionListing())
        // The live permission ask expired; the durable gate and the failure still wait.
        assertEquals(2, attention.items.size)
        assertTrue(attention.items.none { (it as AttentionItem).lifetime == AttentionLifetime.LIVE })
        assertTrue(state.attention!!.items.any { it.state == AttentionState.EXPIRED })
        assertTrue(!state.attention!!.invalidated)
    }

    @Test
    fun `evidence-omission states what is missing and binds no substitute`() {
        val state = play("evidence-omission")
        val omitted = state.attention!!.items.first() as AttentionItem
        assertEquals(Completeness.OMITTED, omitted.evidenceCompleteness)
        assertTrue(omitted.evidenceArtifactIds.isEmpty())
        // Nothing cites the review artifact any more, so none of its classes is held either.
        assertTrue(state.artifacts.isEmpty())
        // No run or decision refers to the substituted artifact, so it is not held.
        assertTrue(state.artifacts.values.none { it.body.runId == "synthetic-run-failed" })
    }

    @Test
    fun `cache-expiry drops summaries after fifteen minutes, offline or not`() {
        val state = play("cache-expiry")
        assertEquals(null, state.runs)
        assertEquals(Listing.NothingSaved(offline = true, failure = null), state.runsListing())
    }

    @Test
    fun `capability-and-version explains the missing read and blocks the incompatible daemon`() {
        val state = play("capability-and-version")
        assertEquals(Listing.Unsupported, state.attentionListing())
        assertEquals(Failure(FailureKind.INCOMPATIBLE, retryable = false), state.failure)
        assertEquals(Listing.NothingSaved(offline = false, failure = state.failure), state.runsListing())
        // An unknown, write-looking capability grants nothing.
        assertEquals(listOf(Capability.RUNS), state.connectionView().capabilities)
    }

    @Test
    fun `untrusted-notification shows nothing, and the denied read leaks nothing`() {
        val state = play("untrusted-notification")
        assertEquals(Listing.Blocked(Access.DENIED), state.attentionListing())
    }

    @Test
    fun `buffer-overflow forces a full refresh`() {
        val state = play("buffer-overflow")
        assertTrue(state.runs!!.invalidated)
        assertEquals(2, state.generation)
        assertEquals(DataAge.STALE, assertIs<Listing.Shown<*>>(state.runsListing()).age)
    }

    @Test
    fun `quiet-data-is-stale marks quiet data stale without rewriting any status`() {
        val state = play("quiet-data-is-stale")
        assertEquals(DataAge.STALE, assertIs<Listing.Shown<*>>(state.runsListing()).age)
        assertEquals(play("happy-read").runs!!.items.map { it.status }, state.runs!!.items.map { it.status })
    }

    @Test
    fun `incomplete-nested-detail keeps each nested completeness for the detail screen`() {
        val state = play("incomplete-nested-detail")
        val detail = assertIs<RunDetailView.Shown>(state.runDetail("synthetic-run-waiting"))
        // The last delivery omits the artifacts list: it is "not included", never "no artifacts".
        assertEquals(Completeness.OMITTED, detail.run.artifactsCompleteness)
        assertTrue(detail.evidence.isEmpty())
    }

    @Test
    fun `artifact omission classes survive into the detail screen`() {
        val base = play("happy-read")
        val ref = base.runs!!.items.single { it.runId == "synthetic-run-waiting" }.artifacts.single()
        val key = ArtifactKey("synthetic-run-waiting", ref.stepRunId, ref.artifactId)
        for ((case, availability) in
            listOf(
                "artifact-redacted" to ArtifactState.REDACTED,
                "artifact-missing" to ArtifactState.MISSING,
                "artifact-binary" to ArtifactState.BINARY,
                "artifact-tooLarge" to ArtifactState.TOO_LARGE,
            )) {
            val state = base.deliver(catalog.decode(case)!!, base.generation)
            assertEquals(availability, state.artifacts.getValue(key).body.state, case)
            val detail = assertIs<RunDetailView.Shown>(state.runDetail("synthetic-run-waiting"))
            assertEquals(availability, detail.evidence.single().second?.state, case)
        }
    }

    object Contract {
        private val dir = File(System.getProperty("orrery.contract.fixtures") ?: error("orrery.contract.fixtures is not set"))

        private fun file(name: String) = File(dir, "$name.json").readBytes()

        val catalog: FixtureCatalog =
            FixtureCatalog.load(
                packets = file("packets"),
                notifications = file("notifications"),
                local = file("local"),
                cases = file("cases"),
                scenarios = file("scenarios"),
            )
    }

    private companion object {
        /** Every scenario this class has a test for. */
        val TESTED =
            setOf(
                "happy-read",
                "cold-offline",
                "cached-offline",
                "empty-and-error",
                "gap-and-old-response",
                "duplicate-and-independent-run",
                "suspension-and-new-boot",
                "revocation-during-read",
                "wrong-identity",
                "policy-and-pagination",
                "ephemeral-invalidation",
                "evidence-omission",
                "cache-expiry",
                "capability-and-version",
                "untrusted-notification",
                "buffer-overflow",
                "quiet-data-is-stale",
                "incomplete-nested-detail",
            )
    }
}
