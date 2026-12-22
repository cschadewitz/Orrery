// The push registration state machine: inputs, retries, rotation, re-pairing, ending and Forget, and
// alerts as an explicit, reversible choice apart from the system permission.
package com.schadewitz.orrery.companion.client

import java.io.IOException
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlin.concurrent.thread

class PushControllerTest {
    private val clock = ManualClock(wall = 5_000_000)
    private val store = InMemoryPushStateStore()
    private val loop = ManualLoop()
    private val phases = mutableListOf<PushPhase>()
    private var revoked = 0

    private val platform = FakePlatform()

    private fun controller(http: HttpExchange, store: PushStateStore = this.store): PushController =
        PushController(
            PushRegistrar(http, store, APP_ID, clock),
            platform,
            loop,
            PushBackoff(baseMillis = 1_000, capMillis = 8_000),
            onRevoked = { revoked++ },
            onPhase = { phases += it },
        )

    /** Paired, notifications allowed and alerts chosen: what every register needs. */
    private fun PushController.on(enrollment: StoredEnrollment = pushEnrollment()) {
        alerts(true)
        optIn()
        adopt(enrollment)
    }

    /** A daemon whose register answers come from [answers] in turn, then succeed. */
    private fun flaky(vararg answers: (Call) -> HttpReply): StubHttp {
        val next = AtomicInteger()
        return pushDaemon { call -> answers.getOrNull(next.getAndIncrement())?.invoke(call) ?: StubHttp.ok(call, """{"registered":true}""") }
    }

    private fun StubHttp.registers(): Int = methods().count { it == PushRegistrar.REGISTER_METHOD }

    /** The oldest fetch still held answers with [token]: Firebase handing it over to the lifecycle that asked. */
    private fun handOver(token: FcmToken) {
        loop.drain()
        platform.answer(TokenFetch.Fetched(token))
    }

    @Test
    fun `never registers without an enrollment`() {
        val http = pushDaemon()
        val push = controller(http)
        push.tokenChanged()
        push.alerts(true)
        push.refresh()
        loop.drain()
        assertEquals(PushPhase.IDLE, push.phase)
        assertEquals(0, http.calls.size)
        assertEquals(0, platform.starts)
    }

    @Test
    fun `a token the daemon would refuse is reported as failed and never sent`() {
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        handOver(TOKEN_A)
        loop.drain()
        // Firebase rotates to a token the daemon would refuse: the signal fetches again, and the fetch says so.
        push.tokenChanged()
        loop.drain()
        assertEquals(2, platform.starts)
        platform.answer(TokenFetch.Failed(PushUnavailable.TOKEN_FAILED))
        loop.drain()
        assertEquals(PushPhase.UNAVAILABLE, push.phase)
        assertEquals(PushUnavailable.TOKEN_FAILED, push.unavailable)
        assertEquals(1, http.registers())
        assertEquals(0, loop.pendingTimers())
        // A valid token afterwards registers as usual.
        push.tokenChanged()
        handOver(TOKEN_B)
        loop.drain()
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(2, http.registers())
        assertEquals(TOKEN_B.value, http.calls.last().param("token"))
    }

    @Test
    fun `waits for the choice, the permission and a token, then registers once`() {
        val http = pushDaemon()
        val push = controller(http)
        push.adopt(pushEnrollment())
        push.alerts(true)
        push.tokenChanged()
        loop.drain()
        // Allowed by the system but not chosen: off, and a rotation reported anyway fetches nothing.
        assertEquals(PushPhase.OFF, push.phase)
        assertEquals(0, platform.starts)
        push.optIn()
        loop.drain()
        assertEquals(PushPhase.WAITING, push.phase)
        assertEquals(1, platform.starts)
        handOver(TOKEN_A)
        loop.drain()
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(1, http.registers())
        // A rotation signal that hands over the same token, and a foreground, send nothing new.
        push.tokenChanged()
        handOver(TOKEN_A)
        push.refresh()
        loop.drain()
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(1, http.registers())
        assertEquals(2, platform.starts)
    }

    @Test
    fun `a rotated token registers again`() {
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        handOver(TOKEN_A)
        loop.drain()
        // The signal carries no token that is used: the token is fetched again, and that answer registers.
        push.tokenChanged()
        handOver(TOKEN_B)
        loop.drain()
        assertEquals(2, http.registers())
        assertEquals(TOKEN_B.value, http.calls.last().param("token"))
    }

    @Test
    fun `a renewed credential registers again with the new bearer, and another enrollment's renewal is ignored`() {
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        handOver(TOKEN_A)
        loop.drain()
        push.renewed(pushEnrollment(enrollmentId = "enr_other", credentialId = "cred_x", bearer = "other"))
        loop.drain()
        assertEquals(1, http.registers())
        push.renewed(pushEnrollment(credentialId = "cred_2", bearer = "renewed"))
        loop.drain()
        assertEquals(2, http.registers())
        assertEquals("Bearer renewed", http.calls.last().request.headers["Authorization"])
    }

    @Test
    fun `retryable failures back off exponentially up to the cap, then succeed`() {
        val offline: (Call) -> HttpReply = { throw IOException("offline") }
        val http = flaky(offline, offline, offline, offline, offline)
        val push = controller(http)
        push.on()
        handOver(TOKEN_A)
        loop.drain()
        assertEquals(PushPhase.RETRYING, push.phase)
        for ((wait, expectedCalls) in listOf(1_000L to 2, 2_000L to 3, 4_000L to 4, 8_000L to 5, 8_000L to 6)) {
            loop.advance(wait - 1)
            assertEquals(expectedCalls - 1, http.registers(), "early at $expectedCalls")
            loop.advance(1)
            assertEquals(expectedCalls, http.registers())
        }
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(0, loop.pendingTimers())
    }

    @Test
    fun `a failure a retry cannot fix waits for the next input`() {
        val http = flaky({ c -> StubHttp.ok(c, """{"registered":false}""") })
        val push = controller(http)
        push.on()
        handOver(TOKEN_A)
        loop.drain()
        assertEquals(PushPhase.UNAVAILABLE, push.phase)
        assertEquals(PushUnavailable.REGISTRATION_REFUSED, push.unavailable)
        loop.advance(60_000)
        assertEquals(1, http.registers())
        push.refresh()
        loop.drain()
        assertEquals(PushPhase.REGISTERED, push.phase)
    }

    @Test
    fun `a daemon without push is unsupported and not retried`() {
        val http = pushDaemon { c -> StubHttp.error(c, DaemonErrorCode.PROTOCOL_METHOD) }
        val push = controller(http)
        push.on()
        handOver(TOKEN_A)
        loop.drain()
        loop.advance(60_000)
        assertEquals(PushPhase.UNAVAILABLE, push.phase)
        assertEquals(PushUnavailable.UNSUPPORTED, push.unavailable)
        assertEquals(1, http.registers())
    }

    @Test
    fun `a refused credential reports revoked once and does not retry`() {
        val http = pushDaemon { c -> StubHttp.error(c, DaemonErrorCode.AUTH_INVALID) }
        val push = controller(http)
        push.on()
        handOver(TOKEN_A)
        loop.drain()
        loop.advance(60_000)
        assertEquals(1, revoked)
        assertEquals(1, http.registers())
    }

    @Test
    fun `alerts switched off stop the retries`() {
        val http = pushDaemon { throw IOException("offline") }
        val push = controller(http)
        push.on()
        handOver(TOKEN_A)
        loop.drain()
        push.alerts(false)
        loop.drain()
        loop.advance(60_000)
        assertEquals(PushPhase.OFF, push.phase)
        assertEquals(1, http.registers())
    }

