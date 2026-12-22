// A Forget whose cleanup the test holds or breaks: nothing reads the credential or pairs until it succeeds.
package com.schadewitz.orrery.companion.client

import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertSame
import kotlin.test.assertTrue

class ForgetGateTest {
    private val teardown = SerialWork("forget-gate-test")
    private val gate = ForgetGate { work -> teardown.submit { work.run() } }

    /** What the app shell does after a Forget: load the credential for a new window, and start a pairing. */
    private val sessionsStarted = AtomicInteger()
    private val pairingsStarted = AtomicInteger()

    private fun startSessionWhenIdle() = gate.whenIdle { sessionsStarted.incrementAndGet() }

    private fun startPairingWhenIdle() = gate.whenIdle { pairingsStarted.incrementAndGet() }

    private fun CountDownLatch.hold() = check(await(10, TimeUnit.SECONDS)) { "the test never released the cleanup" }

    @Test
    fun idleGateRunsAtOnce() {
        startSessionWhenIdle()
        startPairingWhenIdle()
        assertEquals(1, sessionsStarted.get())
        assertEquals(1, pairingsStarted.get())
    }

    @Test
    fun aBlockedCleanupStartsNothingAtTheTimeoutAndEverythingAfterRelease() {
        val release = CountDownLatch(1)
        val cleaned = AtomicInteger()
        gate.forget {
            release.hold()
            cleaned.incrementAndGet()
        }
        startSessionWhenIdle()
        startPairingWhenIdle()

        // The bounded wait times out: still forgetting, not success, and nothing has started.
        assertSame(ForgetState.Forgetting, gate.await(100))
        assertSame(ForgetState.Forgetting, gate.state)
        assertEquals(0, sessionsStarted.get())
        assertEquals(0, pairingsStarted.get())
        assertEquals(0, cleaned.get())

        release.countDown()
        assertSame(ForgetState.Idle, gate.await(5_000))
        assertTrue(teardown.awaitIdle(5_000))
        assertEquals(1, cleaned.get())
        assertEquals(1, sessionsStarted.get())
        assertEquals(1, pairingsStarted.get())
    }

    @Test
    fun aThrowingCleanupFailsAndStartsNothingUntilRetrySucceeds() {
        val attempts = AtomicInteger()
        gate.forget { if (attempts.incrementAndGet() == 1) throw IllegalStateException("keystore unavailable") }
        startSessionWhenIdle()
        startPairingWhenIdle()

        val failed = assertIs<ForgetState.Failed>(gate.await(5_000))
        assertIs<IllegalStateException>(failed.cause)
        assertTrue(teardown.awaitIdle(5_000))
        assertEquals(0, sessionsStarted.get())
        assertEquals(0, pairingsStarted.get())

        gate.retry()
        assertSame(ForgetState.Idle, gate.await(5_000))
        assertTrue(teardown.awaitIdle(5_000))
        assertEquals(2, attempts.get())
        assertEquals(1, sessionsStarted.get())
        assertEquals(1, pairingsStarted.get())
    }

    @Test
    fun retryOnlyAfterAFailure() {
        val runs = AtomicInteger()
        gate.retry()
        gate.forget { runs.incrementAndGet() }
        assertSame(ForgetState.Idle, gate.await(5_000))
        gate.retry()
        assertTrue(teardown.awaitIdle(5_000))
        assertEquals(1, runs.get())
    }

    @Test
    fun aCancelledWaiterNeverRuns() {
        val release = CountDownLatch(1)
        gate.forget { release.hold() }
        startSessionWhenIdle().cancel()
        release.countDown()
        assertSame(ForgetState.Idle, gate.await(5_000))
        assertTrue(teardown.awaitIdle(5_000))
        assertEquals(0, sessionsStarted.get())
    }

    @Test
    fun aLaterForgetDecidesTheState() {
        val release = CountDownLatch(1)
        gate.forget {
            release.hold()
            throw IllegalStateException("first cleanup failed")
        }
        val second = CountDownLatch(1)
        gate.forget { second.hold() }
        startPairingWhenIdle()
        release.countDown()
        // The first cleanup's failure is stale; the second is still running.
        assertSame(ForgetState.Forgetting, gate.await(100))
        assertEquals(0, pairingsStarted.get())
        second.countDown()
        assertSame(ForgetState.Idle, gate.await(5_000))
        assertTrue(teardown.awaitIdle(5_000))
        assertEquals(1, pairingsStarted.get())
    }

    @Test
    fun observersSeeEachChange() {
        val seen = mutableListOf<ForgetState>()
        val watch = gate.observe { synchronized(seen) { seen += it } }
        val attempts = AtomicInteger()
        gate.forget { if (attempts.incrementAndGet() == 1) throw IllegalStateException("no") }
        gate.await(5_000)
        gate.retry()
        gate.await(5_000)
        assertTrue(teardown.awaitIdle(5_000))
        watch.cancel()
        val names = synchronized(seen) { seen.map { it::class.simpleName } }
        assertEquals(listOf("Idle", "Forgetting", "Failed", "Forgetting", "Idle"), names)
    }
}
