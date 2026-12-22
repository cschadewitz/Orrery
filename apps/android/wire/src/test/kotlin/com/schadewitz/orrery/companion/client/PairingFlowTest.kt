// The claim, the code, the delivery proof and renewal, against a stubbed daemon that checks every signature.
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.Timestamps
import java.io.IOException
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

class PairingFlowTest {
    private val start = Timestamps.parse("2026-12-11T10:00:00Z")!!.toEpochMilli()

    private val payload: PairingPayload =
        (PairingPayload.parse(Vectors.text(Vectors.list("payloads")[0], "text"), start) as PairingParse.Parsed).payload

    private val nonce = "N".repeat(40)

    /**
     * A daemon that is claimed, confirmed after [confirmAfter] polls, and delivers once a proof by
     * the claimed key over the delivery message arrives. It verifies the claim's proof too.
     */
    private inner class Daemon(val confirmAfter: Int = 2) {
        var claimedKey: ByteArray? = null
        var polls = 0
        var claims = 0
        var loseFirstClaimAnswer = false
        var credentialWorkspace = payload.workspaceId
        var claimError: String? = null
        var delivered = 0

        /** Signalled when the delivery proof arrives; its answer is held until [releaseDelivery] opens. */
        val deliveryAsked = CountDownLatch(1)
        var releaseDelivery: CountDownLatch? = null

        fun handle(call: Call): HttpReply {
            assertEquals("Bearer ${payload.pairingToken}", call.request.headers["Authorization"])
            assertEquals(payload.pairingId, call.param("pairingId"))
            return when (call.method) {
                "devices.pairClaim" -> claim(call)
                "devices.pairStatus" -> status(call)
                else -> error("unexpected ${call.method}")
            }
        }

        private fun claim(call: Call): HttpReply {
            claims++
            claimError?.let { return StubHttp.error(call, it) }
            assertEquals("android", call.param("platform"))
            val key = Vectors.decode64(call.param("deviceKey")!!)
            val message = ProofMessage.claim(payload.pairingId, call.param("workspaceId")!!, payload.endpoint.value)!!
            assertTrue(Vectors.verifies(key, message, Vectors.decode64(call.param("proof")!!)), "the claim's proof holds")
            claimedKey = key
            if (loseFirstClaimAnswer && claims == 1) throw IOException("answer lost")
            return StubHttp.ok(call, """{"pairingId":"${payload.pairingId}","state":"claimed","expiresAt":"${payload.expiresAt}"}""")
        }

        private fun status(call: Call): HttpReply {
            val key = claimedKey ?: return StubHttp.ok(call, """{"pairingId":"${payload.pairingId}","state":"open","expiresAt":"${payload.expiresAt}"}""")
            val proof = call.param("proof")
            if (proof != null) {
                val message = ProofMessage.delivery(payload.pairingId, ENROLLMENT, payload.workspaceId, nonce)!!
                if (!Vectors.verifies(key, message, Vectors.decode64(proof))) return StubHttp.error(call, "AUTH_FORBIDDEN")
                delivered++
                deliveryAsked.countDown()
                releaseDelivery?.let { assertTrue(it.await(5, TimeUnit.SECONDS), "the test releases the answer") }
                return StubHttp.ok(
                    call,
                    """{"pairingId":"${payload.pairingId}","state":"paired","credential":{"token":"device-token","credentialId":"cred_1",""" +
                        """"enrollmentId":"$ENROLLMENT","workspaceId":"$credentialWorkspace","principalId":"human-a","policyRevision":"rev-1",""" +
                        """"expiresAt":"2027-01-10T10:00:00.000Z"}}""",
                )
            }
            polls++
            if (polls <= confirmAfter) {
                return StubHttp.ok(call, """{"pairingId":"${payload.pairingId}","state":"claimed","expiresAt":"${payload.expiresAt}"}""")
            }
            return StubHttp.ok(
                call,
                """{"pairingId":"${payload.pairingId}","state":"confirmed","enrollmentId":"$ENROLLMENT",""" +
                    """"challenge":{"nonce":"$nonce","expiresAt":"${payload.expiresAt}"},"expiresAt":"${payload.expiresAt}"}""",
            )
        }
    }