    @Test
    fun `Forget unregisters with the credential, stops, and a retry timer from before does nothing`() {
        val http = flaky({ throw IOException("offline") })
        val push = controller(http)
        push.on()
        handOver(TOKEN_A)
        loop.drain()
        assertEquals(PushPhase.RETRYING, push.phase)
        val unpairing = push.unpair()
        loop.drain()
        assertTrue(unpairing.await(0))
        assertEquals(listOf(PushRegistrar.REGISTER_METHOD, PushRegistrar.UNREGISTER_METHOD), http.methods())
        assertEquals("Bearer device-token", http.calls.last().request.headers["Authorization"])
        loop.advance(60_000)
        push.refresh()
        push.alerts(true)
        loop.drain()
        assertEquals(PushPhase.IDLE, push.phase)
        assertEquals(2, http.calls.size)
    }

    @Test
    fun `Forget while unpaired calls nothing and still finishes`() {
        val http = pushDaemon()
        val push = controller(http)
        val unpairing = push.unpair()
        assertFalse(unpairing.await(0))
        loop.drain()
        assertTrue(unpairing.await(0))
        assertEquals(0, http.calls.size)
    }

    @Test
    fun `Forget is best effort when the daemon cannot be reached`() {
        val http = StubHttp { throw IOException("offline") }
        val push = controller(http)
        push.adopt(pushEnrollment())
        val unpairing = push.unpair()
        loop.drain()
        assertTrue(unpairing.await(0))
        assertEquals(listOf(PushRegistrar.UNREGISTER_METHOD), http.methods())
    }

    @Test
    fun `a revocation forgets without calling, and a new pairing with a new token registers`() {
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        handOver(TOKEN_A)
        loop.drain()
        push.ended()
        loop.drain()
        assertEquals(PushPhase.IDLE, push.phase)
        assertEquals(1, http.calls.size)
        assertEquals(null, store.load().registration)
        // Firebase stopped and the choice cleared: a new pairing asks again.
        assertEquals(1, platform.stops)
        assertEquals(AlertsConsent.UNASKED, push.consent)
        assertEquals(AlertsConsent.UNASKED, store.load().consent)
        // The old enrollment never registers again, even if a stale adopt arrives.
        push.optIn()
        push.adopt(pushEnrollment())
        handOver(TOKEN_A)
        loop.drain()
        assertEquals(PushPhase.IDLE, push.phase)
        assertEquals(1, http.calls.size)
        // Re-pairing: a new enrollment, and the app fetches a token again.
        push.adopt(pushEnrollment(enrollmentId = "enr_2", credentialId = "cred_new", bearer = "new-bearer"))
        handOver(TOKEN_B)
        loop.drain()
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals("Bearer new-bearer", http.calls.last().request.headers["Authorization"])
    }

    @Test
    fun `after Forget a new pairing registers the next token`() {
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        handOver(TOKEN_A)
        loop.drain()
        push.unpair()
        push.adopt(pushEnrollment(enrollmentId = "enr_2"))
        loop.drain()
        // Forget cleared the choice: the new pairing is off until it is chosen again.
        assertEquals(PushPhase.OFF, push.phase)
        push.optIn()
        loop.drain()
        // The token was dropped with the pairing: nothing registers until a new one arrives.
        assertEquals(PushPhase.WAITING, push.phase)
        handOver(TOKEN_B)
        loop.drain()
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(
            listOf(PushRegistrar.REGISTER_METHOD, PushRegistrar.UNREGISTER_METHOD, PushRegistrar.REGISTER_METHOD),
            http.methods(),
        )
    }

    @Test
    fun `the backoff doubles to its cap and jitter stays within it`() {
        val backoff = PushBackoff(baseMillis = 5_000, capMillis = 30 * 60 * 1000L)
        assertEquals(listOf(5_000L, 10_000L, 20_000L, 40_000L), (0..3).map(backoff::delay))
        assertEquals(30 * 60 * 1000L, backoff.delay(20))
        assertEquals(30 * 60 * 1000L, backoff.delay(Int.MAX_VALUE))
        val jittered = PushBackoff(baseMillis = 5_000, capMillis = 60_000, jitter = { it * 100 })
        assertEquals(60_000L, jittered.delay(0))
        assertEquals(0L, PushBackoff(jitter = { -5 }).delay(0))
    }

    @Test
    fun `phases are reported in order`() {
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        handOver(TOKEN_A)
        loop.drain()
        assertEquals(listOf(PushPhase.WAITING, PushPhase.REGISTERING, PushPhase.REGISTERED), phases)
    }

    // Opt-in and opt-out (#1848 review): whether a register or an unregister is actually sent.

    @Test
    fun `first pair before Android 13, notifications on by default and nothing chosen, registers nothing`() {
        platform.tokens += TOKEN_A
        val http = pushDaemon()
        val push = controller(http)
        // Android 12 and earlier: the system reports notifications allowed without being asked.
        push.alerts(true)
        push.adopt(pushEnrollment())
        push.refresh()
        loop.drain()
        loop.advance(60_000)
        assertEquals(AlertsConsent.UNASKED, push.consent)
        assertEquals(PushPhase.OFF, push.phase)
        assertEquals(0, http.calls.size)
        assertEquals(0, platform.starts)
        assertFalse(store.load().pushStarted)
    }

    @Test
    fun `Not now registers nothing and starts nothing, and is kept`() {
        platform.tokens += TOKEN_A
        val http = pushDaemon()
        val push = controller(http)
        push.alerts(true)
        push.adopt(pushEnrollment())
        push.decline()
        push.refresh()
        loop.drain()
        assertEquals(PushPhase.OFF, push.phase)
        assertEquals(0, http.calls.size)
        assertEquals(0, platform.starts)
        assertEquals(0, platform.stops)
        assertEquals(AlertsConsent.DECLINED, store.load().consent)
        // A relaunch reads the choice back.
        val again = controller(http)
        assertEquals(AlertsConsent.DECLINED, again.consent)
        again.alerts(true)
        again.adopt(pushEnrollment())
        loop.drain()
        assertEquals(0, http.calls.size)
    }

    @Test
    fun `Turn on starts Firebase, fetches a token and registers`() {
        platform.tokens += TOKEN_A
        val http = pushDaemon()
        val push = controller(http)
        push.alerts(true)
        push.adopt(pushEnrollment())
        push.optIn()
        loop.drain()
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(1, platform.starts)
        assertEquals(listOf(PushRegistrar.REGISTER_METHOD), http.methods())
        assertEquals(TOKEN_A.value, http.calls.single().param("token"))
        assertEquals(AlertsConsent.OPTED_IN, store.load().consent)
        assertTrue(store.load().pushStarted)
    }

    @Test
    fun `Turn on before the system prompt is answered waits, and a refusal registers nothing`() {
        platform.tokens += TOKEN_A
        val http = pushDaemon()
        val push = controller(http)
        // Android 13 and later: chosen first, then the system asks.
        push.alerts(false)
        push.adopt(pushEnrollment())
        push.optIn()
        loop.drain()
        assertEquals(PushPhase.OFF, push.phase)
        assertEquals(0, platform.starts)
        assertEquals(0, http.calls.size)
        push.alerts(true)
        loop.drain()
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(1, http.registers())
    }

    @Test
    fun `notifications revoked while away are noticed at relaunch, withdrawn and stopped, with no register`() {
        platform.tokens += TOKEN_A
        val http = pushDaemon()
        controller(http).on()
        loop.drain()
        assertEquals(listOf(PushRegistrar.REGISTER_METHOD), http.methods())
        // The process dies; the person switches Orrery's notifications off in the system settings.
        val relaunched = controller(http)
        assertEquals(AlertsConsent.OPTED_IN, relaunched.consent)
        relaunched.alerts(false)
        relaunched.adopt(pushEnrollment())
        relaunched.refresh()
        loop.drain()
        assertEquals(listOf(PushRegistrar.REGISTER_METHOD, PushRegistrar.UNREGISTER_METHOD), http.methods())
        assertEquals("Bearer device-token", http.calls.last().request.headers["Authorization"])
        assertEquals(1, platform.stops)
        assertEquals(1, platform.starts)
        assertEquals(PushPhase.OFF, relaunched.phase)
        assertNull(store.load().registration)
        assertNull(store.load().pendingUnregister)
        assertFalse(store.load().pushStarted)
        // The choice is kept: only the system switch is off. Later foregrounds send nothing more.
        assertEquals(AlertsConsent.OPTED_IN, store.load().consent)
        relaunched.refresh()
        loop.drain()
        assertEquals(2, http.calls.size)
        assertEquals(1, platform.stops)
    }

