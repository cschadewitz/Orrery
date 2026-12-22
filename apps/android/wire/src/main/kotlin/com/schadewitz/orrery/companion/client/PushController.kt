// Push registration bound to the enrollment the app is using now (#1848): the counterpart of the
// iPhone's PushLifecycle, with the retries the Android side schedules itself.
//
// Alerts are opt-in and reversible. A register is sent only while alerts are *effectively on*:
// the person chose Turn on in the app ([AlertsConsent.OPTED_IN], kept by the [PushStateStore]),
// the system shows the app's notifications, the phone is paired, and the build has a Firebase
// config. The system permission alone never registers: on Android 12 and earlier it is on by
// default. Until alerts are effectively on, Firebase is not started and no token is fetched.
//
// While on: a new token, a renewed credential or a new pairing sends the register again; so does
// a foreground ([PushController.refresh]), which the registrar answers locally as Unchanged within
// its refresh interval. A failure that may pass is retried with an exponential backoff; one that
// will not waits for the next input.
//
// Turning off (Not now, Turn off, notifications switched off for the app, noticed at the next
// foreground or relaunch): the daemon's address is withdrawn (`mobile.pushUnregister`) while the
// credential works, then Firebase is stopped (its token deleted, auto-init off). The enrollment is
// not retired, so Turn on later starts Firebase again, fetches a fresh token and registers. An
// unregister that does not go through is kept as owed, retried a bounded number of times, and
// again at every foreground until the daemon confirms it, so the address does not linger.
//
// Ending: a revocation or an expiry ([PushController.ended]) only forgets, because the credential can
// no longer call anything and the daemon already dropped the address. Forget ([PushController.unpair])
// unregisters while the credential still works, best effort, and stops: nothing registers again
// until a new pairing is adopted. Both stop Firebase and clear the choice, so a new pairing asks.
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

    /** Paired, but alerts are off: not chosen in the app, or notifications are off for it. Nothing is registered. */
    OFF,

    /** Alerts are on and there is no token yet, or whether notifications are allowed is not known yet. */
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

/**
 * Firebase, as the controller drives it. [start] and [stop] are only called on the loop, and only
 * as alerts turn effectively on or off; neither blocks.
 */
public interface PushPlatform {
    /** Whether this build can receive alerts at all (it was given a Firebase config). */
    public val configured: Boolean

    /**
     * Start Firebase, let it keep the token current, and fetch the token: reported through
     * [PushController.token] or [PushController.tokenRefused].
     */
    public fun start()

    /** Stop Firebase: auto-init off, the token (and the installation) deleted. Best effort. */
    public fun stop()
}

