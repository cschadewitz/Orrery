// Closing a session, forgetting its credential and owning the screen, with completions the test holds and releases.
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.Fixtures
import com.schadewitz.orrery.companion.wire.JsonValue
import com.schadewitz.orrery.companion.wire.JsonWriter
import com.schadewitz.orrery.companion.wire.Timestamps
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlin.concurrent.thread
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNull
import kotlin.test.assertTrue

class SessionLifecycleTest {
    private val start = Timestamps.parse("2026-12-11T10:00:00Z")!!.toEpochMilli()
    private val sessionContext = (Fixtures.packets.getValue("session") as JsonValue.Obj).members["context"]
    private val enrollmentId = Json.string(Json.member(sessionContext, "enrollmentId"))!!

    private val enrollment =
        StoredEnrollment(
            "https://host.example",
            Json.string(Json.member(sessionContext, "workspaceId"))!!,
            Json.string(Json.member(sessionContext, "principalId"))!!,
            enrollmentId,
            "cred_1",
            "device-token",
            "synthetic-policy-1",
            "2027-01-10T10:00:00.000Z",
            start,
        )

    private val halfLife = start + (enrollment.expiresAtMillis!! - start) / 2

    /** Waits for [latch] whatever interrupts it: a daemon's answer that a closing loop cannot call back. */
    private fun awaitStubbornly(latch: CountDownLatch) {
        val until = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
        while (System.nanoTime() < until) {
            try {
                if (latch.await(100, TimeUnit.MILLISECONDS)) return
            } catch (_: InterruptedException) {
                // Keep holding the answer, as a socket read that ignores interrupts does.
            }
        }
        error("the test never released the answer")
    }

    /** `mobile.renew` that hands out a challenge, then holds the rotated credential until [release]; reads answer with fixtures. */
    private inner class RenewingDaemon(private val release: CountDownLatch) {
        val renewalAsked = CountDownLatch(1)
        val readAfterRenewal = CountDownLatch(1)

        fun handle(call: Call): HttpReply {
            if (call.method != "mobile.renew") {
                readAfterRenewal.countDown()
                return StubHttp.ok(call, JsonWriter.write(Fixtures.packets.getValue(call.method.removePrefix("mobile."))))
            }
            if (call.param("proof") == null) {
                return StubHttp.ok(
                    call,
                    """{"state":"challenge","enrollmentId":"$enrollmentId","credentialId":"cred_1","challenge":{"nonce":"renew-nonce-0123456789","expiresAt":"2026-12-30T10:01:00.000Z"}}""",
                )
            }
            renewalAsked.countDown()
            awaitStubbornly(release)
            return StubHttp.ok(
                call,
                """{"state":"renewed","credential":{"token":"new-token","credentialId":"cred_2","enrollmentId":"$enrollmentId",""" +
                    """"workspaceId":"${enrollment.workspaceId}","principalId":"${enrollment.principalId}","policyRevision":"rev-2",""" +
                    """"expiresAt":"2027-01-29T10:00:00.000Z"}}""",
            )
        }
    }

    /** Counts the saves that reach the stored credential. */
    private class CountingVault(initial: StoredEnrollment?) : CredentialVault {
        val inner = InMemoryCredentialVault(initial)
        val saves = AtomicInteger()

        override fun load(): StoredEnrollment? = inner.load()

        override fun save(enrollment: StoredEnrollment) {
            saves.incrementAndGet()
            inner.save(enrollment)
        }

        override fun clear() = inner.clear()
    }

    // ------------------------------------------------------------------ forget versus a renewal

    @Test
    fun aRenewalAnsweredAfterForgetSavesNothing() {
        val release = CountDownLatch(1)
        val daemon = RenewingDaemon(release)
        val stored = CountingVault(enrollment)
        val vault = GuardedVault(stored)
        val keys = SoftwareKeys().apply { create() }
        val renewer = CredentialRenewer(PinnedOrigin.parse(enrollment.origin)!!, StubHttp(daemon::handle), keys, vault.writer(), ManualClock(halfLife))
        var outcome: RenewalOutcome? = null
        val renewal = thread { outcome = renewer.renew(enrollment) }
        assertTrue(daemon.renewalAsked.await(5, TimeUnit.SECONDS))
        CompanionLifecycle(vault, keys).forget()
        release.countDown()
        renewal.join(5_000)
        assertEquals(RenewalOutcome.NotRenewed(retryable = false), outcome)
        assertNull(vault.load(), "Forget stays forgotten")
        assertEquals(0, stored.saves.get(), "no late save")
    }