    @Test
    fun `before the permission is known at relaunch nothing is withdrawn or registered`() {
        platform.tokens += TOKEN_A
        val http = pushDaemon()
        controller(http).on()
        loop.drain()
        val relaunched = controller(http)
        relaunched.adopt(pushEnrollment())
        loop.drain()
        assertEquals(PushPhase.WAITING, relaunched.phase)
        assertEquals(1, http.calls.size)
        assertEquals(0, platform.stops)
    }

    @Test
    fun `Turn off withdraws the address and stops Firebase, and Turn on again registers a fresh token`() {
        platform.tokens += listOf(TOKEN_A, TOKEN_B)
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        loop.drain()
        push.decline()
        loop.drain()
        assertEquals(listOf(PushRegistrar.REGISTER_METHOD, PushRegistrar.UNREGISTER_METHOD), http.methods())
        assertEquals(1, platform.stops)
        assertEquals(PushPhase.OFF, push.phase)
        // A rotation Firebase reports late fetches nothing while alerts are off.
        push.tokenChanged()
        loop.drain()
        assertEquals(2, http.calls.size)
        assertEquals(1, platform.starts)
        // Re-enable: Firebase starts again, a fresh token is fetched and registered for the same enrollment.
        push.optIn()
        loop.drain()
        assertEquals(2, platform.starts)
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(
            listOf(PushRegistrar.REGISTER_METHOD, PushRegistrar.UNREGISTER_METHOD, PushRegistrar.REGISTER_METHOD),
            http.methods(),
        )
        assertEquals(TOKEN_B.value, http.calls.last().param("token"))
    }

    @Test
    fun `notifications switched back on in the system register again`() {
        platform.tokens += listOf(TOKEN_A, TOKEN_B)
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        loop.drain()
        push.alerts(false)
        loop.drain()
        push.alerts(true)
        loop.drain()
        assertEquals(
            listOf(PushRegistrar.REGISTER_METHOD, PushRegistrar.UNREGISTER_METHOD, PushRegistrar.REGISTER_METHOD),
            http.methods(),
        )
        assertEquals(listOf(1, 2), listOf(platform.stops, platform.starts))
        assertEquals(PushPhase.REGISTERED, push.phase)
    }

    @Test
    fun `an unregister that fails is kept as owed, retried a bounded number of times, then at the next foreground`() {
        platform.tokens += TOKEN_A
        var offline = false
        val http =
            StubHttp { call ->
                if (offline) throw IOException("offline")
                when (call.method) {
                    PushRegistrar.REGISTER_METHOD -> StubHttp.ok(call, """{"registered":true}""")
                    else -> StubHttp.ok(call, """{"unregistered":true}""")
                }
            }
        val push = controller(http)
        push.on()
        loop.drain()
        offline = true
        push.decline()
        loop.drain()
        assertEquals("enr_1", store.load().pendingUnregister)
        // Firebase stops anyway: its token is deleted, so the address the daemon keeps reaches nothing.
        assertEquals(1, platform.stops)
        fun unregisters() = http.methods().count { it == PushRegistrar.UNREGISTER_METHOD }
        assertEquals(1, unregisters())
        loop.advance(10 * 60_000)
        assertEquals(1 + PushController.MAX_UNREGISTER_RETRIES, unregisters())
        assertEquals(0, loop.pendingTimers())
        assertEquals("enr_1", store.load().pendingUnregister)
        // Relaunch while still offline: the owed unregister is tried again.
        val relaunched = controller(http)
        relaunched.alerts(true)
        relaunched.adopt(pushEnrollment())
        loop.drain()
        assertEquals(2 + PushController.MAX_UNREGISTER_RETRIES, unregisters())
        loop.advance(10 * 60_000)
        // Back online: the next foreground sends it, and it is no longer owed.
        offline = false
        relaunched.refresh()
        loop.drain()
        assertNull(store.load().pendingUnregister)
        // Only the register from before Turn off: nothing registered while off.
        assertEquals(1, http.registers())
        val sent = unregisters()
        relaunched.refresh()
        loop.drain()
        assertEquals(sent, unregisters())
        assertEquals(1, platform.stops)
    }

    @Test
    fun `an owed unregister is dropped by a Turn on, whose register replaces the address`() {
        platform.tokens += listOf(TOKEN_A, TOKEN_B)
        var offline = false
        val http =
            StubHttp { call ->
                if (offline && call.method == PushRegistrar.UNREGISTER_METHOD) throw IOException("offline")
                when (call.method) {
                    PushRegistrar.REGISTER_METHOD -> StubHttp.ok(call, """{"registered":true}""")
                    else -> StubHttp.ok(call, """{"unregistered":true}""")
                }
            }
        val push = controller(http)
        push.on()
        loop.drain()
        offline = true
        push.decline()
        loop.drain()
        assertEquals("enr_1", store.load().pendingUnregister)
        push.optIn()
        loop.drain()
        loop.advance(10 * 60_000)
        assertNull(store.load().pendingUnregister)
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(1, http.methods().count { it == PushRegistrar.UNREGISTER_METHOD })
    }

    @Test
    fun `Forget clears the choice, unregisters and stops Firebase`() {
        platform.tokens += TOKEN_A
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        loop.drain()
        assertTrue(push.unpair().also { loop.drain() }.await(0))
        assertEquals(listOf(PushRegistrar.REGISTER_METHOD, PushRegistrar.UNREGISTER_METHOD), http.methods())
        assertEquals(1, platform.stops)
        assertEquals(AlertsConsent.UNASKED, push.consent)
        assertEquals(PushLocalState(), store.load())
        // The next pairing, with notifications allowed, registers nothing until chosen again.
        push.adopt(pushEnrollment(enrollmentId = "enr_2"))
        loop.drain()
        assertEquals(2, http.calls.size)
        assertEquals(PushPhase.OFF, push.phase)
    }

    @Test
    fun `a record from before the choice was kept is withdrawn, not registered`() {
        // Version 1 kept no choice: an address it registered is not taken as chosen.
        store.save(
            PushLocalState.decode(
                """{"v":1,"askedForAlerts":true,"registration":{"enrollmentId":"enr_1","credentialId":"cred_1","tokenDigest":"d","provider":"fcm","registeredAtMillis":1}}"""
                    .toByteArray(),
            ),
        )
        val http = pushDaemon()
        val push = controller(http)
        push.alerts(true)
        push.adopt(pushEnrollment())
        loop.drain()
        assertEquals(listOf(PushRegistrar.UNREGISTER_METHOD), http.methods())
        assertEquals(1, platform.stops)
        assertEquals(PushLocalState(), store.load())
    }

    @Test
    fun `a build without a Firebase config never starts or registers`() {
        platform.configured = false
        platform.tokens += TOKEN_A
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        push.tokenChanged()
        loop.drain()
        assertEquals(0, http.calls.size)
        assertEquals(0, platform.starts)
    }

    // Lifecycles (#1848 review): cold start, callbacks from an earlier lifecycle, serialized teardown.

    /** A vault that holds [stored], or fails to read when [unreadable]; counts reads. */
    private class TestVault(private val stored: StoredEnrollment?, private val unreadable: Boolean = false) : CredentialVault {
        var reads = 0

