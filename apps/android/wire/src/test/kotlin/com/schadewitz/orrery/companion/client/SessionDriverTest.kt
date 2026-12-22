// The live session's order of work, its watch, its failures and its terminals, against stubbed transports.
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.Capability
import com.schadewitz.orrery.companion.wire.ConnectionData
import com.schadewitz.orrery.companion.wire.ConnectionState
import com.schadewitz.orrery.companion.wire.Decoded
import com.schadewitz.orrery.companion.wire.Delivery
import com.schadewitz.orrery.companion.wire.ErrorCode
import com.schadewitz.orrery.companion.wire.ErrorData
import com.schadewitz.orrery.companion.wire.Fixtures
import com.schadewitz.orrery.companion.wire.InvalidatedCollection
import com.schadewitz.orrery.companion.wire.Invalidation
import com.schadewitz.orrery.companion.wire.JsonValue
import com.schadewitz.orrery.companion.wire.JsonWriter
import com.schadewitz.orrery.companion.wire.Packet
import com.schadewitz.orrery.companion.wire.PacketContext
import com.schadewitz.orrery.companion.wire.ReadResource
import com.schadewitz.orrery.companion.wire.SessionData
import com.schadewitz.orrery.companion.wire.Timestamps
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** A [DriverLoop] the test turns by hand: posts queue (from any thread), timers wait for [advance]. */
internal class ManualLoop : DriverLoop {
    private val queue = LinkedBlockingQueue<() -> Unit>()
    private val timers = mutableListOf<Triple<Long, Int, () -> Unit>>()
    private var now = 0L
    private var order = 0

    override fun post(action: () -> Unit) = queue.put(action)

    @Synchronized
    override fun schedule(delayMillis: Long, action: () -> Unit): DriverLoop.Cancellable {
        val timer = Triple(now + delayMillis, order++, action)
        timers += timer
        return DriverLoop.Cancellable { synchronized(this) { timers.remove(timer) } }
    }

    @Synchronized fun pendingTimers(): Int = timers.size

    /** Runs everything posted so far, and what that posts. */
    fun drain() {
        while (true) (queue.poll() ?: return).invoke()
    }

    /** Runs posts, waiting for those from other threads, until [done] holds. */
    fun until(done: () -> Boolean) {
        drain()
        while (!done()) {
            (queue.poll(5, TimeUnit.SECONDS) ?: error("nothing was posted")).invoke()
            drain()
        }
    }

    /** Moves time on, running each timer that falls due. */
    fun advance(millis: Long) {
        val until = now + millis
        while (true) {
            val next = synchronized(this) { timers.filter { it.first <= until }.minWithOrNull(compareBy({ it.first }, { it.second }))?.also { timers.remove(it) } } ?: break
            now = next.first
            next.third()
            drain()
        }
        now = until
    }
}

/** Stands in for the reducer: enough of it to answer what the driver asks. */
internal class TestSink(private val enrollmentId: String) : SessionSink {
    var generation = 1L
    val outstanding = mutableMapOf<String, ReadResource>()
    var session: PacketContext? = null
    var capabilities: Set<Capability> = emptySet()
    var blocked: SinkStatus.Blocked? = null
    val due = LinkedHashSet<ReadResource>()
    val replies = mutableListOf<Decoded<Packet>>()
    val errors = mutableListOf<ErrorData>()
    val notifications = mutableListOf<Decoded<Invalidation>>()
    val connections = mutableListOf<ConnectionData>()
    var foregrounds = 0
    var backgrounds = 0
    var advanced = 0L

    override fun beginRead(ticket: String, resource: ReadResource): Long {
        outstanding[ticket] = resource
        return generation
    }

    override fun deliver(delivery: Delivery, generation: Long, ticket: String) {
        val resource = outstanding.remove(ticket) ?: error("a reply on a ticket never opened")
        assertEquals(this.generation, generation)
        when (delivery) {
            is Delivery.Reply -> {
                replies += delivery.decoded
                val packet = (delivery.decoded as? Decoded.Accepted)?.value ?: return
                if (packet.context.enrollmentId != enrollmentId) {
                    blocked = SinkStatus.Blocked.IDENTITY_MISMATCH
                    return
                }
                (packet.data as? SessionData)?.let {
                    session = packet.context
                    capabilities = it.capabilities
                }
                due -= resource
            }
            is Delivery.Local -> {
                val event = delivery.event as ErrorData
                errors += event
                if (event.code == ErrorCode.REVOKED) blocked = SinkStatus.Blocked.REVOKED
            }
            is Delivery.Notification -> error("a notification answers no read")
        }
    }

