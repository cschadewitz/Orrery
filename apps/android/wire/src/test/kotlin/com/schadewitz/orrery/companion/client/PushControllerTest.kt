// The push registration state machine: inputs, retries, rotation, re-pairing, ending and Forget, and
// alerts as an explicit, reversible choice apart from the system permission.
package com.schadewitz.orrery.companion.client

import java.io.IOException
import java.util.concurrent.atomic.AtomicInteger
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

class PushControllerTest {
    private val clock = ManualClock(wall = 5_000_000)
    private val store = InMemoryPushStateStore()
    private val loop = ManualLoop()
    private val phases = mutableListOf<PushPhase>()
    private var revoked = 0

    private val platform = FakePlatform()

    private fun controller(http: HttpExchange): PushController =
        PushController(
            PushRegistrar(http, store, APP_ID, clock),
            store,
            platform,
            loop,
            PushBackoff(baseMillis = 1_000, capMillis = 8_000),
            onRevoked = { revoked++ },
            onPhase = { phases += it },
        ).also { platform.controller = it }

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

    @Test
    fun `never registers without an enrollment`() {
        val http = pushDaemon()
        val push = controller(http)
        push.token(TOKEN_A)
        push.alerts(true)
        push.refresh()
        loop.drain()
        assertEquals(PushPhase.IDLE, push.phase)
        assertEquals(0, http.calls.size)
    }

    @Test
    fun `a token the daemon would refuse is reported as failed and never sent`() {
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        push.tokenRefused()
        loop.drain()
        assertEquals(PushPhase.FAILED, push.phase)
        assertEquals(0, http.calls.size)
        assertEquals(0, loop.pendingTimers())
        // A valid token afterwards registers as usual.
        push.token(TOKEN_A)
        loop.drain()
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(1, http.registers())
    }

    @Test
    fun `waits for the choice, the permission and a token, then registers once`() {
        val http = pushDaemon()
        val push = controller(http)
        push.adopt(pushEnrollment())
        push.alerts(true)
        push.token(TOKEN_A)
        loop.drain()
        // Allowed by the system but not chosen: off, and a token that arrives anyway is dropped.
        assertEquals(PushPhase.OFF, push.phase)
        assertEquals(0, platform.starts)
        push.optIn()
        loop.drain()
        assertEquals(PushPhase.WAITING, push.phase)
        assertEquals(1, platform.starts)
        push.token(TOKEN_A)
        loop.drain()
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(1, http.registers())
        // The same token again and a foreground send nothing new, and Firebase starts once.
        push.token(TOKEN_A)
        push.refresh()
        loop.drain()
        assertEquals(1, http.registers())
        assertEquals(1, platform.starts)
    }

    @Test
    fun `a rotated token registers again`() {
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        push.token(TOKEN_A)
        loop.drain()
        push.token(TOKEN_B)
        loop.drain()
        assertEquals(2, http.registers())
        assertEquals(TOKEN_B.value, http.calls.last().param("token"))
    }

    @Test
    fun `a renewed credential registers again with the new bearer, and another enrollment's renewal is ignored`() {
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        push.token(TOKEN_A)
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
        push.token(TOKEN_A)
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
        push.token(TOKEN_A)
        loop.drain()
        assertEquals(PushPhase.FAILED, push.phase)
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
        push.token(TOKEN_A)
        loop.drain()
        loop.advance(60_000)
        assertEquals(PushPhase.UNSUPPORTED, push.phase)
        assertEquals(1, http.registers())
    }

    @Test
    fun `a refused credential reports revoked once and does not retry`() {
        val http = pushDaemon { c -> StubHttp.error(c, DaemonErrorCode.AUTH_INVALID) }
        val push = controller(http)
        push.on()
        push.token(TOKEN_A)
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
        push.token(TOKEN_A)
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
        push.token(TOKEN_A)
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
        push.token(TOKEN_A)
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
        push.token(TOKEN_A)
        loop.drain()
        assertEquals(PushPhase.IDLE, push.phase)
        assertEquals(1, http.calls.size)
        // Re-pairing: a new enrollment, and the app fetches a token again.
        push.adopt(pushEnrollment(enrollmentId = "enr_2", credentialId = "cred_new", bearer = "new-bearer"))
        push.token(TOKEN_B)
        loop.drain()
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals("Bearer new-bearer", http.calls.last().request.headers["Authorization"])
    }

    @Test
    fun `after Forget a new pairing registers the next token`() {
        val http = pushDaemon()
        val push = controller(http)
        push.on()
        push.token(TOKEN_A)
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
        push.token(TOKEN_B)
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
        push.token(TOKEN_A)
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
        // A token Firebase reports late is dropped while alerts are off.
        push.token(TOKEN_A)
        loop.drain()
        assertEquals(2, http.calls.size)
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
        push.token(TOKEN_A)
        loop.drain()
        assertEquals(0, http.calls.size)
        assertEquals(0, platform.starts)
    }
}

/** Firebase as the controller sees it: counts starts and stops; each start hands over the next token. */
internal class FakePlatform : PushPlatform {
    lateinit var controller: PushController
    override var configured: Boolean = true
    var starts = 0
    var stops = 0

    /** The tokens successive starts fetch: a fresh one after each stop. None left: no token arrives. */
    val tokens = ArrayDeque<FcmToken>()

    override fun start() {
        starts++
        tokens.removeFirstOrNull()?.let(controller::token)
    }

    override fun stop() {
        stops++
    }
}