    @Test
    fun aSaveAlreadyWritingFinishesBeforeForgetClearsIt() {
        val writing = CountDownLatch(1)
        val release = CountDownLatch(1)
        val stored = InMemoryCredentialVault(enrollment)
        val slow =
            object : CredentialVault by stored {
                override fun save(enrollment: StoredEnrollment) {
                    writing.countDown()
                    assertTrue(release.await(5, TimeUnit.SECONDS))
                    stored.save(enrollment)
                }
            }
        val vault = GuardedVault(slow)
        val writer = vault.writer()
        val renewed = enrollment.renewed("new-token", "cred_2", "rev-2", "2027-01-29T10:00:00.000Z", halfLife)
        val save = thread { writer.save(renewed) }
        assertTrue(writing.await(5, TimeUnit.SECONDS))
        val forget = thread { vault.clear() }
        forget.join(200)
        assertTrue(forget.isAlive, "Forget waits for the write in progress")
        release.countDown()
        save.join(5_000)
        forget.join(5_000)
        assertNull(vault.load(), "and then clears it")
        val refused = runCatching { writer.save(renewed) }.exceptionOrNull()
        assertEquals(VaultFailure.REVOKED, assertIs<VaultException>(refused).reason)
        assertNull(vault.load())
    }

    @Test
    fun forgetClosesTheSessionThenRevokesItsWritesThenClears() {
        val release = CountDownLatch(1)
        val daemon = RenewingDaemon(release)
        val stored = CountingVault(enrollment)
        val vault = GuardedVault(stored)
        val keys = SoftwareKeys().apply { create() }
        val clock = ManualClock(halfLife)
        val http = StubHttp(daemon::handle)
        val loop = ThreadLoop("test-session")
        val writer = vault.writer()
        val credentials = mutableListOf<StoredEnrollment>()
        val driver =
            SessionDriver(
                enrollment,
                TestSink(enrollmentId),
                http,
                null,
                CredentialRenewer(PinnedOrigin.parse(enrollment.origin)!!, http, keys, writer, clock),
                loop,
                clock,
                onCredential = { synchronized(credentials) { credentials += it } },
            )
        val session = LiveSession(driver, loop, writer)
        driver.foreground()
        assertTrue(daemon.renewalAsked.await(5, TimeUnit.SECONDS), "the renewal's answer is outstanding")
        // What MainActivity's Forget does on its teardown thread.
        assertFalse(session.close(timeoutMillis = 200), "the loop is held in the renewal: the close times out")
        CompanionLifecycle(vault, keys).forget()
        assertNull(vault.load())
        release.countDown()
        // The loop's thread finishes the renewal it was in, then does what follows it.
        assertTrue(daemon.readAfterRenewal.await(5, TimeUnit.SECONDS))
        assertNull(vault.load(), "the renewed credential is not saved after Forget")
        assertEquals(0, stored.saves.get())
        assertTrue(synchronized(credentials) { credentials.isEmpty() }, "and nothing is reported from a stopped session")
    }

    // ------------------------------------------------------------------ stop closes the watch

    @Test
    fun stopClosesTheWatchSocketEvenWhileTheLoopIsBusy() {
        val socket = FakeSocket()
        val loop = ThreadLoop("test-session")
        val vault = GuardedVault(InMemoryCredentialVault(enrollment))
        val driver =
            SessionDriver(enrollment, TestSink(enrollmentId), StubHttp { error("no reads before the watch answers") }, { _, _ -> socket }, null, loop, ManualClock(start))
        val session = LiveSession(driver, loop, vault.writer())
        driver.foreground()
        // The watch request was sent: the socket is open.
        assertTrue(socket.sent.poll(5, TimeUnit.SECONDS) != null)
        val busy = CountDownLatch(1)
        val blocked = CountDownLatch(1)
        loop.post {
            blocked.countDown()
            busy.await(5, TimeUnit.SECONDS)
        }
        assertTrue(blocked.await(5, TimeUnit.SECONDS))
        driver.stop()
        assertTrue(socket.closed, "closed on the caller's thread, before the loop gets to the stop")
        busy.countDown()
        assertTrue(session.close(timeoutMillis = 5_000), "the loop runs what was posted and ends")
    }