        override fun load(): StoredEnrollment? {
            reads++
            if (unreadable) throw VaultException(VaultFailure.CORRUPT)
            return stored
        }

        override fun save(enrollment: StoredEnrollment) = error("read only")

        override fun clear() = error("read only")
    }

    /** Before the test enrollment's expiry (2027-01-10). */
    private val beforeExpiry = 1_700_000_000_000L

    /** After it. */
    private val afterExpiry = 1_900_000_000_000L

    /** What a process that ran with alerts on leaves behind. */
    private fun leftOn(): PushLocalState {
        platform.tokens += TOKEN_A
        controller(pushDaemon()).on()
        loop.drain()
        val left = store.load()
        assertEquals(AlertsConsent.OPTED_IN, left.consent)
        assertTrue(left.pushStarted)
        return left
    }

    /** As the app's Application does: decide, then retire through the controller when told to. */
    private fun coldStart(
        http: HttpExchange,
        vault: CredentialVault,
        now: Long,
        authorization: AlertAuthorization = AlertAuthorization.ALLOWED,
    ): Pair<PushColdStart, PushController> {
        val push = controller(http)
        val decision = PushColdStart.decide(store.load(), platform.configured, authorization) { CompanionLifecycle.usable(vault, now) }
        if (decision == PushColdStart.RETIRE) push.ended()
        loop.drain()
        return decision to push
    }

    @Test
    fun `a cold start with an unreadable vault resumes nothing, registers nothing, and retires the push state`() {
        leftOn()
        val startsBefore = platform.starts
        val http = pushDaemon()
        val (decision, push) = coldStart(http, TestVault(pushEnrollment(), unreadable = true), beforeExpiry)
        assertEquals(PushColdStart.RETIRE, decision)
        assertEquals(startsBefore, platform.starts)
        assertEquals(0, http.calls.size)
        // The daemon dropped nothing it can be asked about without a credential: Firebase is torn down, the choice cleared.
        assertEquals(1, platform.stops)
        assertEquals(PushLocalState(), store.load())
        assertEquals(AlertsConsent.UNASKED, push.consent)
        assertEquals(PushPhase.IDLE, push.phase)
    }

    @Test
    fun `a cold start with an expired or missing enrollment resumes nothing and registers nothing`() {
        leftOn()
        val startsBefore = platform.starts
        val http = pushDaemon()
        val (expired, _) = coldStart(http, TestVault(pushEnrollment()), afterExpiry)
        assertEquals(PushColdStart.RETIRE, expired)
        assertEquals(startsBefore, platform.starts)
        assertEquals(0, http.calls.size)
        assertEquals(PushLocalState(), store.load())
        // Missing: the same.
        store.save(PushLocalState(consent = AlertsConsent.OPTED_IN, pushStarted = true))
        val (missing, _) = coldStart(http, TestVault(null), beforeExpiry)
        assertEquals(PushColdStart.RETIRE, missing)
        assertEquals(startsBefore, platform.starts)
        assertEquals(0, http.calls.size)
    }

    @Test
    fun `a cold start resumes only with the choice, the permission and a usable enrollment`() {
        val left = leftOn()
        val vault = TestVault(pushEnrollment())
        fun decide(state: PushLocalState, authorization: AlertAuthorization, configured: Boolean = true) =
            PushColdStart.decide(state, configured, authorization) { CompanionLifecycle.usable(vault, beforeExpiry) }
        assertEquals(PushColdStart.RESUME, decide(left, AlertAuthorization.ALLOWED))
        // Notifications switched off while away, or not yet answered: nothing starts; the next adopt withdraws.
        assertEquals(PushColdStart.STAY, decide(left, AlertAuthorization.REFUSED))
        assertEquals(PushColdStart.STAY, decide(left, AlertAuthorization.UNDECIDED))
        assertEquals(PushColdStart.STAY, decide(left.copy(consent = AlertsConsent.DECLINED), AlertAuthorization.ALLOWED))
        assertEquals(PushColdStart.STAY, decide(left.copy(pushStarted = false), AlertAuthorization.ALLOWED))
        assertEquals(PushColdStart.STAY, decide(left, AlertAuthorization.ALLOWED, configured = false))
        // Nothing remembered: the vault is not even read.
        val reads = vault.reads
        assertEquals(PushColdStart.STAY, decide(PushLocalState(), AlertAuthorization.ALLOWED))
        assertEquals(reads, vault.reads)
    }

    @Test
    fun `a token fetched for a pairing that was forgotten is dropped, and the new pairing registers only its own`() {
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        loop.drain()
        // The first pairing's fetch is still out when the person forgets and pairs again.
        assertEquals(1, platform.fetches.size)
        push.unpair()
        loop.drain()
        push.optIn()
        push.adopt(pushEnrollment(enrollmentId = "enr_2", credentialId = "cred_2", bearer = "new-bearer"))
        loop.drain()
        assertEquals(2, platform.starts)
        assertEquals(PushPhase.WAITING, push.phase)
        // The old lifecycle's answer arrives late, then the new one's.
        platform.answer(TokenFetch.Fetched(TOKEN_A))
        loop.drain()
        assertEquals(listOf(PushRegistrar.UNREGISTER_METHOD), http.methods())
        assertEquals(PushPhase.WAITING, push.phase)
        platform.answer(TokenFetch.Fetched(TOKEN_B))
        loop.drain()
        assertEquals(listOf(PushRegistrar.UNREGISTER_METHOD, PushRegistrar.REGISTER_METHOD), http.methods())
        assertEquals(TOKEN_B.value, http.calls.last().param("token"))
        assertEquals("Bearer new-bearer", http.calls.last().request.headers["Authorization"])
        assertEquals(PushPhase.REGISTERED, push.phase)
    }

    @Test
    fun `a token from before Turn off is dropped after Turn on, and a rotation during the teardown too`() {
        platform.holdStops = true
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        loop.drain()
        push.decline()
        loop.drain()
        assertTrue(push.tearingDown)
        // Firebase rotates the token while it is being deleted: nothing is fetched.
        push.tokenChanged()
        loop.drain()
        assertEquals(1, platform.starts)
        push.optIn()
        loop.drain()
        platform.finishStop(true)
        loop.drain()
        assertEquals(2, platform.starts)
        platform.answer(TokenFetch.Fetched(TOKEN_A))
        loop.drain()
        assertEquals(0, http.registers())
        platform.answer(TokenFetch.Fetched(TOKEN_B))
        loop.drain()
        assertEquals(1, http.registers())
        assertEquals(TOKEN_B.value, http.calls.last().param("token"))
    }

    @Test
    fun `Turn on while the teardown is still running waits for it before starting`() {
        platform.tokens += listOf(TOKEN_A, TOKEN_B)
        platform.holdStops = true
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        loop.drain()
        push.decline()
        loop.drain()
        assertEquals(1, platform.stops)
        push.optIn()
        push.refresh()
        loop.drain()
        // Nothing starts while the token and the installation are still being deleted.
        assertEquals(1, platform.starts)
        assertEquals(PushPhase.WAITING, push.phase)
        assertEquals(1, http.registers())
        assertTrue(store.load().pushStarted)
        platform.finishStop(true)
        loop.drain()
        assertEquals(2, platform.starts)
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(TOKEN_B.value, http.calls.last().param("token"))
        assertTrue(store.load().pushStarted)
        assertFalse(push.tearingDown)
    }

    @Test
    fun `off, on and off again during a teardown starts nothing`() {
        platform.tokens += listOf(TOKEN_A, TOKEN_B)
        platform.holdStops = true
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        loop.drain()
        push.decline()
        push.optIn()
        push.decline()
        loop.drain()
        platform.finishStop(true)
        loop.drain()
        assertEquals(1, platform.starts)
        assertEquals(1, platform.stops)
        assertEquals(PushPhase.OFF, push.phase)
        assertFalse(store.load().pushStarted)
    }