    private class Run(val outcome: PairingPhase, val phases: List<PairingPhase>, val http: StubHttp, val keys: SoftwareKeys, val vault: InMemoryCredentialVault)

    private fun pair(daemon: Daemon, clock: ManualClock = ManualClock(start)): Run {
        val http = StubHttp(daemon::handle)
        val keys = SoftwareKeys()
        val vault = InMemoryCredentialVault()
        val phases = mutableListOf<PairingPhase>()
        val flow = PairingFlow(payload, http, keys, vault, DeviceDescription("  Pixel  ", "0.1.0"), clock, pollMillis = 2_000)
        val outcome = flow.run { phases += it }
        return Run(outcome, phases, http, keys, vault)
    }

    @Test
    fun pairsAndStoresTheCredential() {
        val daemon = Daemon()
        val run = pair(daemon)
        val paired = assertIs<PairingPhase.Paired>(run.outcome)
        val enrollment = paired.enrollment
        assertEquals(payload.endpoint.value, enrollment.origin)
        assertEquals(ENROLLMENT, enrollment.enrollmentId)
        assertEquals("device-token", enrollment.token)
        assertEquals("human-a", enrollment.principalId)
        assertEquals(enrollment, run.vault.load())
        val code = PairingCode.derive(daemon.claimedKey!!, payload.pairingId)
        assertEquals(
            listOf(PairingPhase.Claiming, PairingPhase.AwaitingConfirmation(code), PairingPhase.Delivering),
            run.phases.dropLast(1),
        )
        assertEquals(1, daemon.claims, "a pairing is claimed once")
        assertEquals(1, daemon.delivered)
        assertEquals(listOf("devices.pairClaim", "devices.pairStatus", "devices.pairStatus", "devices.pairStatus", "devices.pairStatus"), run.http.methods())
        assertEquals(0, run.keys.deleted, "the device key stays: it renews the credential")
    }

    @Test
    fun aCancelWhileTheCredentialIsOnItsWayStoresNothing() {
        val daemon = Daemon().apply { releaseDelivery = CountDownLatch(1) }
        val keys = SoftwareKeys()
        val vault = InMemoryCredentialVault()
        val flow = PairingFlow(payload, StubHttp(daemon::handle), keys, vault, DeviceDescription("Pixel", "0.1.0"), ManualClock(start))
        var outcome: PairingPhase? = null
        val runner = thread { outcome = flow.run() }
        assertTrue(daemon.deliveryAsked.await(5, TimeUnit.SECONDS))
        assertTrue(flow.cancel(), "nothing was stored yet: the cancel wins")
        daemon.releaseDelivery!!.countDown()
        runner.join(5_000)
        assertEquals(PairingPhase.Failed(PairingFailure.CANCELLED), outcome)
        assertEquals(1, daemon.delivered, "the daemon delivered")
        assertNull(vault.load(), "but the phone keeps nothing")
        assertNull(keys.key, "nor the device key")
    }

    @Test
    fun aCancelAfterTheCredentialIsStoredCannotTakeItBack() {
        val saving = CountDownLatch(1)
        val release = CountDownLatch(1)
        val stored = InMemoryCredentialVault()
        val vault =
            object : CredentialVault by stored {
                override fun save(enrollment: StoredEnrollment) {
                    saving.countDown()
                    assertTrue(release.await(5, TimeUnit.SECONDS))
                    stored.save(enrollment)
                }
            }
        val flow = PairingFlow(payload, StubHttp(Daemon()::handle), SoftwareKeys(), vault, DeviceDescription("Pixel", "0.1.0"), ManualClock(start))
        var outcome: PairingPhase? = null
        val runner = thread { outcome = flow.run() }
        assertTrue(saving.await(5, TimeUnit.SECONDS))
        var cancelled: Boolean? = null
        val canceller = thread { cancelled = flow.cancel() }
        canceller.join(200)
        assertTrue(canceller.isAlive, "the cancel waits for the commit in progress")
        release.countDown()
        canceller.join(5_000)
        runner.join(5_000)
        assertEquals(false, cancelled)
        assertIs<PairingPhase.Paired>(outcome)
        assertNotNull(stored.load())
    }