    @Test
    fun aSocketStillConnectingWhenTheSessionClosesIsClosedAsItOpens() {
        val socket = FakeSocket()
        val connecting = CountDownLatch(1)
        val connect = CountDownLatch(1)
        val loop = ThreadLoop("test-session")
        val connector =
            SocketConnector { _, _ ->
                connecting.countDown()
                awaitStubbornly(connect)
                socket
            }
        val driver = SessionDriver(enrollment, TestSink(enrollmentId), StubHttp { error("no reads") }, connector, null, loop, ManualClock(start))
        val session = LiveSession(driver, loop, GuardedVault(InMemoryCredentialVault(enrollment)).writer())
        driver.foreground()
        assertTrue(connecting.await(5, TimeUnit.SECONDS))
        assertTrue(session.close(timeoutMillis = 5_000))
        connect.countDown()
        val until = System.nanoTime() + TimeUnit.SECONDS.toNanos(5)
        while (!socket.closed && System.nanoTime() < until) Thread.sleep(10)
        assertTrue(socket.closed, "a socket that opens after the stop is closed, not leaked")
        assertTrue(socket.sent.isEmpty(), "and no watch is asked on it")
    }

    @Test
    fun aClosedLoopRunsWhatWasPostedAndDropsItsTimers() {
        val loop = ThreadLoop("test-session")
        val ran = mutableListOf<String>()
        val gate = CountDownLatch(1)
        loop.post { gate.await(5, TimeUnit.SECONDS) }
        loop.post { synchronized(ran) { ran += "posted" } }
        loop.schedule(1_000) { synchronized(ran) { ran += "timer" } }
        val closing = thread { loop.close(5_000) }
        gate.countDown()
        closing.join(5_000)
        Thread.sleep(50)
        loop.post { synchronized(ran) { ran += "late" } }
        assertEquals(listOf("posted"), synchronized(ran) { ran.toList() })
    }

    // ------------------------------------------------------------------ who owns the screen

    @Test
    fun aTerminalFromASessionThatNoLongerOwnsTheScreenIsIgnored() {
        val ownership = ScreenOwnership()
        val seen = mutableListOf<String>()
        fun revokedSession(name: String, token: Long): Pair<SessionDriver, ManualLoop> {
            val loop = ManualLoop()
            val driver =
                SessionDriver(
                    enrollment,
                    TestSink(enrollmentId),
                    StubHttp { StubHttp.error(it, "AUTH_INVALID", status = 401) },
                    null,
                    null,
                    loop,
                    ManualClock(start),
                    onTerminal = ownership.guard(token) { terminal: SessionTerminal -> seen += "$name:$terminal" },
                )
            return driver to loop
        }
        val (stale, staleLoop) = revokedSession("stale", ownership.claim())
        val (current, currentLoop) = revokedSession("current", ownership.claim())
        stale.foreground()
        staleLoop.drain()
        assertEquals(SessionTerminal.REVOKED, stale.terminal, "the stale session did end")
        assertEquals(emptyList(), seen, "but its end does not move the screen")
        current.foreground()
        currentLoop.drain()
        assertEquals(listOf("current:REVOKED"), seen)
    }

    @Test
    fun aSessionStoppedDuringARequestCallsNoTerminal() {
        val loop = ManualLoop()
        val terminals = mutableListOf<SessionTerminal>()
        lateinit var driver: SessionDriver
        val http =
            StubHttp { call ->
                // The person leaves while the read is on the wire; its answer then says revoked.
                driver.stop()
                StubHttp.error(call, "AUTH_INVALID", status = 401)
            }
        driver = SessionDriver(enrollment, TestSink(enrollmentId), http, null, null, loop, ManualClock(start), onTerminal = { terminals += it })
        driver.foreground()
        loop.drain()
        assertEquals(emptyList(), terminals)
    }
}