    @Test
    fun `a teardown that fails holds the next start back, says so, and Retry tears down again first`() {
        platform.tokens += listOf(TOKEN_A, TOKEN_B)
        platform.holdStops = true
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        loop.drain()
        push.decline()
        push.optIn()
        loop.drain()
        platform.finishStop(false)
        loop.drain()
        assertEquals(1, platform.starts)
        assertEquals(PushPhase.UNAVAILABLE, push.phase)
        assertEquals(PushUnavailable.TEARDOWN_FAILED, push.unavailable)
        assertTrue(store.load().pushStarted)
        // Retry: the teardown runs again, and only once it finished does Firebase start.
        push.refresh()
        loop.drain()
        assertEquals(2, platform.stops)
        assertEquals(1, platform.starts)
        platform.finishStop(true)
        loop.drain()
        assertEquals(2, platform.starts)
        assertEquals(PushPhase.REGISTERED, push.phase)
    }

    // Teardown kept across a relaunch, and rotation bound to the running lifecycle (#1848 review).

    /** As the app's Application decides at process start, against a usable enrollment. */
    private fun decideColdStart(): PushColdStart =
        PushColdStart.decide(store.load(), platform.configured, AlertAuthorization.ALLOWED) {
            CompanionLifecycle.usable(TestVault(pushEnrollment()), beforeExpiry)
        }

    /** Registered with TOKEN_A, then Turn off and Turn on again while the teardown is held: what a kill now leaves. */
    private fun turnedBackOnDuringTeardown(http: HttpExchange): PushController {
        platform.holdStops = true
        val push = controller(http)
        push.on()
        handOver(TOKEN_A)
        loop.drain()
        assertEquals(PushPhase.REGISTERED, push.phase)
        push.decline()
        push.optIn()
        loop.drain()
        assertEquals(1, platform.stops)
        assertEquals(PushPhase.WAITING, push.phase)
        val left = store.load()
        assertEquals(AlertsConsent.OPTED_IN, left.consent)
        assertTrue(left.pushStarted)
        assertTrue(left.cleanupPending, "kept as owed before the deletion began")
        return push
    }

    @Test
    fun `a process killed during a teardown finishes it after the relaunch before it starts or fetches`() {
        val http = pushDaemon()
        turnedBackOnDuringTeardown(http)
        // Killed: the held teardown never reports.
        platform.teardowns.clear()
        // The cold start does not resume on a token the unfinished deletion may still remove.
        assertEquals(PushColdStart.STAY, decideColdStart())
        val relaunched = controller(http)
        relaunched.tokenChanged()
        relaunched.alerts(true)
        relaunched.adopt(pushEnrollment())
        relaunched.refresh()
        loop.drain()
        // The teardown runs again first: nothing started, fetched or registered meanwhile.
        assertEquals(2, platform.stops)
        assertEquals(1, platform.starts)
        assertEquals(PushPhase.WAITING, relaunched.phase)
        assertTrue(relaunched.tearingDown)
        assertEquals(1, http.registers())
        platform.finishStop(true)
        loop.drain()
        assertFalse(store.load().cleanupPending)
        assertEquals(2, platform.starts)
        handOver(TOKEN_B)
        loop.drain()
        assertEquals(PushPhase.REGISTERED, relaunched.phase)
        assertEquals(TOKEN_B.value, http.calls.last().param("token"))
        assertTrue(store.load().pushStarted)
        // Finished: the next cold start resumes as usual.
        assertEquals(PushColdStart.RESUME, decideColdStart())
    }

    @Test
    fun `a teardown that failed before a relaunch is unavailable after it, and Retry finishes it before starting`() {
        val http = pushDaemon()
        val push = turnedBackOnDuringTeardown(http)
        platform.finishStop(false)
        loop.drain()
        assertEquals(PushUnavailable.TEARDOWN_FAILED, push.unavailable)
        assertTrue(store.load().cleanupPending)
        // Killed now. The relaunch neither resumes nor fetches before the teardown succeeded.
        assertEquals(PushColdStart.STAY, decideColdStart())
        val relaunched = controller(http)
        relaunched.alerts(true)
        relaunched.adopt(pushEnrollment())
        loop.drain()
        assertEquals(2, platform.stops)
        assertEquals(1, platform.starts)
        platform.finishStop(false)
        loop.drain()
        assertEquals(PushPhase.UNAVAILABLE, relaunched.phase)
        assertEquals(PushUnavailable.TEARDOWN_FAILED, relaunched.unavailable)
        assertTrue(relaunched.unavailable!!.retryable)
        assertEquals(1, platform.starts)
        assertEquals(1, http.registers())
        assertTrue(store.load().cleanupPending)
        // Retry: the teardown again, and only once it succeeded the start, the fetch and the register.
        relaunched.refresh()
        loop.drain()
        assertEquals(3, platform.stops)
        assertEquals(1, platform.starts)
        platform.finishStop(true)
        loop.drain()
        assertFalse(store.load().cleanupPending)
        assertEquals(2, platform.starts)
        handOver(TOKEN_B)
        loop.drain()
        assertEquals(PushPhase.REGISTERED, relaunched.phase)
        assertEquals(2, http.registers())
        assertEquals(TOKEN_B.value, http.calls.last().param("token"))
    }

    @Test
    fun `a teardown owed at relaunch with alerts off finishes without a start`() {
        val http = pushDaemon()
        turnedBackOnDuringTeardown(http)
        platform.teardowns.clear()
        val relaunched = controller(http)
        relaunched.alerts(false)
        relaunched.adopt(pushEnrollment())
        loop.drain()
        assertEquals(2, platform.stops)
        platform.finishStop(true)
        loop.drain()
        assertEquals(1, platform.starts)
        assertEquals(PushPhase.OFF, relaunched.phase)
        assertFalse(store.load().cleanupPending)
        assertFalse(store.load().pushStarted)
    }

    @Test
    fun `a rotation reported late, after a teardown and a new start, is taken only through a fetch of the new lifecycle`() {
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        handOver(TOKEN_A)
        loop.drain()
        push.decline()
        loop.drain()
        push.optIn()
        loop.drain()
        assertEquals(2, platform.starts)
        assertEquals(PushPhase.WAITING, push.phase)
        // The old lifecycle's onNewToken (a value or a refusal: the controller sees neither) arrives now.
        push.tokenChanged()
        loop.drain()
        // It registers nothing by itself; it asks for the token again, which supersedes the fetch still out.
        assertEquals(3, platform.starts)
        assertEquals(1, http.registers())
        platform.answer(TokenFetch.Fetched(TOKEN_A))
        loop.drain()
        assertEquals(1, http.registers())
        assertEquals(PushPhase.WAITING, push.phase)
        platform.answer(TokenFetch.Fetched(TOKEN_B))
        loop.drain()
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(2, http.registers())
        assertEquals(TOKEN_B.value, http.calls.last().param("token"))
        // A late refusal once registered: fetched again for this lifecycle; the current token changes nothing.
        push.tokenChanged()
        handOver(TOKEN_B)
        loop.drain()
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(2, http.registers())
        // And a refusal whose fetch from an earlier epoch fails late is dropped too.
        push.tokenChanged()
        loop.drain()
        push.tokenChanged()
        loop.drain()
        platform.answer(TokenFetch.Failed(PushUnavailable.TOKEN_FAILED))
        loop.drain()
        assertNull(push.unavailable)
        handOver(TOKEN_B)
        loop.drain()
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(2, http.registers())
    }

