// The live session: performs the reads the reducer needs, keeps the watch open, renews the credential.
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.Capability
import com.schadewitz.orrery.companion.wire.ConnectionData
import com.schadewitz.orrery.companion.wire.ConnectionReason
import com.schadewitz.orrery.companion.wire.ConnectionState
import com.schadewitz.orrery.companion.wire.Decoded
import com.schadewitz.orrery.companion.wire.Delivery
import com.schadewitz.orrery.companion.wire.ErrorCode
import com.schadewitz.orrery.companion.wire.ErrorData
import com.schadewitz.orrery.companion.wire.Freshness
import com.schadewitz.orrery.companion.wire.InvalidationDecoder
import com.schadewitz.orrery.companion.wire.JsonValue
import com.schadewitz.orrery.companion.wire.MobileMethod
import com.schadewitz.orrery.companion.wire.Packet
import com.schadewitz.orrery.companion.wire.PacketContext
import com.schadewitz.orrery.companion.wire.PacketKind
import com.schadewitz.orrery.companion.wire.ReadResource
import com.schadewitz.orrery.companion.wire.WireRejected
import com.schadewitz.orrery.companion.wire.WireRejection
import java.io.IOException
import java.time.Instant
import java.util.UUID
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.ScheduledThreadPoolExecutor
import java.util.concurrent.TimeUnit

/**
 * The state the driver reads through and writes into: the app's reducer (`CompanionState` and
 * Reducer.kt). The driver decides nothing the reducer decides: identity, boot and policy checks,
 * late answers, watermarks and expiry all stay there. It only asks what to read, reads it, and
 * delivers the answer under the ticket and generation the read began in.
 */
public interface SessionSink {
    /** The reducer opens a read of [resource] on [ticket]; returns the generation it was opened in. */
    public fun beginRead(ticket: String, resource: ReadResource): Long

    /** The answer to the read begun on [ticket] in [generation]: a reply or a sanitized failure. */
    public fun deliver(delivery: Delivery, generation: Long, ticket: String)

    /** What answers no read, in the generation now current: a notification or a connection event. */
    public fun notify(delivery: Delivery)

    /** The app came to the front: a new generation, and nothing held counts as current. */
    public fun foreground()

    /** The app left the front: memory-only bodies go, and nothing held is current. */
    public fun background()

    /** The monotonic clock moved on by [millis]: expiry and the periodic reread. */
    public fun advance(millis: Long)

    public fun status(): SinkStatus
}

/** What the reducer holds, as far as the driver needs to know to choose the next read. */
public class SinkStatus(
    /** The verified session's context, or null before one. */
    public val session: PacketContext?,
    /** What the verified session offers. Empty before one. */
    public val capabilities: Set<Capability>,
    /** No verified session is in force for the current scope: a new policy waits for its session read. */
    public val needsSession: Boolean,
    /** Protected content was purged and nothing but a new session reopens it. */
    public val blocked: Blocked?,
    /** Collections marked not current, by a notification or the periodic reread, that the session offers. */
    public val due: Set<ReadResource>,
) {
    public enum class Blocked {
        REVOKED,
        DENIED,
        IDENTITY_MISMATCH,
    }
}

/** Why a session stopped for good. Each needs something outside the session. */
public enum class SessionTerminal {
    /** `AUTH_INVALID` or `AUTH_REQUIRED`: the credential is gone. Clear it and pair again. */
    REVOKED,

    /** The credential's own expiry passed. Pair again. */
    EXPIRED,

    /** A reply for another workspace, principal or enrollment. Review the pairing on the desktop. */
    IDENTITY_MISMATCH,

    /** The daemon speaks another schema or protocol major. */
    VERSION_MISMATCH,
}

/** Where the driver's work runs: one thread, in order. The tests drive a manual one. */
public interface DriverLoop {
    public fun post(action: () -> Unit)

    public fun schedule(delayMillis: Long, action: () -> Unit): Cancellable