    override fun notify(delivery: Delivery) {
        when (delivery) {
            is Delivery.Notification -> {
                notifications += delivery.decoded
                when ((delivery.decoded as? Decoded.Accepted)?.value?.collection) {
                    InvalidatedCollection.RUNS -> due += ReadResource.RUNS
                    InvalidatedCollection.ATTENTION -> due += ReadResource.ATTENTION
                    else -> due += listOf(ReadResource.RUNS, ReadResource.ATTENTION)
                }
            }
            is Delivery.Local -> connections += delivery.event as ConnectionData
            is Delivery.Reply -> error("a reply answers a read")
        }
    }

    override fun foreground() {
        foregrounds++
        generation++
        outstanding.clear()
    }

    override fun background() {
        backgrounds++
    }

    override fun advance(millis: Long) {
        advanced += millis
    }

    override fun status(): SinkStatus = SinkStatus(session, capabilities, needsSession = false, blocked = blocked, due = due.toSet())
}

/** A socket the test feeds: frames and a close code go in, what the driver sends is kept. */
internal class FakeSocket : SocketConnection {
    val inbox = LinkedBlockingQueue<Any>()
    val sent = LinkedBlockingQueue<ByteArray>()
    @Volatile var closed = false

    override fun send(text: ByteArray) = sent.put(text)

    override fun receive(): ByteArray =
        when (val next = inbox.poll(10, TimeUnit.SECONDS)) {
            is ByteArray -> next
            is Int -> throw SocketClosed(next)
            else -> throw SocketClosed(null)
        }

    override fun close() {
        closed = true
        inbox.put(Unit)
    }
}

class SessionDriverTest {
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

    private fun packet(name: String, vararg changes: Pair<List<String>, JsonValue?>): String =
        JsonWriter.write(changes.fold(Fixtures.packets.getValue(name)) { value, (pointer, replacement) -> Fixtures.patch(value, pointer, replacement) })

    /** Answers each `mobile.*` read with its canonical fixture. */
    private fun daemon(call: Call): HttpReply {
        assertEquals("Bearer device-token", call.request.headers["Authorization"])
        return StubHttp.ok(call, packet(call.method.removePrefix("mobile.")))
    }

    private inner class Harness(
        handler: (Call) -> HttpReply = ::daemon,
        val socket: FakeSocket? = null,
        stored: StoredEnrollment = enrollment,
        withRenewer: Boolean = false,
        val clock: ManualClock = ManualClock(start),
    ) {
        val http = StubHttp(handler)
        val loop = ManualLoop()
        val sink = TestSink(enrollmentId)
        val terminals = mutableListOf<SessionTerminal>()
        val credentials = mutableListOf<StoredEnrollment>()
        val vault = InMemoryCredentialVault(stored)
        val keys = SoftwareKeys().apply { create() }
        var connects = 0
        val driver =
            SessionDriver(
                stored,
                sink,
                http,
                socket?.let { s -> SocketConnector { _, bearer -> connects++; assertEquals(stored.token, bearer); s } },
                if (withRenewer) CredentialRenewer(PinnedOrigin.parse(stored.origin)!!, http, keys, vault, clock) else null,
                loop,
                clock,
                onCredential = { credentials += it },
                onTerminal = { terminals += it },
            )

        fun methods() = http.methods()

        /** The watch request the driver sent on the socket. */
        fun watchId(): String {
            val request = assertNotNull(socket!!.sent.poll(5, TimeUnit.SECONDS))
            val call = Call(HttpRequest(java.net.URI("https://host.example/socket"), emptyMap(), request))
            assertEquals("mobile.watch", call.method)
            return call.id
        }

        /** Sends a frame and runs the loop until [done]. */
        fun frame(text: String, done: () -> Boolean) {
            socket!!.inbox.put(text.toByteArray())
            loop.until(done)
        }
    }

    @Test
    fun withoutASocketReadsTheSessionThenTheCollections() {
        val h = Harness()
        h.driver.foreground()
        h.loop.drain()
        assertEquals(listOf("mobile.session", "mobile.runs", "mobile.attention"), h.methods())
        assertEquals(3, h.sink.replies.count { it is Decoded.Accepted })
        assertEquals(1, h.sink.foregrounds)
        assertEquals(ConnectionState.LIVE, h.sink.connections.last().state)
        assertNotNull(h.sink.connections.last().lastSuccessAt)
        assertTrue(h.terminals.isEmpty())
    }

    @Test
    fun aCollectionTheSessionDoesNotOfferIsNeverCalled() {
        val onlyRuns = packet("session", listOf("data", "capabilities") to JsonValue.Arr(listOf(JsonValue.Str("runs"))))
        val h = Harness({ call -> if (call.method == "mobile.session") StubHttp.ok(call, onlyRuns) else daemon(call) })
        h.driver.foreground()
        h.loop.drain()
        assertEquals(listOf("mobile.session", "mobile.runs"), h.methods())
    }