    @Test
    fun `a rotation reported while stopped, or before the relaunched process adopted, does nothing`() {
        platform.tokens += TOKEN_A
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        loop.drain()
        push.decline()
        loop.drain()
        push.tokenChanged()
        loop.drain()
        assertEquals(1, platform.starts)
        assertEquals(PushPhase.OFF, push.phase)
        assertEquals(2, http.calls.size)
        // Forgotten: the same.
        push.unpair()
        loop.drain()
        push.tokenChanged()
        loop.drain()
        assertEquals(1, platform.starts)
        assertEquals(PushPhase.IDLE, push.phase)
        // A process woken by a message (resumed at cold start, not adopted yet): nothing either.
        store.save(PushLocalState(consent = AlertsConsent.OPTED_IN, pushStarted = true))
        val woken = controller(http)
        woken.tokenChanged()
        loop.drain()
        assertEquals(1, platform.starts)
        assertEquals(3, http.calls.size)
        assertEquals(0, loop.pendingTimers())
    }

    @Test
    fun `a token fetch that fails is unavailable, registers nothing, and a foreground fetches again`() {
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        loop.drain()
        platform.answer(TokenFetch.Failed(PushUnavailable.NO_PLAY_SERVICES))
        loop.drain()
        assertEquals(PushPhase.UNAVAILABLE, push.phase)
        assertEquals(PushUnavailable.NO_PLAY_SERVICES, push.unavailable)
        assertEquals(0, http.calls.size)
        assertEquals(0, loop.pendingTimers())
        val shown = AlertsDisplay.of(true, push.consent, AlertAuthorization.ALLOWED, push.phase, push.unavailable)
        assertEquals(AlertsDisplay.Unavailable(PushUnavailable.NO_PLAY_SERVICES), shown)
        assertTrue((shown as AlertsDisplay.Unavailable).retry)
        push.refresh()
        loop.drain()
        assertEquals(2, platform.starts)
        assertEquals(PushPhase.WAITING, push.phase)
        platform.answer(TokenFetch.Failed(PushUnavailable.TOKEN_FAILED))
        loop.drain()
        assertEquals(PushUnavailable.TOKEN_FAILED, push.unavailable)
        push.refresh()
        loop.drain()
        platform.answer(TokenFetch.Fetched(TOKEN_A))
        loop.drain()
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(1, http.registers())
    }

    @Test
    fun `alerts show pending until the daemon confirms the address, then on`() {
        val offline: (Call) -> HttpReply = { throw IOException("offline") }
        val http = flaky(offline)
        val push = controller(http)
        fun shown() = AlertsDisplay.of(true, push.consent, AlertAuthorization.ALLOWED, push.phase, push.unavailable)
        push.on()
        loop.drain()
        // Started, no token yet.
        assertEquals(AlertsDisplay.Pending, shown())
        platform.answer(TokenFetch.Fetched(TOKEN_A))
        loop.drain()
        // The register did not go through: retrying, still not on.
        assertEquals(PushPhase.RETRYING, push.phase)
        assertEquals(AlertsDisplay.Pending, shown())
        loop.advance(1_000)
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(AlertsDisplay.On, shown())
    }

    // Durability (#1848 review): a step a relaunch must know about begins only once the store acknowledged it.

    /** Drains the loop on another thread, as the push loop runs, so a write can be held in the middle. */
    private inner class Elsewhere {
        @Volatile var failure: Throwable? = null
        val worker = thread { try { loop.drain() } catch (t: Throwable) { failure = t } }

        fun finish() {
            worker.join(5_000)
            assertFalse(worker.isAlive)
            failure?.let { throw it }
        }
    }

    private fun drainElsewhere() = Elsewhere()

    /** On with TOKEN_A registered, against [gated]. */
    private fun registeredOn(http: StubHttp, gated: GatedStore): PushController {
        platform.tokens += TOKEN_A
        val push = controller(http, gated)
        push.on()
        loop.drain()
        assertEquals(PushPhase.REGISTERED, push.phase)
        return push
    }

    @Test
    fun `the teardown does not begin until the store acknowledged that it is owed`() {
        val gated = GatedStore()
        val http = pushDaemon()
        val push = registeredOn(http, gated)
        gated.hold = { it.cleanupPending }
        gated.onAck = { before, after -> if (!before.cleanupPending && after.cleanupPending) assertEquals(0, platform.stops, "Firebase deleted before the owed teardown was kept") }
        push.decline()
        val worker = drainElsewhere()
        assertTrue(gated.entered.await(5, TimeUnit.SECONDS))
        // The write is held: the withdrawal went out, but nothing was deleted.
        assertEquals(0, platform.stops)
        assertEquals(listOf(PushRegistrar.REGISTER_METHOD, PushRegistrar.UNREGISTER_METHOD), http.methods())
        gated.release.countDown()
        worker.finish()
        assertEquals(1, platform.stops)
        assertEquals(PushPhase.OFF, push.phase)
        assertFalse(gated.load().cleanupPending)
    }

    @Test
    fun `Firebase does not start until the store acknowledged that it was started`() {
        val gated = GatedStore()
        val push = controller(pushDaemon(), gated)
        platform.tokens += TOKEN_A
        gated.hold = { it.pushStarted }
        gated.onAck = { before, after -> if (!before.pushStarted && after.pushStarted) assertEquals(0, platform.starts, "started before it was kept") }
        push.on()
        val worker = drainElsewhere()
        assertTrue(gated.entered.await(5, TimeUnit.SECONDS))
        assertEquals(0, platform.starts)
        gated.release.countDown()
        worker.finish()
        assertEquals(1, platform.starts)
        assertEquals(PushPhase.REGISTERED, push.phase)
    }

    @Test
    fun `a teardown the store refuses to mark as owed is not begun, alerts stay off, and Retry begins it once the store recovers`() {
        val gated = GatedStore()
        val http = pushDaemon()
        val push = registeredOn(http, gated)
        gated.refuse = { it.cleanupPending }
        push.decline()
        loop.drain()
        assertEquals(0, platform.stops)
        assertEquals(1, platform.starts)
        assertEquals(AlertsConsent.DECLINED, push.consent)
        assertEquals(PushPhase.UNAVAILABLE, push.phase)
        assertEquals(PushUnavailable.STATE_NOT_SAVED, push.unavailable)
        assertFalse(gated.load().cleanupPending)
        assertEquals(
            AlertsDisplay.Unavailable(PushUnavailable.STATE_NOT_SAVED),
            AlertsDisplay.of(true, push.consent, AlertAuthorization.ALLOWED, push.phase, push.unavailable),
        )
        // Retry while the store still refuses: still nothing deleted.
        push.refresh()
        loop.drain()
        assertEquals(0, platform.stops)
        assertEquals(PushUnavailable.STATE_NOT_SAVED, push.unavailable)
        gated.refuse = { false }
        push.refresh()
        loop.drain()
        assertEquals(1, platform.stops)
        assertEquals(PushPhase.OFF, push.phase)
        assertFalse(gated.load().pushStarted)
        assertEquals(1, http.registers())
    }

    @Test
    fun `a Turn off the store refuses holds in memory, and nothing is withdrawn or torn down until it is kept`() {
        val gated = GatedStore()
        val http = pushDaemon()
        val push = registeredOn(http, gated)
        gated.refuse = { true }
        push.decline()
        push.tokenChanged()
        loop.drain()
        assertEquals(AlertsConsent.DECLINED, push.consent)
        assertEquals(AlertsConsent.OPTED_IN, gated.load().consent)
        assertEquals(PushUnavailable.STATE_NOT_SAVED, push.unavailable)
        assertEquals(0, platform.stops)
        assertEquals(1, platform.starts)
        assertEquals(listOf(PushRegistrar.REGISTER_METHOD), http.methods())
        gated.refuse = { false }
        push.refresh()
        loop.drain()
        assertEquals(AlertsConsent.DECLINED, gated.load().consent)
        assertEquals(1, platform.stops)
        assertEquals(PushPhase.OFF, push.phase)
        assertEquals(listOf(PushRegistrar.REGISTER_METHOD, PushRegistrar.UNREGISTER_METHOD), http.methods())
    }