    public fun interface Cancellable {
        public fun cancel()
    }
}

/** A [DriverLoop] on one daemon thread of its own. */
public class ThreadLoop(name: String = "orrery-session") : DriverLoop {
    private val executor =
        ScheduledThreadPoolExecutor(1) { runnable -> Thread(runnable, name).apply { isDaemon = true } }.apply {
            // A timer (a tick, a retry, a reconnect) does not outlive the loop; what was posted does.
            executeExistingDelayedTasksAfterShutdownPolicy = false
            continueExistingPeriodicTasksAfterShutdownPolicy = false
        }

    override fun post(action: () -> Unit) {
        try {
            executor.execute(action)
        } catch (_: RejectedExecutionException) {
            // Closed: nothing runs on it any more.
        }
    }

    override fun schedule(delayMillis: Long, action: () -> Unit): DriverLoop.Cancellable =
        try {
            val future = executor.schedule(action, delayMillis, TimeUnit.MILLISECONDS)
            DriverLoop.Cancellable { future.cancel(false) }
        } catch (_: RejectedExecutionException) {
            DriverLoop.Cancellable {}
        }

    /**
     * Ends the loop in order: what was posted before this (a [SessionDriver.stop] among it) still
     * runs, timers are dropped, and nothing posted after it runs. Waits up to [timeoutMillis] for
     * the work in hand to finish, then interrupts it. Blocking: call it off the main thread.
     * Returns whether the loop ended within the time.
     */
    public fun close(timeoutMillis: Long): Boolean {
        executor.shutdown()
        try {
            if (executor.awaitTermination(timeoutMillis, TimeUnit.MILLISECONDS)) return true
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
        }
        executor.shutdownNow()
        return false
    }
}

/** The socket's part of the connection state. */
internal enum class SocketPhase {
    /** No socket is wanted: backgrounded, or no connector. */
    IDLE,
    CONNECTING,
    LIVE,

    /** The daemon does not serve `mobile.watch` to this session. Reads still work. */
    UNSUPPORTED,

    /** The network failed; a reconnect is scheduled. */
    OFFLINE,

    /** 4409 or 4403: not reconnected until the app is next foregrounded. */
    PARKED,
}

/**
 * The connected client for the `mobile.*` methods, the counterpart of the iPhone's `SessionDriver`.
 *
 * Order of work ("watch before snapshot", docs/daemon-security.md): open `/socket` and call
 * `mobile.watch`, then read `mobile.session`, then the collections the session's capabilities
 * allow. Each time the watch is attached again, everything is reread. A `mobile.invalidated`
 * notification goes to the reducer, which marks what it names not current; the driver then reads
 * what the reducer says is due. While foregrounded a tick moves the reducer's clock, which also
 * makes the periodic reread due (#2112). On foreground a credential past half its life is renewed
 * first; an expired one ends the session.
 *
 * Every public method may be called from any thread: it posts to [loop], where all the work runs
 * in order, network calls included (they block the loop, never the caller). Read-only: it calls no
 * method but the reads, `mobile.watch` and `mobile.renew`.
 */