    @Test
    fun aLostClaimAnswerIsSettledByAPollNotASecondClaim() {
        val daemon = Daemon().apply { loseFirstClaimAnswer = true }
        val run = pair(daemon)
        assertIs<PairingPhase.Paired>(run.outcome)
        assertEquals(1, daemon.claims)
    }

    @Test
    fun aRefusedClaimStopsAndForgetsTheKey() {
        val run = pair(Daemon().apply { claimError = "AUTH_FORBIDDEN" })
        assertEquals(PairingPhase.Failed(PairingFailure.REFUSED), run.outcome)
        assertEquals(1, run.keys.deleted)
        assertNull(run.vault.load())
    }

    @Test
    fun aCredentialForAnotherWorkspaceIsNotKept() {
        val run = pair(Daemon().apply { credentialWorkspace = "ws-other" })
        assertEquals(PairingPhase.Failed(PairingFailure.MISMATCH), run.outcome)
        assertNull(run.vault.load())
    }

    @Test
    fun theOwnerNeverConfirmingEndsAtExpiry() {
        val run = pair(Daemon(confirmAfter = Int.MAX_VALUE))
        assertEquals(PairingPhase.Failed(PairingFailure.EXPIRED), run.outcome)
        assertNull(run.vault.load())
    }

    @Test
    fun anExpiredPayloadDoesNotClaim() {
        val daemon = Daemon()
        val run = pair(daemon, ManualClock(payload.expiresAtMillis))
        assertEquals(PairingPhase.Failed(PairingFailure.EXPIRED), run.outcome)
        assertEquals(0, daemon.claims)
    }

    @Test
    fun anUnreachableDaemonIsOffline() {
        val http = StubHttp { throw IOException("down") }
        val outcome = PairingFlow(payload, http, SoftwareKeys(), InMemoryCredentialVault(), DeviceDescription("x", "1"), ManualClock(start)).run()
        assertEquals(PairingPhase.Failed(PairingFailure.OFFLINE), outcome)
    }

    @Test
    fun deviceDescriptionFollowsTheSchema() {
        assertEquals("Pixel", DeviceDescription("  Pixel  ", "1").name)
        assertEquals("Android phone", DeviceDescription("   ", "1").name)
        assertEquals(100, DeviceDescription("x".repeat(300), "1").name.length)
    }

    // ------------------------------------------------------------------ renewal

    private val enrollment =
        StoredEnrollment("https://host.example", "ws-7f3a", "human-a", ENROLLMENT, "cred_1", "old-token", "rev-1", "2027-01-10T10:00:00.000Z", start)

    @Test
    fun renewalIsDueAtHalfLife() {
        val expires = enrollment.expiresAtMillis!!
        val half = start + (expires - start) / 2
        assertTrue(!RenewalSchedule.isDue(enrollment, half - 1))
        assertTrue(RenewalSchedule.isDue(enrollment, half))
        assertTrue(!RenewalSchedule.isExpired(enrollment, expires - 1))
        assertTrue(RenewalSchedule.isExpired(enrollment, expires))
        val unreadable = enrollment.renewed("t", "c", "r", "next month", start)
        assertTrue(RenewalSchedule.isDue(unreadable, start) && RenewalSchedule.isExpired(unreadable, start))
    }

    @Test
    fun renewalSignsTheChallengeAndStoresTheNewCredential() {
        val keys = SoftwareKeys().apply { create() }
        val vault = InMemoryCredentialVault(enrollment)
        val renewNonce = "renew-nonce-0123456789"
        val http =
            StubHttp { call ->
                assertEquals("mobile.renew", call.method)
                assertEquals("Bearer old-token", call.request.headers["Authorization"])
                val proof = call.param("proof")
                if (proof == null) {
                    StubHttp.ok(
                        call,
                        """{"state":"challenge","enrollmentId":"$ENROLLMENT","credentialId":"cred_1",""" +
                            """"challenge":{"nonce":"$renewNonce","expiresAt":"2026-12-11T10:01:00.000Z"}}""",
                    )
                } else {
                    val message = ProofMessage.renewal(ENROLLMENT, "ws-7f3a", "cred_1", renewNonce)!!
                    assertTrue(Vectors.verifies(keys.key!!.publicKeyDer, message, Vectors.decode64(proof)))
                    StubHttp.ok(
                        call,
                        """{"state":"renewed","credential":{"token":"new-token","credentialId":"cred_2","enrollmentId":"$ENROLLMENT",""" +
                            """"workspaceId":"ws-7f3a","principalId":"human-a","policyRevision":"rev-2","expiresAt":"2027-01-20T10:00:00.000Z"}}""",
                    )
                }
            }
        val clock = ManualClock(start + 1000)
        val outcome = CredentialRenewer(PinnedOrigin.parse(enrollment.origin)!!, http, keys, vault, clock).renew(enrollment)
        val renewed = assertIs<RenewalOutcome.Renewed>(outcome).enrollment
        assertEquals("new-token", renewed.token)
        assertEquals("cred_2", renewed.credentialId)
        assertEquals("rev-2", renewed.policyRevision)
        assertEquals(start + 1000, renewed.receivedAtMillis)
        assertEquals(renewed, vault.load())
    }

