// The push registration state machine: inputs, retries, rotation, re-pairing, ending and Forget.
package com.schadewitz.orrery.companion.client

import java.io.IOException
import java.util.concurrent.atomic.AtomicInteger
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

class PushControllerTest {
    private val clock = ManualClock(wall = 5_000_000)
    private val store = InMemoryPushStateStore()
    private val loop = ManualLoop()
    private val phases = mutableListOf<PushPhase>()
    private var revoked = 0

    private fun controller(http: HttpExchange): PushController =
        PushController(PushRegistrar(http, store, APP_ID, clock), loop, PushBackoff(baseMillis = 1_000, capMillis = 8_000), onRevoked = { revoked++ }, onPhase = { phases += it })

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
        push.adopt(pushEnrollment())
        push.alerts(true)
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
    fun `waits for a token and for alerts, then registers once`() {
        val http = pushDaemon()
        val push = controller(http)
        push.adopt(pushEnrollment())
        loop.drain()
        assertEquals(PushPhase.WAITING, push.phase)
        push.token(TOKEN_A)
        loop.drain()
        assertEquals(PushPhase.WAITING, push.phase)
        push.alerts(true)
        loop.drain()
        assertEquals(PushPhase.REGISTERED, push.phase)
        assertEquals(1, http.registers())
        // The same token again and a foreground send nothing new.
        push.token(TOKEN_A)
        push.refresh()
        loop.drain()
        assertEquals(1, http.registers())
    }

    @Test
    fun `a rotated token registers again`() {
        val http = pushDaemon()
        val push = controller(http)
        push.adopt(pushEnrollment())
        push.alerts(true)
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
        push.adopt(pushEnrollment())
        push.alerts(true)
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
        push.adopt(pushEnrollment())
        push.alerts(true)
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
        push.adopt(pushEnrollment())
        push.alerts(true)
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
        push.adopt(pushEnrollment())
        push.alerts(true)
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
        push.adopt(pushEnrollment())
        push.alerts(true)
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
        push.adopt(pushEnrollment())
        push.alerts(true)
        push.token(TOKEN_A)
        loop.drain()
        push.alerts(false)
        loop.drain()
        loop.advance(60_000)
        assertEquals(PushPhase.WAITING, push.phase)
        assertEquals(1, http.registers())
    }

    @Test
    fun `Forget unregisters with the credential, stops, and a retry timer from before does nothing`() {
        val http = flaky({ throw IOException("offline") })
        val push = controller(http)
        push.adopt(pushEnrollment())
        push.alerts(true)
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
        push.adopt(pushEnrollment())
        push.alerts(true)
        push.token(TOKEN_A)
        loop.drain()
        push.ended()
        loop.drain()
        assertEquals(PushPhase.IDLE, push.phase)
        assertEquals(1, http.calls.size)
        assertEquals(null, store.load().registration)
        // The old enrollment never registers again, even if a stale adopt arrives.
        push.adopt(pushEnrollment())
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
        push.adopt(pushEnrollment())
        push.alerts(true)
        push.token(TOKEN_A)
        loop.drain()
        push.unpair()
        push.adopt(pushEnrollment(enrollmentId = "enr_2"))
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
        push.adopt(pushEnrollment())
        push.alerts(true)
        push.token(TOKEN_A)
        loop.drain()
        assertEquals(listOf(PushPhase.WAITING, PushPhase.REGISTERING, PushPhase.REGISTERED), phases)
    }
}