public class SessionDriver(
    enrollment: StoredEnrollment,
    private val sink: SessionSink,
    http: HttpExchange,
    private val sockets: SocketConnector?,
    private val renewer: CredentialRenewer?,
    private val loop: DriverLoop,
    private val clock: TransportClock = TransportClock.SYSTEM,
    private val startThread: (Runnable) -> Unit = { Thread(it, "orrery-socket").apply { isDaemon = true }.start() },
    private val makeId: () -> String = { UUID.randomUUID().toString() },
    /** Called on the loop with a credential a renewal stored. */
    private val onCredential: (StoredEnrollment) -> Unit = {},
    /** Called on the loop once, when the session stops for good. */
    private val onTerminal: (SessionTerminal) -> Unit = {},
) {
    private val origin: PinnedOrigin = PinnedOrigin.parse(enrollment.origin) ?: throw IllegalArgumentException("not a pinned origin")
    private val rpc = RpcClient(origin, http, makeId)

    @Volatile public var enrollment: StoredEnrollment = enrollment
        private set

    @Volatile public var terminal: SessionTerminal? = null
        private set

    private var foregrounded = false
    private var stopped = false

    /** Set by [stop] on the caller's thread: sockets are closed at once, and no callback follows. */
    @Volatile private var halted = false

    /** The sockets the socket threads opened, closed by [stop] without waiting for the loop. Guarded by itself. */
    private val openSockets = HashSet<SocketConnection>()
    private var lastMonotonic = clock.monotonicMillis()
    private var lastSuccessAt: Instant? = null
    private var lastConnection: ConnectionData? = null

    /** Reads wanted beyond what the reducer marks due: everything after a foreground or a new boot. */
    private val wanted = LinkedHashSet<ReadResource>()

    /** The artifact the person opened, if any: `(runId, artifactId)`. */
    private var openArtifact: Pair<String, String>? = null

    /** Reads that failed for good until the next foreground or Retry. */
    private val suppressed = HashSet<ReadResource>()

    /** Reads that failed and may succeed later: retried after the backoff. */
    private val waiting = HashSet<ReadResource>()
    private var offline = false
    private var readAttempts = 0
    private var retryTask: DriverLoop.Cancellable? = null
    private var tickTask: DriverLoop.Cancellable? = null

    private var socketPhase = SocketPhase.IDLE
    private var socketGeneration = 0
    private var socketAttempts = 0
    private var socket: SocketConnection? = null
    private var reconnectTask: DriverLoop.Cancellable? = null
    private var watchId: String? = null

    // ------------------------------------------------------------------ lifecycle

    /** The app came to the front: renew if due, then watch, then reread everything. */
    public fun foreground() {
        loop.post { onForeground() }
    }

    /** The app left the front: stop work, close the socket. */
    public fun background() {
        loop.post {
            if (!foregrounded) return@post
            foregrounded = false
            sink.background()
            closeSocket(SocketPhase.IDLE)
            retryTask?.cancel()
            retryTask = null
            tickTask?.cancel()
            tickTask = null
            openArtifact = null
            publish()
        }
    }

    /** The Retry control: only ever a read. */
    public fun retry() {
        loop.post { onForeground() }
    }

    /** Read one artifact's text, which the run or an attention item lists. Shown until [closeArtifact]. */
    public fun openArtifact(runId: String, artifactId: String) {
        loop.post {
            openArtifact = runId to artifactId
            suppressed.remove(ReadResource.ARTIFACT)
            pump()
        }
    }

    public fun closeArtifact() {
        loop.post { openArtifact = null }
    }

    /**
     * Stop for good without a terminal: the person unpaired, or the app is going away. The watch
     * socket is closed here, on the caller's thread, whatever the loop is doing (a blocking read
     * included); a socket still connecting is closed as soon as it opens. No [onTerminal] or
     * [onCredential] is called after this. The rest of the work stops on the loop.
     */
    public fun stop() {
        val open =
            synchronized(openSockets) {
                halted = true
                openSockets.toList().also { openSockets.clear() }
            }
        open.forEach { it.close() }
        loop.post {
            foregrounded = false
            closeSocket(SocketPhase.IDLE)
            stopped = true
            retryTask?.cancel()
            retryTask = null
            tickTask?.cancel()
            tickTask = null
        }
    }

    private fun onForeground() {
        if (terminal != null || stopped || halted) return
        foregrounded = true
        if (RenewalSchedule.isExpired(enrollment, clock.wallMillis())) return finish(SessionTerminal.EXPIRED)
        advanceClock()
        sink.foreground()
        wanted.clear()
        wanted += listOf(ReadResource.SESSION, ReadResource.RUNS, ReadResource.ATTENTION)
        suppressed.clear()
        waiting.clear()
        readAttempts = 0
        socketAttempts = 0
        retryTask?.cancel()
        retryTask = null
        renewIfDue()
        if (terminal != null) return
        scheduleTick()
        if (socketPhase == SocketPhase.PARKED || socketPhase == SocketPhase.UNSUPPORTED) socketPhase = SocketPhase.IDLE
        // Watch, then snapshot: with a socket on its way, the reads wait for the watch's answer.
        if (openSocket()) return publish()
        pump()
    }

    private fun renewIfDue() {
        val renewer = renewer ?: return
        if (!RenewalSchedule.isDue(enrollment, clock.wallMillis())) return
        when (val outcome = renewer.renew(enrollment)) {
            is RenewalOutcome.Renewed -> {
                enrollment = outcome.enrollment
                if (!halted) onCredential(outcome.enrollment)
                // Sockets of the old credential close with 4401: open again with the new one.
                closeSocket(SocketPhase.IDLE)
            }
            RenewalOutcome.Revoked -> finish(SessionTerminal.REVOKED)
            // Still valid until it expires; the next foreground tries again.
            is RenewalOutcome.NotRenewed -> Unit
        }
    }

    private fun scheduleTick() {
        tickTask?.cancel()
        tickTask =
            loop.schedule(TICK_MILLIS) {
                tickTask = null
                if (!foregrounded || terminal != null) return@schedule
                advanceClock()
                pump()
                scheduleTick()
            }
    }

    // ------------------------------------------------------------------ reads

    /**
     * Performs the reads that are needed, one at a time, until none is left or the session blocks.
     * Bounded, so a server that keeps answering something unusable cannot spin it.
     */
    internal fun pump() {
        var budget = PUMP_BUDGET
        while (budget > 0 && terminal == null && foregrounded) {
            val next = nextRead() ?: break
            budget--
            perform(next)
        }
        publish()
    }

    /** The next read: the session first, then the collections, then the open artifact. */
    internal fun nextRead(): Read? {
        val status = sink.status()
        if (status.blocked == SinkStatus.Blocked.IDENTITY_MISMATCH) return null
        val blocked = suppressed + waiting
        if (status.session == null || status.needsSession || ReadResource.SESSION in wanted) {
            return if (ReadResource.SESSION in blocked) null else Read(ReadResource.SESSION)
        }
        // Revoked or denied: nothing but a new session read (the next foreground) reopens it.
        if (status.blocked != null) return null
        val want = (wanted + status.due) - blocked
        for (resource in listOf(ReadResource.RUNS, ReadResource.ATTENTION)) {
            if (resource !in want) continue
            if (capabilityOf(resource) in status.capabilities) return Read(resource)
            // Not offered by this session: never called.
            wanted.remove(resource)
        }
        val artifact = openArtifact
        if (artifact != null && ReadResource.ARTIFACT !in blocked && Capability.ARTIFACT in status.capabilities) {
            return Read(ReadResource.ARTIFACT, artifact.first, artifact.second)
        }
        return null
    }

    internal data class Read(val resource: ReadResource, val runId: String? = null, val artifactId: String? = null)

    private fun perform(read: Read) {
        val ticket = "t-" + makeId()
        val generation = sink.beginRead(ticket, read.resource)
        val (method, params) = call(read)
        val outcome = rpc.read(method.wire, params, enrollment.token, method.answer ?: PacketKind.SESSION)
        advanceClock()
        when (outcome) {
            is ReadOutcome.Reply -> {
                sink.deliver(Delivery.Reply(outcome.decoded), generation, ticket)
                settleReply(read, outcome.decoded)
            }
            is ReadOutcome.Failed -> {
                val failure = outcome.failure
                val error = failure.readFailure
                sink.deliver(Delivery.Local(error), generation, ticket)
                settleFailure(read, failure, error)
            }
        }
    }

    private fun settleReply(read: Read, decoded: Decoded<Packet>) {
        when (decoded) {
            is Decoded.Rejected -> {
                if (decoded.reason == WireRejection.SCHEMA_MAJOR || decoded.reason == WireRejection.PROTOCOL_MAJOR) {
                    return finish(SessionTerminal.VERSION_MISMATCH)
                }
                // Asking again would get the same.
                suppressed += read.resource
                wanted.remove(read.resource)
            }
            is Decoded.Accepted -> {
                val packet = decoded.value
                offline = false
                readAttempts = 0
                lastSuccessAt = packet.asOf
                wanted.remove(read.resource)
                if (read.resource == ReadResource.ARTIFACT) openArtifact = null
                val status = sink.status()
                if (status.blocked == SinkStatus.Blocked.IDENTITY_MISMATCH) return finish(SessionTerminal.IDENTITY_MISMATCH)
                // A reply from another daemon boot than the verified session's: rediscover, then
                // read everything again. The reducer has shown nothing it said.
                val session = status.session
                if (packet.kind != PacketKind.SESSION && session != null && packet.context.instanceId != session.instanceId) {
                    wanted += listOf(ReadResource.SESSION, ReadResource.RUNS, ReadResource.ATTENTION)
                }
            }
        }
    }

    private fun settleFailure(read: Read, failure: TransportFailure, error: ErrorData) {
        if (failure.isCredentialInvalid) return finish(SessionTerminal.REVOKED)
        if (error.code == ErrorCode.PROTOCOL_MISMATCH) return finish(SessionTerminal.VERSION_MISMATCH)
        offline = error.code == ErrorCode.UNAVAILABLE && error.retryable
        if (error.retryable) {
            waiting += read.resource
            scheduleRetry(longer = failure.isRateLimited)
        } else {
            suppressed += read.resource
            wanted.remove(read.resource)
            if (read.resource == ReadResource.ARTIFACT) openArtifact = null
        }
    }

    private fun call(read: Read): Pair<MobileMethod, JsonValue> =
        when (read.resource) {
            ReadResource.SESSION -> MobileMethod.SESSION to Json.obj()
            ReadResource.RUNS -> MobileMethod.RUNS to Json.obj()
            ReadResource.ATTENTION -> MobileMethod.ATTENTION to Json.obj()
            ReadResource.ARTIFACT ->
                MobileMethod.ARTIFACT to Json.obj("runId" to Json.str(read.runId.orEmpty()), "artifactId" to Json.str(read.artifactId.orEmpty()))
        }

    private fun capabilityOf(resource: ReadResource): Capability? =
        when (resource) {
            ReadResource.SESSION -> null
            ReadResource.RUNS -> Capability.RUNS
            ReadResource.ATTENTION -> Capability.ATTENTION
            ReadResource.ARTIFACT -> Capability.ARTIFACT
        }

    private fun scheduleRetry(longer: Boolean) {
        if (retryTask != null) return
        val base = RETRY_BACKOFF_MILLIS[minOf(readAttempts, RETRY_BACKOFF_MILLIS.size - 1)]
        // A rate limit asks for a pause: wait at least the longest step.
        val delay = if (longer) RETRY_BACKOFF_MILLIS.last() else base
        readAttempts++
        retryTask =
            loop.schedule(delay) {
                retryTask = null
                if (terminal != null || !foregrounded) return@schedule
                waiting.clear()
                pump()
            }
    }

    private fun finish(outcome: SessionTerminal) {
        if (terminal != null) return
        terminal = outcome
        closeSocket(SocketPhase.IDLE)
        retryTask?.cancel()
        retryTask = null
        tickTask?.cancel()
        tickTask = null
        publish()
        if (!halted) onTerminal(outcome)
    }

    // ------------------------------------------------------------------ socket

    /** Opens the socket and asks for the watch. Returns whether reads now wait for the watch to attach. */
    private fun openSocket(): Boolean {
        val sockets = sockets ?: return false
        if (terminal != null || socket != null) return socketPhase == SocketPhase.CONNECTING
        if (socketPhase != SocketPhase.IDLE && socketPhase != SocketPhase.OFFLINE) return socketPhase == SocketPhase.CONNECTING
        socketPhase = SocketPhase.CONNECTING
        val generation = ++socketGeneration
        val bearer = enrollment.token
        val id = "watch-" + makeId()
        watchId = id
        startThread {
            val connection =
                try {
                    sockets.connect(origin, bearer)
                } catch (closed: SocketClosed) {
                    loop.post { socketEnded(closed.code, generation) }
                    return@startThread
                } catch (_: IOException) {
                    loop.post { socketEnded(null, generation) }
                    return@startThread
                }
            if (!adopt(connection)) {
                connection.close()
                return@startThread
            }
            loop.post { socketOpened(connection, generation) }
            try {
                connection.send(Json.bytes(RpcClient.requestEnvelope(id, WATCH_METHOD, Json.obj())))
                while (true) {
                    val frame = connection.receive()
                    loop.post { if (generation == socketGeneration) handleFrame(frame) }
                }
            } catch (closed: SocketClosed) {
                loop.post { socketEnded(closed.code, generation) }
            } catch (_: IOException) {
                loop.post { socketEnded(null, generation) }
            } finally {
                synchronized(openSockets) { openSockets.remove(connection) }
            }
        }
        return true
    }

    /** Keeps [connection] for [stop] to close; false once stopped, when the caller closes it. */
    private fun adopt(connection: SocketConnection): Boolean =
        synchronized(openSockets) {
            if (halted) return false
            openSockets += connection
            true
        }

    private fun socketOpened(connection: SocketConnection, generation: Int) {
        if (generation != socketGeneration || terminal != null) {
            connection.close()
            return
        }
        socket = connection
    }

    internal fun handleFrame(frame: ByteArray) {
        val envelope =
            try {
                RpcClient.envelope(frame)
            } catch (_: WireRejected) {
                // A frame this build cannot read may have been an invalidation: reread everything.
                sink.notify(Delivery.Notification(Decoded.Rejected(WireRejection.INVALID_JSON)))
                return pump()
            }
        when (Json.string(Json.member(envelope, "kind"))) {
            "response" -> {
                val id = watchId ?: return
                if (Json.string(Json.member(envelope, "id")) != id) return
                watchId = null
                if (Json.bool(Json.member(envelope, "ok")) == true) {
                    socketPhase = SocketPhase.LIVE
                    socketAttempts = 0
                    // Watch, then snapshot: everything read before the feed was attached is reread.
                    sink.foreground()
                    wanted += listOf(ReadResource.SESSION, ReadResource.RUNS, ReadResource.ATTENTION)
                    suppressed.clear()
                } else {
                    // No feed for this session (an older daemon, or no `watch` capability). Reads
                    // still work; a refused credential shows up on the next read.
                    closeSocket(SocketPhase.UNSUPPORTED)
                }
                pump()
            }
            "notification" -> {
                if (Json.string(Json.member(envelope, "method")) != MobileMethod.INVALIDATED.wire) return
                // The same decoder the shared fixtures are held to, over the same bytes.
                sink.notify(Delivery.Notification(InvalidationDecoder.decode(frame)))
                pump()
            }
            else -> Unit
        }
    }

    private fun socketEnded(code: Int?, generation: Int) {
        if (generation != socketGeneration) return
        socket = null
        watchId = null
        if (terminal != null) return
        val wasConnecting = socketPhase == SocketPhase.CONNECTING
        when (SocketCloseMeaning.of(code)) {
            SocketCloseMeaning.CREDENTIAL_INVALID -> {
                // Revoked, expired or rotated: the next read says which.
                socketPhase = SocketPhase.OFFLINE
                wanted += ReadResource.SESSION
                pump()
                if (terminal == null) scheduleReconnect()
            }
            SocketCloseMeaning.FORBIDDEN -> {
                socketPhase = SocketPhase.PARKED
                wanted += ReadResource.SESSION
                pump()
            }
            SocketCloseMeaning.SUPERSEDED -> {
                socketPhase = SocketPhase.PARKED
                publish()
            }
            SocketCloseMeaning.ENDED -> {
                socketPhase = SocketPhase.OFFLINE
                // Never attached: read what can be read, and try the feed again later.
                if (wasConnecting) pump()
                scheduleReconnect()
                publish()
            }
        }
    }

    private fun scheduleReconnect() {
        if (reconnectTask != null || terminal != null || sockets == null || !foregrounded) return
        val delay = RETRY_BACKOFF_MILLIS[minOf(socketAttempts, RETRY_BACKOFF_MILLIS.size - 1)]
        socketAttempts++
        reconnectTask =
            loop.schedule(delay) {
                reconnectTask = null
                if (terminal != null || !foregrounded || socketPhase != SocketPhase.OFFLINE) return@schedule
                openSocket()
                publish()
            }
    }

    private fun closeSocket(phase: SocketPhase) {
        socketGeneration++
        socket?.close()
        socket = null
        reconnectTask?.cancel()
        reconnectTask = null
        watchId = null
        socketPhase = phase
    }

    // ------------------------------------------------------------------ state

    private fun advanceClock() {
        val now = clock.monotonicMillis()
        if (now > lastMonotonic) sink.advance(now - lastMonotonic)
        lastMonotonic = maxOf(lastMonotonic, now)
    }

    /** The connection as the screens show it, from the socket and the reads. */
    internal fun connection(): ConnectionData {
        val status = sink.status()
        val freshness =
            when {
                lastSuccessAt == null -> Freshness.NONE
                offline || status.due.isNotEmpty() || status.needsSession -> Freshness.STALE
                else -> Freshness.FRESH
            }
        val (state, reason) =
            when {
                terminal == SessionTerminal.VERSION_MISMATCH -> ConnectionState.MISMATCH to ConnectionReason.PROTOCOL
                terminal == SessionTerminal.REVOKED || terminal == SessionTerminal.EXPIRED || status.blocked != null ->
                    ConnectionState.DISCONNECTED to ConnectionReason.DENIED
                !foregrounded -> ConnectionState.DISCONNECTED to ConnectionReason.NONE
                socketPhase == SocketPhase.LIVE -> if (offline) ConnectionState.DISCONNECTED to ConnectionReason.OFFLINE else ConnectionState.LIVE to ConnectionReason.NONE
                socketPhase == SocketPhase.CONNECTING -> ConnectionState.RECONNECTING to ConnectionReason.RECOVERING
                socketPhase == SocketPhase.OFFLINE -> ConnectionState.DISCONNECTED to ConnectionReason.OFFLINE
                socketPhase == SocketPhase.PARKED -> ConnectionState.DISCONNECTED to ConnectionReason.UNAVAILABLE
                offline -> ConnectionState.DISCONNECTED to ConnectionReason.OFFLINE
                lastSuccessAt == null -> ConnectionState.RECONNECTING to ConnectionReason.RECOVERING
                else -> ConnectionState.LIVE to ConnectionReason.NONE
            }
        return ConnectionData(state, freshness, lastSuccessAt, reason)
    }

    private fun publish() {
        val connection = connection()
        if (connection == lastConnection) return
        lastConnection = connection
        sink.notify(Delivery.Local(connection))
    }

    internal companion object {
        const val WATCH_METHOD = "mobile.watch"

        /** How often a foregrounded session moves the reducer's clock and reads what is due. */
        const val TICK_MILLIS = 15_000L

        /** Reads one pump may make: well inside the daemon's 120 reads a minute. */
        const val PUMP_BUDGET = 16

        val RETRY_BACKOFF_MILLIS = longArrayOf(1_000, 2_000, 5_000)
    }
}
