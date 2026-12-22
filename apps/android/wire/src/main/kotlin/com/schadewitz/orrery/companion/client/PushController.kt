// Push registration bound to the enrollment the app is using now (#1848): the counterpart of the
// iPhone's PushLifecycle, with the retries the Android side schedules itself.
//
// Three inputs decide whether a register is sent: an enrollment (a pairing the app is using), an
// FCM token, and alerts allowed on this phone. With all three, the address is registered; without
// an enrollment nothing is ever sent. A new token, a renewed credential or a new pairing sends it
// again; so does a foreground ([PushController.refresh]), which the registrar answers locally as
// Unchanged within its refresh interval. A failure that may pass is retried with an exponential
// backoff; one that will not waits for the next input.
//
// Ending: a revocation or an expiry ([PushController.ended]) only forgets, because the credential can
// no longer call anything and the daemon already dropped the address. Forget ([PushController.unpair])
// unregisters while the credential still works, best effort, and stops: nothing registers again
// until a new pairing is adopted.
//
// Every public method may be called from any thread. The work runs on [DriverLoop], one piece at a
// time, so an unregister always follows any register sent before it. Each adopt, renewal, end and
// Forget starts a new generation; a retry timer from an older generation does nothing.
package com.schadewitz.orrery.companion.client

import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/** Where push registration stands. Shown nowhere as fact about delivery: FCM acceptance is not display. */
public enum class PushPhase {
    /** No enrollment: nothing is registered or sent. */
    IDLE,

    /** Paired, but no token yet, or alerts are not allowed on this phone. */
    WAITING,
    REGISTERING,

    /** The daemon holds this phone's current address. */
    REGISTERED,

    /** A failure that may pass; a retry is scheduled. */
    RETRYING,

    /** A failure a retry will not fix; the next token, renewal, pairing or foreground tries again. */
    FAILED,

    /** This daemon takes no FCM address. In-app reads still work. */
    UNSUPPORTED,
}

/** Delay before retry [attempt] (0 first): [baseMillis] doubling up to [capMillis], then [jitter]. */
public class PushBackoff(
    private val baseMillis: Long = 5_000,
    private val capMillis: Long = 30 * 60 * 1000L,
    /** Spreads retries out; the delay it is given is the most it may return. Tests leave it as is. */
    private val jitter: (Long) -> Long = { it },
) {
    public fun delay(attempt: Int): Long {
        val shift = attempt.coerceIn(0, 30)
        val raw = if (baseMillis > (capMillis shr shift)) capMillis else baseMillis shl shift
        return jitter(raw.coerceAtMost(capMillis)).coerceIn(0, capMillis)
    }
}

/** A Forget's unregister, which the Forget waits for for a bounded time and never longer. */
public class PushUnpairing internal constructor() {
    private val done = CountDownLatch(1)

    internal fun finish() = done.countDown()

    /** Waits up to [timeoutMillis]. Returns whether the unregister was tried (answered or not). */
    public fun await(timeoutMillis: Long): Boolean =
        try {
            done.await(timeoutMillis, TimeUnit.MILLISECONDS)
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
            false
        }
}