    @Test
    fun `a Turn on the store refuses starts, fetches and registers nothing, and Retry turns it on once kept`() {
        val gated = GatedStore()
        val http = pushDaemon()
        platform.tokens += TOKEN_A
        val push = controller(http, gated)
        gated.refuse = { true }
        push.on()
        loop.drain()
        assertEquals(AlertsConsent.UNASKED, push.consent)
        assertEquals(PushPhase.UNAVAILABLE, push.phase)
        assertEquals(PushUnavailable.STATE_NOT_SAVED, push.unavailable)
        assertEquals(0, platform.starts)
        assertEquals(0, http.calls.size)
        gated.refuse = { false }
        push.refresh()
        loop.drain()
        assertEquals(AlertsConsent.OPTED_IN, push.consent)
        assertEquals(AlertsConsent.OPTED_IN, gated.load().consent)
        assertEquals(1, platform.starts)
        assertEquals(PushPhase.REGISTERED, push.phase)
    }

    @Test
    fun `a start the store refuses to keep is not made, and Retry makes it once kept`() {
        val gated = GatedStore()
        val http = pushDaemon()
        platform.tokens += TOKEN_A
        val push = controller(http, gated)
        gated.refuse = { it.pushStarted }
        push.on()
        loop.drain()
        assertEquals(AlertsConsent.OPTED_IN, gated.load().consent)
        assertEquals(0, platform.starts)
        assertEquals(PushUnavailable.STATE_NOT_SAVED, push.unavailable)
        assertEquals(0, http.calls.size)
        gated.refuse = { false }
        push.refresh()
        loop.drain()
        assertEquals(1, platform.starts)
        assertEquals(PushPhase.REGISTERED, push.phase)
    }

    @Test
    fun `an owed unregister the store refuses schedules no retry and begins no teardown`() {
        val gated = GatedStore()
        var offline = false
        val http =
            StubHttp { call ->
                when (call.method) {
                    PushRegistrar.REGISTER_METHOD -> StubHttp.ok(call, """{"registered":true}""")
                    else -> if (offline) throw IOException("offline") else StubHttp.ok(call, """{"unregistered":true}""")
                }
            }
        val push = registeredOn(http, gated)
        offline = true
        gated.refuse = { it.pendingUnregister != null }
        push.decline()
        loop.drain()
        assertEquals(0, loop.pendingTimers())
        assertEquals(0, platform.stops)
        assertEquals(PushUnavailable.STATE_NOT_SAVED, push.unavailable)
        offline = false
        gated.refuse = { false }
        push.refresh()
        loop.drain()
        assertEquals(1, platform.stops)
        assertEquals(PushPhase.OFF, push.phase)
        assertNull(gated.load().pendingUnregister)
    }

    @Test
    fun `a finished teardown the store refuses to clear starts nothing on it, and Retry clears it`() {
        val gated = GatedStore()
        platform.tokens += listOf(TOKEN_A, TOKEN_B)
        platform.holdStops = true
        val http = pushDaemon()
        val push = controller(http, gated)
        push.on()
        loop.drain()
        push.decline()
        push.optIn()
        loop.drain()
        gated.refuse = { next -> gated.load().cleanupPending && !next.cleanupPending }
        platform.finishStop(true)
        loop.drain()
        // Still marked as owed: no start on it, and no teardown loop either.
        assertEquals(1, platform.starts)
        assertEquals(1, platform.stops)
        assertEquals(PushUnavailable.STATE_NOT_SAVED, push.unavailable)
        gated.refuse = { false }
        push.refresh()
        loop.drain()
        // The owed teardown runs again before the start.
        assertEquals(2, platform.stops)
        platform.finishStop(true)
        loop.drain()
        assertEquals(2, platform.starts)
        assertEquals(PushPhase.REGISTERED, push.phase)
    }

    // A refused save that still shows in the store's own reads (SharedPreferences changes memory
    // before the disk write fails) never counts as kept: Retry writes it again, and the step waits.

    @Test
    fun `a teardown marker refused but visible in memory is written again by Retry, and nothing is deleted until it is kept`() {
        val gated = GatedStore()
        val http = pushDaemon()
        val push = registeredOn(http, gated)
        gated.leak = true
        gated.refuse = { it.cleanupPending }
        push.decline()
        loop.drain()
        assertTrue(gated.load().cleanupPending, "the fixture shows the refused write")
        assertFalse(gated.durable.cleanupPending)
        assertEquals(0, platform.stops)
        assertEquals(PushUnavailable.STATE_NOT_SAVED, push.unavailable)
        val tried = gated.attempts.count { it.cleanupPending }
        push.refresh()
        loop.drain()
        assertTrue(gated.attempts.count { it.cleanupPending } > tried, "Retry did not write the marker again")
        assertEquals(0, platform.stops)
        assertEquals(PushUnavailable.STATE_NOT_SAVED, push.unavailable)
        gated.refuse = { false }
        push.refresh()
        loop.drain()
        assertEquals(1, platform.stops)
        assertEquals(PushPhase.OFF, push.phase)
        assertFalse(gated.durable.pushStarted)
        assertFalse(gated.durable.cleanupPending)
    }

    @Test
    fun `a start mark refused but visible in memory is written again by Retry, and nothing is fetched or registered until it is kept`() {
        val gated = GatedStore()
        val http = pushDaemon()
        platform.tokens += TOKEN_A
        val push = controller(http, gated)
        gated.leak = true
        gated.refuse = { it.pushStarted }
        push.on()
        loop.drain()
        assertTrue(gated.load().pushStarted, "the fixture shows the refused write")
        assertEquals(0, platform.starts)
        val tried = gated.attempts.count { it.pushStarted }
        push.refresh()
        loop.drain()
        assertTrue(gated.attempts.count { it.pushStarted } > tried, "Retry did not write the start again")
        assertEquals(0, platform.starts)
        assertEquals(0, http.calls.size)
        assertEquals(PushUnavailable.STATE_NOT_SAVED, push.unavailable)
        gated.refuse = { false }
        push.refresh()
        loop.drain()
        assertTrue(gated.durable.pushStarted)
        assertEquals(1, platform.starts)
        assertEquals(PushPhase.REGISTERED, push.phase)
    }

    @Test
    fun `a Turn on refused but visible in memory is written again by Retry, and nothing starts until it is kept`() {
        val gated = GatedStore()
        val http = pushDaemon()
        platform.tokens += TOKEN_A
        val push = controller(http, gated)
        gated.leak = true
        gated.refuse = { it.consent == AlertsConsent.OPTED_IN }
        push.on()
        loop.drain()
        assertEquals(AlertsConsent.OPTED_IN, gated.load().consent, "the fixture shows the refused write")
        assertEquals(AlertsConsent.UNASKED, push.consent)
        val tried = gated.attempts.count { it.consent == AlertsConsent.OPTED_IN }
        push.refresh()
        loop.drain()
        assertTrue(gated.attempts.count { it.consent == AlertsConsent.OPTED_IN } > tried, "Retry did not write the choice again")
        assertEquals(AlertsConsent.UNASKED, push.consent)
        assertEquals(AlertsConsent.UNASKED, push.storedState().consent)
        assertEquals(0, platform.starts)
        assertEquals(0, http.calls.size)
        gated.refuse = { false }
        push.refresh()
        loop.drain()
        assertEquals(AlertsConsent.OPTED_IN, gated.durable.consent)
        assertEquals(1, platform.starts)
        assertEquals(PushPhase.REGISTERED, push.phase)
    }