    @Test
    fun renewalRefusals() {
        val keys = SoftwareKeys().apply { create() }
        fun renew(handler: (Call) -> HttpReply, store: DeviceKeyStore = keys) =
            CredentialRenewer(PinnedOrigin.parse(enrollment.origin)!!, StubHttp(handler), store, InMemoryCredentialVault(), ManualClock(start)).renew(enrollment)
        assertEquals(RenewalOutcome.Revoked, renew({ StubHttp.error(it, "AUTH_INVALID") }))
        assertEquals(RenewalOutcome.NotRenewed(retryable = true), renew({ StubHttp.error(it, "MOBILE_RATE_LIMITED", retryable = true) }))
        val otherCredential = { call: Call ->
            StubHttp.ok(call, """{"state":"challenge","enrollmentId":"$ENROLLMENT","credentialId":"cred_9","challenge":{"nonce":"n","expiresAt":"2026-12-11T10:01:00.000Z"}}""")
        }
        assertEquals(RenewalOutcome.NotRenewed(retryable = false), renew(otherCredential))
        val challenge = { call: Call ->
            StubHttp.ok(call, """{"state":"challenge","enrollmentId":"$ENROLLMENT","credentialId":"cred_1","challenge":{"nonce":"n","expiresAt":"2026-12-11T10:01:00.000Z"}}""")
        }
        assertEquals(RenewalOutcome.NotRenewed(retryable = false), renew(challenge, SoftwareKeys()), "no key, no renewal")
        val other = CredentialRenewer(PinnedOrigin.parse("https://elsewhere.example")!!, StubHttp(challenge), keys, InMemoryCredentialVault(), ManualClock(start))
        assertEquals(RenewalOutcome.NotRenewed(retryable = false), other.renew(enrollment), "only the pinned origin renews")
        assertNotNull(keys.key)
    }

    @Test
    fun lifecycleChoosesPairingOrReadingAndForgets() {
        val keys = SoftwareKeys().apply { create() }
        val vault = InMemoryCredentialVault(enrollment)
        val lifecycle = CompanionLifecycle(vault, keys)
        assertIs<CompanionPhase.Paired>(lifecycle.phase(start))
        assertEquals(null, lifecycle.phaseAfter(SessionTerminal.IDENTITY_MISMATCH))
        assertNotNull(vault.load(), "a mismatch keeps the credential for review on the desktop")
        assertEquals(CompanionPhase.NeedsPairing(PairingReason.REVOKED), lifecycle.phaseAfter(SessionTerminal.REVOKED))
        assertNull(vault.load())
        assertNull(keys.key)
        assertEquals(CompanionPhase.NeedsPairing(null), lifecycle.phase(start))
        vault.save(enrollment)
        assertEquals(CompanionPhase.NeedsPairing(PairingReason.EXPIRED), lifecycle.phase(enrollment.expiresAtMillis!!))
        assertNull(vault.load())
        val broken =
            object : CredentialVault {
                override fun load(): StoredEnrollment = throw VaultException(VaultFailure.CORRUPT)

                override fun save(enrollment: StoredEnrollment) = Unit

                override fun clear() = Unit
            }
        assertEquals(CompanionPhase.NeedsPairing(PairingReason.UNREADABLE), CompanionLifecycle(broken, keys).phase(start))
    }

    private companion object {
        const val ENROLLMENT = "enr_0123456789abcdef"
    }
}