public class PushController(
    private val registrar: PushRegistrar,
    private val loop: DriverLoop,
    private val backoff: PushBackoff = PushBackoff(),
    /** Called on the loop when a register was refused because the credential is gone. */
    private val onRevoked: () -> Unit = {},
    /** Called on the loop with every change of [phase]. */
    private val onPhase: (PushPhase) -> Unit = {},
) {
    // Touched only on the loop.
    private var enrollment: StoredEnrollment? = null
    private var token: FcmToken? = null
    private var alertsAllowed = false
    private var generation = 0L
    private var failures = 0
    private var retryTimer: DriverLoop.Cancellable? = null

    @Volatile public var phase: PushPhase = PushPhase.IDLE
        private set

    /** A session started with [enrollment]: a pairing, or the app opened while paired. */
    public fun adopt(enrollment: StoredEnrollment) {
        loop.post {
            newGeneration()
            this.enrollment = enrollment
            tryRegister()
        }
    }

    /** The current enrollment's credential was renewed: the address is sent again with the new one. */
    public fun renewed(enrollment: StoredEnrollment) {
        loop.post {
            val current = this.enrollment ?: return@post
            if (current.origin != enrollment.origin || current.workspaceId != enrollment.workspaceId ||
                current.enrollmentId != enrollment.enrollmentId
            ) {
                return@post
            }
            newGeneration()
            this.enrollment = enrollment
            tryRegister()
        }
    }

    /** Firebase handed over a token: the first one, or a rotated one. */
    public fun token(token: FcmToken) {
        loop.post {
            if (token == this.token && phase != PushPhase.FAILED) return@post
            this.token = token
            restart()
        }
    }

    /**
     * Firebase handed over a token the daemon would refuse ([FcmToken.of] gave null). Nothing is
     * sent: the address stays unregistered and [phase] says FAILED, rather than a register that
     * the daemon refuses again on every retry. A later valid token registers as usual.
     */
    public fun tokenRefused() {
        loop.post {
            newGeneration()
            token = null
            if (enrollment == null) setPhase(PushPhase.IDLE) else setPhase(PushPhase.FAILED)
        }
    }

    /** Whether this phone shows the app's notifications (the permission and the app's notification switch). */
    public fun alerts(allowed: Boolean) {
        loop.post {
            if (allowed == alertsAllowed) return@post
            alertsAllowed = allowed
            restart()
        }
    }

    /** The app came to the front: register again unless a retry is already scheduled. */
    public fun refresh() {
        loop.post {
            if (phase == PushPhase.RETRYING || phase == PushPhase.REGISTERING) return@post
            failures = 0
            tryRegister()
        }
    }

    /**
     * The session ended because the credential was revoked or expired: the daemon dropped the
     * address itself, so it is only forgotten here, and the enrollment is retired.
     */
    public fun ended() {
        loop.post {
            val gone = enrollment
            newGeneration()
            enrollment = null
            registrar.forget(gone)
            setPhase(PushPhase.IDLE)
        }
    }

    /**
     * Forget: unregister the current enrollment's address while its credential still works, retire
     * it and stop. The token is dropped too (the app deletes it from Firebase). Best effort: the
     * returned handle says when it was tried; a Forget waits a bounded time and goes on regardless.
     */
    public fun unpair(): PushUnpairing {
        val handle = PushUnpairing()
        loop.post {
            try {
                val leaving = enrollment
                newGeneration()
                enrollment = null
                token = null
                setPhase(PushPhase.IDLE)
                if (leaving != null) registrar.unregister(leaving)
            } finally {
                handle.finish()
            }
        }
        return handle
    }

    private fun newGeneration() {
        generation++
        failures = 0
        retryTimer?.cancel()
        retryTimer = null
    }

    private fun restart() {
        newGeneration()
        tryRegister()
    }

    /** Registers if there is an enrollment, a token and alerts are allowed. On the loop. */
    private fun tryRegister() {
        val enrollment = this.enrollment ?: return setPhase(PushPhase.IDLE)
        val token = this.token
        if (token == null || !alertsAllowed) return setPhase(PushPhase.WAITING)
        setPhase(PushPhase.REGISTERING)
        when (val outcome = registrar.register(token, enrollment)) {
            PushOutcome.Registered, PushOutcome.Unchanged -> {
                failures = 0
                setPhase(PushPhase.REGISTERED)
            }
            PushOutcome.Revoked -> {
                setPhase(PushPhase.FAILED)
                onRevoked()
            }
            PushOutcome.Unsupported -> setPhase(PushPhase.UNSUPPORTED)
            PushOutcome.Stale -> setPhase(PushPhase.IDLE)
            is PushOutcome.Failed ->
                if (outcome.retryable) scheduleRetry() else setPhase(PushPhase.FAILED)
        }
    }

    private fun scheduleRetry() {
        val scheduledIn = generation
        val delay = backoff.delay(failures)
        failures++
        setPhase(PushPhase.RETRYING)
        retryTimer =
            loop.schedule(delay) {
                loop.post {
                    if (scheduledIn != generation || phase != PushPhase.RETRYING) return@post
                    retryTimer = null
                    tryRegister()
                }
            }
    }

    private fun setPhase(next: PushPhase) {
        if (phase == next) return
        phase = next
        onPhase(next)
    }
}