public class PushController(
    private val registrar: PushRegistrar,
    /** The same store the registrar keeps its record in: the choice and an owed unregister live there too. */
    private val store: PushStateStore,
    private val platform: PushPlatform,
    private val loop: DriverLoop,
    private val backoff: PushBackoff = PushBackoff(),
    /** Called on the loop when a register was refused because the credential is gone. */
    private val onRevoked: () -> Unit = {},
    /** Called on the loop with every change of [phase]. */
    private val onPhase: (PushPhase) -> Unit = {},
    /** Called on the loop with every change of [consent]. */
    private val onConsent: (AlertsConsent) -> Unit = {},
) {
    // Touched only on the loop.
    private var enrollment: StoredEnrollment? = null
    private var token: FcmToken? = null

    /** Whether the system shows the app's notifications; null until the app has said. */
    private var alertsAllowed: Boolean? = null

    /** [PushPlatform.start] was called in this process and not stopped since. */
    private var started = false
    private var generation = 0L
    private var failures = 0
    private var retryTimer: DriverLoop.Cancellable? = null
    private var unregisterAttempts = 0
    private var unregisterRound = 0L
    private var unregisterTimer: DriverLoop.Cancellable? = null

    @Volatile public var phase: PushPhase = PushPhase.IDLE
        private set

    /** The person's choice about alerts, as kept in the store. */
    @Volatile public var consent: AlertsConsent = store.load().consent
        private set

    /** A session started with [enrollment]: a pairing, or the app opened while paired. */
    public fun adopt(enrollment: StoredEnrollment) {
        loop.post {
            newGeneration()
            this.enrollment = enrollment
            // An unregister owed for another enrollment cannot be sent any more: its credential is gone.
            val owed = store.load().pendingUnregister
            if (owed != null && owed != enrollment.enrollmentId) update { it.copy(pendingUnregister = null) }
            evaluate()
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
            evaluate()
        }
    }

    /** Firebase handed over a token: the first one, or a rotated one. Dropped unless alerts are on. */
    public fun token(token: FcmToken) {
        loop.post {
            if (!effective()) return@post
            if (token == this.token && phase != PushPhase.FAILED) return@post
            this.token = token
            newGeneration()
            tryRegister()
        }
    }

    /**
     * Firebase handed over a token the daemon would refuse ([FcmToken.of] gave null). Nothing is
     * sent: the address stays unregistered and [phase] says FAILED, rather than a register that
     * the daemon refuses again on every retry. A later valid token registers as usual.
     */
    public fun tokenRefused() {
        loop.post {
            if (!effective()) return@post
            newGeneration()
            token = null
            setPhase(PushPhase.FAILED)
        }
    }

    /** Whether this phone shows the app's notifications (the permission and the app's notification switch). */
    public fun alerts(allowed: Boolean) {
        loop.post {
            if (allowed == alertsAllowed) return@post
            alertsAllowed = allowed
            newGeneration()
            evaluate()
        }
    }

    /** The person chose Turn on alerts. Registers once notifications are allowed too. */
    public fun optIn() {
        loop.post {
            setConsent(AlertsConsent.OPTED_IN)
            newGeneration()
            evaluate()
        }
    }

    /** The person chose Not now, or turned alerts off: the address is withdrawn and Firebase stopped. */
    public fun decline() {
        loop.post {
            setConsent(AlertsConsent.DECLINED)
            newGeneration()
            evaluate()
        }
    }

    /**
     * The app came to the front: notice a change that happened while it was away, try an owed
     * unregister again, and register again unless a retry is already scheduled.
     */
    public fun refresh() {
        loop.post {
            cancelUnregisterRetry()
            unregisterAttempts = 0
            if (phase == PushPhase.RETRYING || phase == PushPhase.REGISTERING) return@post
            failures = 0
            evaluate()
        }
    }

    /**
     * The session ended because the credential was revoked or expired: the daemon dropped the
     * address itself, so it is only forgotten here, and the enrollment is retired. Firebase stops
     * and the choice is cleared: a new pairing asks again.
     */
    public fun ended() {
        loop.post {
            val gone = enrollment
            newGeneration()
            cancelUnregisterRetry()
            enrollment = null
            token = null
            registrar.forget(gone)
            leave()
            setPhase(PushPhase.IDLE)
        }
    }

    /**
     * Forget: unregister the current enrollment's address while its credential still works, retire
     * it and stop. Firebase stops (its token is deleted) and the choice is cleared, so a new
     * pairing asks again. Best effort: the returned handle says when it was tried; a Forget waits
     * a bounded time and goes on regardless.
     */
    public fun unpair(): PushUnpairing {
        val handle = PushUnpairing()
        loop.post {
            try {
                val leaving = enrollment
                newGeneration()
                cancelUnregisterRetry()
                enrollment = null
                token = null
                setPhase(PushPhase.IDLE)
                if (leaving != null) registrar.unregister(leaving)
                leave()
            } finally {
                handle.finish()
            }
        }
        return handle
    }

    /** Alerts are effectively on: chosen, allowed, paired and possible in this build. On the loop. */
    private fun effective(): Boolean =
        consent == AlertsConsent.OPTED_IN && alertsAllowed == true && enrollment != null && platform.configured

    /** Brings Firebase and the daemon's address in line with [effective]. On the loop. */
    private fun evaluate() {
        val enrollment = this.enrollment ?: return setPhase(PushPhase.IDLE)
        // Chosen, but whether notifications are allowed is not known yet: decide nothing either way.
        if (consent == AlertsConsent.OPTED_IN && alertsAllowed == null && platform.configured) return setPhase(PushPhase.WAITING)
        if (effective()) engage() else disengage(enrollment)
    }

    /** Alerts are on: start Firebase (once per process) for a fresh token, and register. */
    private fun engage() {
        cancelUnregisterRetry()
        // A register replaces whatever address the enrollment still holds.
        if (store.load().pendingUnregister != null) update { it.copy(pendingUnregister = null) }
        if (!started) {
            started = true
            token = null
            update { it.copy(pushStarted = true) }
            platform.start()
        }
        tryRegister()
    }

    /** Alerts are off: withdraw the address if one may be held, then stop Firebase if it was started. */
    private fun disengage(enrollment: StoredEnrollment) {
        newGeneration()
        token = null
        val state = store.load()
        val mayHoldAddress = state.registration != null || state.pendingUnregister != null || state.pushStarted || started
        // An owed unregister with a retry already scheduled is left to that retry.
        if (mayHoldAddress && unregisterTimer == null) withdraw(enrollment)
        stopPlatform()
        setPhase(PushPhase.OFF)
    }

    /** `mobile.pushUnregister`, kept as owed when it does not go through. */
    private fun withdraw(enrollment: StoredEnrollment) {
        when (val outcome = registrar.withdraw(enrollment)) {
            Withdrawal.Done -> {
                unregisterAttempts = 0
                update { it.copy(pendingUnregister = null) }
            }
            is Withdrawal.Failed -> {
                update { it.copy(pendingUnregister = enrollment.enrollmentId) }
                if (outcome.retryable && unregisterAttempts < MAX_UNREGISTER_RETRIES) scheduleUnregisterRetry()
            }
        }
    }

    private fun scheduleUnregisterRetry() {
        val round = ++unregisterRound
        val delay = backoff.delay(unregisterAttempts)
        unregisterAttempts++
        unregisterTimer =
            loop.schedule(delay) {
                loop.post {
                    if (round != unregisterRound) return@post
                    unregisterTimer = null
                    val current = enrollment ?: return@post
                    if (effective() || store.load().pendingUnregister != current.enrollmentId) return@post
                    withdraw(current)
                }
            }
    }

    private fun cancelUnregisterRetry() {
        unregisterRound++
        unregisterTimer?.cancel()
        unregisterTimer = null
    }

    /** Firebase stops if it was started, in this process or before a relaunch. */
    private fun stopPlatform() {
        if (!started && !store.load().pushStarted) return
        started = false
        update { it.copy(pushStarted = false) }
        platform.stop()
    }

    /** The pairing is gone (Forget, revocation, expiry): stop Firebase, forget the choice and anything owed. */
    private fun leave() {
        stopPlatform()
        update { it.copy(pendingUnregister = null) }
        setConsent(AlertsConsent.UNASKED)
    }

    private fun setConsent(next: AlertsConsent) {
        if (store.load().consent != next) update { it.copy(consent = next) }
        if (consent == next) return
        consent = next
        onConsent(next)
    }

    private fun update(change: (PushLocalState) -> PushLocalState) {
        val before = store.load()
        val after = change(before)
        if (after != before) store.save(after)
    }

    private fun newGeneration() {
        generation++
        failures = 0
        retryTimer?.cancel()
        retryTimer = null
    }

    /** Registers if alerts are effectively on and there is a token. On the loop. */
    private fun tryRegister() {
        val enrollment = this.enrollment ?: return setPhase(PushPhase.IDLE)
        if (!effective()) return setPhase(PushPhase.OFF)
        val token = this.token ?: return setPhase(PushPhase.WAITING)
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

    public companion object {
        /** Scheduled retries of an unregister that did not go through, before waiting for the next foreground. */
        public const val MAX_UNREGISTER_RETRIES: Int = 3
    }
}