    @Test
    fun watchBeforeSnapshotThenInvalidationsRereadWhatTheyName() {
        val socket = FakeSocket()
        val h = Harness(socket = socket)
        h.driver.foreground()
        h.loop.drain()
        val id = h.watchId()
        assertEquals(emptyList(), h.methods(), "no read before the watch is attached")
        assertEquals(ConnectionState.RECONNECTING, h.sink.connections.last().state)
        h.frame("""{"kind":"response","id":"$id","ok":true,"result":{"instanceId":"22222222-2222-4222-8222-222222222222"}}""") { h.methods().size == 3 }
        assertEquals(listOf("mobile.session", "mobile.runs", "mobile.attention"), h.methods())
        assertEquals(2, h.sink.foregrounds, "attaching the watch starts a new generation of reads")
        assertEquals(ConnectionState.LIVE, h.sink.connections.last().state)
        val changed = JsonWriter.write(Fixtures.notifications.getValue("changed"))
        h.frame(changed) { h.methods().size == 4 }
        assertIs<Decoded.Accepted<Invalidation>>(h.sink.notifications.single())
        assertEquals(listOf("mobile.session", "mobile.runs", "mobile.attention", "mobile.runs"), h.methods())
        // A frame this build cannot read is still a reason to reread.
        h.frame("""{"kind":"notification","method":"mobile.invalidated","params":{"collection":"runs","seq":1,"reason":"changed"}}""") { h.methods().size >= 5 }
        assertIs<Decoded.Rejected>(h.sink.notifications.last())
        assertEquals(listOf("mobile.runs", "mobile.attention"), h.methods().drop(4))
        // Superseded: parked, not fought over, and no reconnect until the next foreground.
        socket.inbox.put(4409)
        h.loop.until { h.sink.connections.last().state == ConnectionState.DISCONNECTED }
        assertEquals(1, h.loop.pendingTimers(), "only the tick is scheduled")
        assertEquals(1, h.connects)
    }

    @Test
    fun aDaemonWithoutTheWatchStillReads() {
        val socket = FakeSocket()
        val h = Harness(socket = socket)
        h.driver.foreground()
        h.loop.drain()
        val id = h.watchId()
        h.frame("""{"kind":"response","id":"$id","ok":false,"error":{"code":"PROTOCOL_METHOD","message":"x"}}""") { h.methods().size == 3 }
        assertEquals(listOf("mobile.session", "mobile.runs", "mobile.attention"), h.methods())
        assertTrue(socket.closed)
    }

    @Test
    fun aSocketThatFailsToOpenFallsBackToReadsAndRetries() {
        val h = Harness()
        val failing =
            SessionDriver(enrollment, h.sink, h.http, { _, _ -> throw java.io.IOException("no route") }, null, h.loop, h.clock)
        failing.foreground()
        h.loop.until { h.methods().size == 3 }
        assertEquals(listOf("mobile.session", "mobile.runs", "mobile.attention"), h.methods())
        assertEquals(ConnectionState.DISCONNECTED, h.sink.connections.last().state)
        assertEquals(2, h.loop.pendingTimers(), "a reconnect and the tick")
    }

    @Test
    fun aRevokedCredentialEndsTheSession() {
        val h = Harness({ StubHttp.error(it, "AUTH_INVALID", status = 401) })
        h.driver.foreground()
        h.loop.drain()
        assertEquals(listOf(SessionTerminal.REVOKED), h.terminals)
        assertEquals(listOf(ErrorData(ErrorCode.REVOKED, false)), h.sink.errors)
        assertEquals(listOf("mobile.session"), h.methods())
        h.driver.foreground()
        h.loop.drain()
        assertEquals(listOf("mobile.session"), h.methods(), "a finished session reads nothing more")
    }

    @Test
    fun anotherEnrollmentsReplyIsAnIdentityMismatch() {
        val other = packet("session", listOf("context", "enrollmentId") to JsonValue.Str("someone-else"))
        val h = Harness({ StubHttp.ok(it, other) })
        h.driver.foreground()
        h.loop.drain()
        assertEquals(listOf(SessionTerminal.IDENTITY_MISMATCH), h.terminals)
        assertEquals(listOf("mobile.session"), h.methods())
    }

    @Test
    fun anotherSchemaMajorIsAVersionMismatch() {
        val newer = packet("session", listOf("schema", "major") to JsonValue.Num("2"))
        val h = Harness({ StubHttp.ok(it, newer) })
        h.driver.foreground()
        h.loop.drain()
        assertEquals(listOf(SessionTerminal.VERSION_MISMATCH), h.terminals)
        assertEquals(ConnectionState.MISMATCH, h.sink.connections.last().state)
    }