    @Test
    fun `an owed unregister refused but visible in memory is written again by Retry, with no retry timer or teardown until it is kept`() {
        val gated = GatedStore()
        var offline = false
        val http =
            StubHttp { call ->
                when (call.method) {
                    PushRegistrar.REGISTER_METHOD -> StubHttp.ok(call, """{"registered":true}""")
                    else -> if (offline) throw IOException("offline") else StubHttp.ok(call, """{"unregistered":true}""")
                }
            }
        val push = registeredOn(http, gated)
        offline = true
        gated.leak = true
        gated.refuse = { it.pendingUnregister != null }
        push.decline()
        loop.drain()
        assertEquals("enr_1", gated.load().pendingUnregister, "the fixture shows the refused write")
        assertNull(gated.durable.pendingUnregister)
        val tried = gated.attempts.count { it.pendingUnregister != null }
        push.refresh()
        loop.drain()
        assertTrue(gated.attempts.count { it.pendingUnregister != null } > tried, "Retry did not write the owed unregister again")
        assertEquals(0, loop.pendingTimers())
        assertEquals(0, platform.stops)
        assertEquals(PushUnavailable.STATE_NOT_SAVED, push.unavailable)
        // Kept now, though the daemon is still out of reach: the retry is scheduled and the teardown begins.
        gated.refuse = { false }
        push.refresh()
        loop.drain()
        assertEquals("enr_1", gated.durable.pendingUnregister)
        assertEquals(1, platform.stops)
        assertEquals(PushPhase.OFF, push.phase)
    }

    @Test
    fun `after a refused save a change back to the acknowledged state is still written`() {
        val gated = GatedStore()
        val http = pushDaemon()
        val push = registeredOn(http, gated)
        gated.leak = true
        gated.refuse = { true }
        // Turn off is refused, but shows in the store's memory.
        push.decline()
        loop.drain()
        assertEquals(AlertsConsent.DECLINED, gated.load().consent)
        // Turn on again equals what was acknowledged; the store may hold anything, so it is written.
        val before = gated.attempts.size
        push.optIn()
        loop.drain()
        assertTrue(gated.attempts.drop(before).any { it.consent == AlertsConsent.OPTED_IN }, "Turn on was not written")
        assertEquals(PushUnavailable.STATE_NOT_SAVED, push.unavailable)
        gated.refuse = { false }
        push.refresh()
        loop.drain()
        assertEquals(AlertsConsent.OPTED_IN, gated.load().consent)
        assertEquals(AlertsConsent.OPTED_IN, gated.durable.consent)
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(0, platform.stops)
    }

    @Test
    fun `what the alerts panel says for each choice, permission and phase`() {
        fun of(
            consent: AlertsConsent = AlertsConsent.OPTED_IN,
            authorization: AlertAuthorization = AlertAuthorization.ALLOWED,
            phase: PushPhase = PushPhase.REGISTERED,
            reason: PushUnavailable? = null,
            configured: Boolean = true,
        ) = AlertsDisplay.of(configured, consent, authorization, phase, reason)
        assertEquals(AlertsDisplay.Unavailable(PushUnavailable.NOT_CONFIGURED), of(configured = false))
        assertFalse(AlertsDisplay.Unavailable(PushUnavailable.NOT_CONFIGURED).retry)
        assertEquals(AlertsDisplay.Explain, of(consent = AlertsConsent.UNASKED))
        assertEquals(AlertsDisplay.Off, of(consent = AlertsConsent.DECLINED))
        assertEquals(AlertsDisplay.Permission, of(authorization = AlertAuthorization.UNDECIDED))
        assertEquals(AlertsDisplay.Denied, of(authorization = AlertAuthorization.REFUSED))
        assertEquals(AlertsDisplay.On, of())
        for (pending in listOf(PushPhase.IDLE, PushPhase.OFF, PushPhase.WAITING, PushPhase.REGISTERING, PushPhase.RETRYING)) {
            assertEquals(AlertsDisplay.Pending, of(phase = pending), "$pending")
        }
        assertEquals(AlertsDisplay.Unavailable(PushUnavailable.UNSUPPORTED), of(phase = PushPhase.UNAVAILABLE, reason = PushUnavailable.UNSUPPORTED))
        assertFalse(AlertsDisplay.Unavailable(PushUnavailable.UNSUPPORTED).retry)
        assertTrue(AlertsDisplay.Unavailable(PushUnavailable.REGISTRATION_REFUSED).retry)
        assertTrue(AlertsDisplay.Unavailable(PushUnavailable.TEARDOWN_FAILED).retry)
        // A step not saved says so whatever the choice held in memory, with Retry.
        for (consent in AlertsConsent.entries) {
            assertEquals(
                AlertsDisplay.Unavailable(PushUnavailable.STATE_NOT_SAVED),
                of(consent = consent, phase = PushPhase.UNAVAILABLE, reason = PushUnavailable.STATE_NOT_SAVED),
            )
        }
        assertTrue(AlertsDisplay.Unavailable(PushUnavailable.STATE_NOT_SAVED).retry)
    }
}

/**
 * A store whose writes can be held ([hold], until [release]) or refused ([refuse]), as a disk
 * that is slow or full. [onAck] runs as a write is acknowledged (the state before, and after), before [save] returns.
 * With [leak], a refused write still shows in [load], as Android's SharedPreferences does when its
 * memory changed and the disk write behind it failed; [durable] is what reached the disk.
 */
internal class GatedStore(initial: PushLocalState = PushLocalState()) : PushStateStore {
    private var state = initial

    /** The last state acknowledged: what a relaunch would read. */
    @Volatile var durable: PushLocalState = initial
        private set

    /** Every state [save] was asked to keep, refused or not, in order. */
    val attempts: MutableList<PushLocalState> = java.util.Collections.synchronizedList(mutableListOf())

    @Volatile var leak = false

    @Volatile var refuse: (PushLocalState) -> Boolean = { false }

    @Volatile var hold: (PushLocalState) -> Boolean = { false }

    @Volatile var onAck: (PushLocalState, PushLocalState) -> Unit = { _, _ -> }
    val entered = CountDownLatch(1)
    val release = CountDownLatch(1)

    @Synchronized override fun load(): PushLocalState = state

    override fun save(state: PushLocalState): Boolean {
        if (hold(state)) {
            entered.countDown()
            check(release.await(5, TimeUnit.SECONDS)) { "held write never released" }
        }
        attempts += state
        if (refuse(state)) {
            if (leak) synchronized(this) { this.state = state }
            return false
        }
        val before = synchronized(this) { this.state.also { this.state = state } }
        durable = state
        onAck(before, state)
        return true
    }
}

/**
 * Firebase as the controller sees it: counts starts and stops. Each start hands over the next
 * queued token at once; with none queued its answer is held, to be given later with [answer]. A
 * stop finishes at once unless [holdStops], when [finishStop] completes it.
 */
internal class FakePlatform : PushPlatform {
    override var configured: Boolean = true
    var starts = 0
    var stops = 0

    /** The tokens successive starts fetch: a fresh one after each stop. None left: the fetch waits. */
    val tokens = ArrayDeque<FcmToken>()

    /** Fetches not answered yet, oldest first. */
    val fetches = ArrayDeque<(TokenFetch) -> Unit>()

    var holdStops = false
    val teardowns = ArrayDeque<(Boolean) -> Unit>()

    override fun start(report: (TokenFetch) -> Unit) {
        starts++
        val next = tokens.removeFirstOrNull()
        if (next != null) report(TokenFetch.Fetched(next)) else fetches.addLast(report)
    }

    override fun stop(done: (Boolean) -> Unit) {
        stops++
        if (holdStops) teardowns.addLast(done) else done(true)
    }

    /** Answers the oldest held fetch. */
    fun answer(result: TokenFetch) = fetches.removeFirst()(result)

    fun finishStop(done: Boolean) = teardowns.removeFirst()(done)
}