    @Test
    fun aRetryableFailureIsRetriedAfterTheBackoff() {
        var failures = 1
        val h = Harness({ call -> if (failures-- > 0) StubHttp.error(call, "MOBILE_UNAVAILABLE", retryable = true) else daemon(call) })
        h.driver.foreground()
        h.loop.drain()
        assertEquals(listOf("mobile.session"), h.methods())
        assertEquals(ConnectionState.DISCONNECTED, h.sink.connections.last().state)
        h.loop.advance(999)
        assertEquals(1, h.methods().size)
        h.loop.advance(1)
        assertEquals(listOf("mobile.session", "mobile.session", "mobile.runs", "mobile.attention"), h.methods())
        assertEquals(ConnectionState.LIVE, h.sink.connections.last().state)
    }

    @Test
    fun aReplyFromANewBootRediscoversBeforeReadingOn() {
        val boot = "33333333-3333-4333-8333-333333333333"
        var calls = 0
        val h =
            Harness({ call ->
                calls++
                if (calls == 1) daemon(call) else StubHttp.ok(call, packet(call.method.removePrefix("mobile."), listOf("context", "instanceId") to JsonValue.Str(boot)))
            })
        h.driver.foreground()
        h.loop.drain()
        assertEquals(listOf("mobile.session", "mobile.runs", "mobile.session", "mobile.runs", "mobile.attention"), h.methods())
        assertEquals(boot, h.sink.session?.instanceId)
    }

    @Test
    fun theTickMovesTheClockAndReadsWhatIsDue() {
        val h = Harness()
        h.driver.foreground()
        h.loop.drain()
        h.sink.due += ReadResource.ATTENTION
        h.clock.monotonic += SessionDriver.TICK_MILLIS
        h.loop.advance(SessionDriver.TICK_MILLIS)
        assertEquals("mobile.attention", h.methods().last())
        assertTrue(h.sink.advanced >= SessionDriver.TICK_MILLIS)
        h.driver.background()
        h.loop.drain()
        assertEquals(1, h.sink.backgrounds)
        assertEquals(0, h.loop.pendingTimers(), "a backgrounded session schedules nothing")
        assertEquals(ConnectionState.DISCONNECTED, h.sink.connections.last().state)
    }

    @Test
    fun anOpenedArtifactIsReadOnce() {
        val h = Harness()
        h.driver.foreground()
        h.loop.drain()
        h.driver.openArtifact("synthetic-run", "synthetic-artifact")
        h.loop.drain()
        assertEquals("mobile.artifact", h.methods().last())
        val call = h.http.calls.last()
        assertEquals("synthetic-run", call.param("runId"))
        assertEquals("synthetic-artifact", call.param("artifactId"))
        assertEquals(4, h.methods().size)
    }

    @Test
    fun anExpiredCredentialReadsNothing() {
        val h = Harness(clock = ManualClock(enrollment.expiresAtMillis!!))
        h.driver.foreground()
        h.loop.drain()
        assertEquals(listOf(SessionTerminal.EXPIRED), h.terminals)
        assertEquals(emptyList(), h.methods())
    }

    @Test
    fun aCredentialPastHalfItsLifeIsRenewedFirst() {
        val renewNonce = "renew-nonce-0123456789"
        val handler = { call: Call ->
            if (call.method == "mobile.renew") {
                if (call.param("proof") == null) {
                    StubHttp.ok(
                        call,
                        """{"state":"challenge","enrollmentId":"$enrollmentId","credentialId":"cred_1","challenge":{"nonce":"$renewNonce","expiresAt":"2026-12-30T10:01:00.000Z"}}""",
                    )
                } else {
                    StubHttp.ok(
                        call,
                        """{"state":"renewed","credential":{"token":"new-token","credentialId":"cred_2","enrollmentId":"$enrollmentId",""" +
                            """"workspaceId":"${enrollment.workspaceId}","principalId":"${enrollment.principalId}","policyRevision":"rev-2",""" +
                            """"expiresAt":"2027-01-29T10:00:00.000Z"}}""",
                    )
                }
            } else {
                assertEquals("Bearer new-token", call.request.headers["Authorization"], "reads use the renewed credential")
                StubHttp.ok(call, packet(call.method.removePrefix("mobile.")))
            }
        }
        val halfLife = start + (enrollment.expiresAtMillis!! - start) / 2
        val h = Harness(handler, withRenewer = true, clock = ManualClock(halfLife))
        h.driver.foreground()
        h.loop.drain()
        assertEquals(listOf("mobile.renew", "mobile.renew", "mobile.session", "mobile.runs", "mobile.attention"), h.methods())
        assertEquals("new-token", h.credentials.single().token)
        assertEquals("new-token", h.driver.enrollment.token)
        assertEquals("new-token", h.vault.load()?.token)
        assertNull(h.terminals.firstOrNull())
    }
}
