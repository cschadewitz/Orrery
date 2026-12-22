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
// Lifecycles (#1848 review): Firebase is started, asked for a token and torn down only on the loop.
// Every token fetch, teardown, change of pairing, end and Forget moves an epoch on, and a fetch's
// answer is bound to the epoch it was asked under, so an answer from before Turn off, a Forget or a
// re-pairing never reaches the next registration. Firebase's own report of a rotated token
// (`onNewToken`) carries no lifecycle, so its value is never taken: it only asks for an epoch-bound
// fetch, and only while Firebase runs for alerts that are on ([PushController.tokenChanged]).
// A teardown (auto-init off, token and installation deleted) is asynchronous, and a start asked for
// meanwhile waits for it to finish; if it failed, alerts say so and Retry tears down again first.
// That a teardown is owed is kept in the store ([PushLocalState.cleanupPending]) before it begins
// and cleared only once it succeeded, so a process killed during it, or after it failed, finishes it
// at the next adopt before anything starts, and a cold start does not resume.
//
// Durability (#1848 review): every step that a relaunch must know about is saved, and the save
// acknowledged by the store ([PushStateStore.save] true), before the step begins: that a teardown is
// owed before Firebase deletes anything, that Firebase was started before it starts, a change of
// choice before it acts, an owed unregister before it is left to a retry. A save the store refuses
// begins nothing: alerts stay off (a Turn off holds in memory at once, a Turn on only once kept),
// the phase is UNAVAILABLE with [PushUnavailable.STATE_NOT_SAVED], and Retry (or the next foreground,
// pairing or permission change) writes it again before going on. A save that only clears a record
// (an owed unregister replaced by a register, a registration withdrawn) may fail without harm: what
// is left costs one more unregister or teardown later.
// What was saved is judged only by the store's acknowledgement, never by reading the store back: a
// refused save may still show in its reads (SharedPreferences changes memory before the disk write
// that fails), so the loop goes by the last acknowledged state ([AcknowledgedPushStateStore]), and
// after a refusal writes the next change even when it equals that state.
// The phase says REGISTERED only once the daemon confirmed the address; until then WAITING,
// REGISTERING or RETRYING, and UNAVAILABLE with a reason when it cannot be on.
//
// At process start ([PushColdStart]) Firebase is resumed only when alerts are chosen, the system
// allows them and the vault holds a usable, unexpired credential; push state left from a pairing
// that is gone is retired ([PushController.ended]) instead.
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

    /**
     * Alerts are on and there is no token yet: Firebase is starting, a token is being fetched, an
     * earlier teardown is still finishing, or whether notifications are allowed is not known yet.
     */
    WAITING,
    REGISTERING,

    /** The daemon confirmed it holds this phone's current address. The only phase shown as "on". */
    REGISTERED,

    /** A failure that may pass; a retry is scheduled. */
    RETRYING,

    /** Alerts cannot be on, for [PushController.unavailable]; the next foreground or Retry tries again where that can help. */
    UNAVAILABLE,
}

/** Why alerts are chosen and allowed but cannot be on. */
public enum class PushUnavailable {
    /** This build has no Firebase config. */
    NOT_CONFIGURED,

    /** Google Play services is missing or unusable, so Firebase cannot hand over a token. */
    NO_PLAY_SERVICES,

    /** Firebase could not fetch a token, or handed over one the daemon would refuse. */
    TOKEN_FAILED,

    /** The daemon refused the register in a way a retry by itself will not fix (the credential included). */
    REGISTRATION_REFUSED,

    /** This daemon takes no FCM address. In-app reads still work. */
    UNSUPPORTED,

    /** The previous Firebase teardown (token and installation deletion) did not finish, so no new start was made. */
    TEARDOWN_FAILED,

    /**
     * The phone could not save the choice, or a step a relaunch must know about (a teardown owed,
     * Firebase started, an unregister owed), so that step was not begun and alerts stay off.
     */
    STATE_NOT_SAVED,
    ;

    /** Whether trying again can help, so the panel offers Retry. */
    public val retryable: Boolean get() = this != NOT_CONFIGURED && this != UNSUPPORTED
}

/** What one token fetch gave. */
public sealed interface TokenFetch {
    public class Fetched(public val token: FcmToken) : TokenFetch {
        override fun toString(): String = "Fetched"
    }

    public data class Failed(val reason: PushUnavailable) : TokenFetch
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
 * Firebase, as the controller drives it. [start] and [stop] are only called on the loop: [start]
 * as alerts turn effectively on, after a failed fetch, and when Firebase says the token may have
 * changed; [stop] as they turn off or to finish a teardown that is owed. Neither blocks. Each reports once, from any thread; the
 * controller binds every report to the lifecycle it was asked in and drops it after that.
 */
public interface PushPlatform {
    /** Whether this build can receive alerts at all (it was given a Firebase config). */
    public val configured: Boolean

    /** Start Firebase, let it keep the token current, and fetch the token: the answer, or why there is none, goes to [report]. */
    public fun start(report: (TokenFetch) -> Unit)

    /**
     * Stop Firebase: auto-init off, the token and the installation deleted. [done] says whether
     * both deletions completed. No [start] is made until it has been called.
     */
    public fun stop(done: (Boolean) -> Unit)
}

public class PushController(
    private val registrar: PushRegistrar,
    private val platform: PushPlatform,
    private val loop: DriverLoop,
    private val backoff: PushBackoff = PushBackoff(),
    /** Called on the loop when a register was refused because the credential is gone. */
    private val onRevoked: () -> Unit = {},
    /** Called on the loop with every change of [phase] or [unavailable]. */
    private val onPhase: (PushPhase) -> Unit = {},
    /** Called on the loop with every change of [consent]. */
    private val onConsent: (AlertsConsent) -> Unit = {},
) {
    /**
     * The registrar's store, as acknowledged ([AcknowledgedPushStateStore]): the choice, an owed
     * unregister and the teardown and start marks live there next to the registration. Every read
     * here is of the last state the store acknowledged, never one read back after a refused save;
     * a fresh process starts from what the disk holds.
     */
    private val store: AcknowledgedPushStateStore = registrar.store

    /** Firebase in this process, as the controller has driven it. */
    private enum class Platform { STOPPED, RUNNING, STOPPING }

    // Touched only on the loop.
    private var enrollment: StoredEnrollment? = null
    private var token: FcmToken? = null

    /** Whether the system shows the app's notifications; null until the app has said. */
    private var alertsAllowed: Boolean? = null

    private var platformState = Platform.STOPPED

    /**
     * Moves on at every token fetch, teardown, change of pairing, end and Forget. A fetch's answer
     * carries the value it was asked under and is dropped once it moved on, so a token fetched for
     * an earlier lifecycle never reaches a later registration.
     */
    private var epoch = 0L

    /** A fetch asked under the current [epoch] has not answered yet. */
    private var fetching = false

    /** Alerts turned on while a teardown was still running: start once it has finished. */
    private var startAfterStop = false

    private var stopRound = 0L
    private var generation = 0L
    private var failures = 0
    private var retryTimer: DriverLoop.Cancellable? = null
    private var unregisterAttempts = 0
    private var unregisterRound = 0L
    private var unregisterTimer: DriverLoop.Cancellable? = null

    /** A choice the store refused to keep: written again by the next [evaluate] before anything else. */
    private var wantedConsent: AlertsConsent? = null

    @Volatile public var phase: PushPhase = PushPhase.IDLE
        private set

    /** Why alerts cannot be on, while [phase] is [PushPhase.UNAVAILABLE]; otherwise null. */
    @Volatile public var unavailable: PushUnavailable? = null
        private set

    /** A Firebase teardown is running: a message that arrives now shows nothing. */
    @Volatile public var tearingDown: Boolean = false
        private set

    /**
     * What the store last acknowledged (a fresh process: what the disk holds). Never a state the
     * store refused, which a read of the store itself may show.
     */
    public fun storedState(): PushLocalState = store.load()

    /** The person's choice about alerts, as kept in the store. */
    @Volatile public var consent: AlertsConsent = store.load().consent
        private set

    /** A session started with [enrollment]: a pairing, or the app opened while paired. */
    public fun adopt(enrollment: StoredEnrollment) {
        loop.post {
            newGeneration()
            val previous = this.enrollment
            this.enrollment = enrollment
            // Another pairing: a token fetched for the one before is not this one's.
            if (previous != null && !sameEnrollment(previous, enrollment)) newEpoch()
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
            if (!sameEnrollment(current, enrollment)) return@post
            newGeneration()
            this.enrollment = enrollment
            evaluate()
        }
    }

    /**
     * Firebase reported that the token may have changed (`onNewToken`, with a value or one the
     * daemon would refuse). The report carries no lifecycle and may be late, so what it carried is
     * never used: while Firebase runs for alerts that are on, the token is fetched again under a
     * new epoch and only that answer registers (or, refused, says UNAVAILABLE). Otherwise nothing.
     */
    public fun tokenChanged() {
        loop.post {
            if (platformState != Platform.RUNNING || !effective()) return@post
            newGeneration()
            fetch()
            tryRegister()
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
            newGeneration()
            if (setConsent(AlertsConsent.OPTED_IN)) evaluate() else notSaved()
        }
    }

    /** The person chose Not now, or turned alerts off: the address is withdrawn and Firebase stopped. */
    public fun decline() {
        loop.post {
            newGeneration()
            // Not kept, Turn off still holds in this process; nothing is withdrawn or torn down until it is.
            if (setConsent(AlertsConsent.DECLINED)) evaluate() else notSaved()
        }
    }

    /**
     * The app came to the front, or the person chose Retry: notice a change that happened while it
     * was away, try an owed unregister or a failed teardown again, fetch a token again after a
     * failed fetch, and register again unless a retry is already scheduled.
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
     * The session ended because the credential was revoked or expired, or a cold start found no
     * usable credential ([PushColdStart.RETIRE]): the daemon dropped the address itself, so it is
     * only forgotten here, and the enrollment is retired. Firebase stops and the choice is
     * cleared: a new pairing asks again.
     */
    public fun ended() {
        loop.post {
            val gone = enrollment
            newGeneration()
            newEpoch()
            cancelUnregisterRetry()
            enrollment = null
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
                newEpoch()
                cancelUnregisterRetry()
                enrollment = null
                setPhase(PushPhase.IDLE)
                if (leaving != null) registrar.unregister(leaving)
                leave()
            } finally {
                handle.finish()
            }
        }
        return handle
    }

    private fun sameEnrollment(a: StoredEnrollment, b: StoredEnrollment): Boolean =
        a.origin == b.origin && a.workspaceId == b.workspaceId && a.enrollmentId == b.enrollmentId

    /** Alerts are effectively on: chosen, allowed, paired and possible in this build. On the loop. */
    private fun effective(): Boolean =
        consent == AlertsConsent.OPTED_IN && alertsAllowed == true && enrollment != null && platform.configured

    /** Brings Firebase and the daemon's address in line with [effective]. On the loop. */
    private fun evaluate() {
        // A choice the store refused is kept first; until it is, nothing starts, stops or registers.
        wantedConsent?.let { if (!setConsent(it)) return notSaved() }
        val enrollment =
            this.enrollment ?: run {
                // A Forget or an end whose teardown could not be marked as owed: try again.
                if (platformState == Platform.RUNNING) stopPlatform()
                return setPhase(PushPhase.IDLE)
            }
        // Chosen, but whether notifications are allowed is not known yet: decide nothing either way.
        if (consent == AlertsConsent.OPTED_IN && alertsAllowed == null && platform.configured) return setPhase(PushPhase.WAITING)
        if (effective()) engage() else disengage(enrollment)
    }

    /**
     * Alerts are on: start Firebase (once per lifecycle) for a fresh token, and register. A
     * teardown still running, or one that failed, comes first: nothing starts until it is done.
     */
    private fun engage() {
        cancelUnregisterRetry()
        // A register replaces whatever address the enrollment still holds. Not kept, the owed
        // unregister is only sent again once alerts are off.
        update { it.copy(pendingUnregister = null) }
        when (platformState) {
            Platform.STOPPING -> {
                startAfterStop = true
                return setPhase(PushPhase.WAITING)
            }
            Platform.STOPPED -> {
                // A teardown owed by this process or one before it (killed, or failed) comes first.
                if (store.load().cleanupPending) {
                    if (!beginStop()) return notSaved()
                    startAfterStop = true
                    return setPhase(PushPhase.WAITING)
                }
                // Kept before Firebase starts, so an opt-out after a relaunch knows to stop it.
                if (!update { it.copy(pushStarted = true) }) return notSaved()
                platformState = Platform.RUNNING
                token = null
                fetch()
            }
            // Running without a token and no fetch outstanding (the last one failed, or the pairing changed).
            Platform.RUNNING -> if (token == null && !fetching) fetch()
        }
        tryRegister()
    }

    /** Ask Firebase for the token, bound to a new [epoch]. */
    private fun fetch() {
        newEpoch()
        val asked = epoch
        fetching = true
        platform.start { result -> loop.post { fetched(asked, result) } }
    }

    /** A fetch answered: dropped unless it belongs to the current lifecycle and alerts are still on. */
    private fun fetched(asked: Long, result: TokenFetch) {
        if (asked != epoch || platformState != Platform.RUNNING) return
        fetching = false
        when (result) {
            is TokenFetch.Fetched -> accept(result.token)
            is TokenFetch.Failed -> {
                if (!effective()) return
                newGeneration()
                token = null
                unavailable(result.reason)
            }
        }
    }

    /** A token from a fetch of the running lifecycle: registered if it is new, or if the last attempt left alerts unavailable. */
    private fun accept(token: FcmToken) {
        if (platformState != Platform.RUNNING || !effective()) return
        if (token == this.token && phase != PushPhase.UNAVAILABLE) return
        this.token = token
        newGeneration()
        tryRegister()
    }

    /** Alerts are off: withdraw the address if one may be held, then stop Firebase if it was started. */
    private fun disengage(enrollment: StoredEnrollment) {
        newGeneration()
        val state = store.load()
        // A teardown begun (under way, failed, or cut short by a kill) followed a withdrawal already
        // sent; pushStarted then only means it has not finished.
        val mayHoldAddress =
            state.registration != null || state.pendingUnregister != null || platformState == Platform.RUNNING ||
                (state.pushStarted && !state.cleanupPending)
        // An owed unregister with a retry already scheduled is left to that retry.
        if (mayHoldAddress && unregisterTimer == null && !withdraw(enrollment)) return notSaved()
        if (!stopPlatform()) return notSaved()
        setPhase(PushPhase.OFF)
    }

    /**
     * `mobile.pushUnregister`, kept as owed when it does not go through. False when the owed
     * unregister could not be saved: no retry is scheduled, and Retry withdraws again.
     */
    private fun withdraw(enrollment: StoredEnrollment): Boolean {
        when (val outcome = registrar.withdraw(enrollment)) {
            Withdrawal.Done -> {
                unregisterAttempts = 0
                // Not kept, the stale record only sends one more unregister.
                update { it.copy(pendingUnregister = null) }
            }
            is Withdrawal.Failed -> {
                if (!update { it.copy(pendingUnregister = enrollment.enrollmentId) }) return false
                if (outcome.retryable && unregisterAttempts < MAX_UNREGISTER_RETRIES) scheduleUnregisterRetry()
            }
        }
        return true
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
                    if (!withdraw(current)) notSaved()
                }
            }
    }

    private fun cancelUnregisterRetry() {
        unregisterRound++
        unregisterTimer?.cancel()
        unregisterTimer = null
    }

    /**
     * Firebase stops if it was started, in this process or before a relaunch, or if a teardown
     * is owed. A start waiting for a teardown is called off: alerts are off again. False when the
     * teardown could not be marked as owed, so it was not begun.
     */
    private fun stopPlatform(): Boolean {
        startAfterStop = false
        when (platformState) {
            Platform.STOPPING -> return true
            Platform.STOPPED -> {
                val state = store.load()
                if (!state.cleanupPending && !state.pushStarted) return true
            }
            Platform.RUNNING -> Unit
        }
        return beginStop()
    }

    /**
     * Asks Firebase to tear down; everything after waits for [stopped]. The teardown is kept as
     * owed, and the store has acknowledged it, before it begins, so a process killed during it
     * finishes it after the relaunch. When the store refuses, nothing is deleted and false is returned.
     */
    private fun beginStop(): Boolean {
        if (!update { it.copy(cleanupPending = true) }) return false
        newEpoch()
        platformState = Platform.STOPPING
        tearingDown = true
        val round = ++stopRound
        platform.stop { done -> loop.post { stopped(round, done) } }
        return true
    }

    /**
     * The teardown finished. Only now may Firebase start again: a start asked for meanwhile goes
     * ahead, or, when the teardown failed, alerts say so and Retry runs it again first.
     */
    private fun stopped(round: Long, done: Boolean) {
        if (round != stopRound || platformState != Platform.STOPPING) return
        platformState = Platform.STOPPED
        tearingDown = false
        // After a failure both stay set: the next start, or the next opt-out, tears down again, in
        // this process or after a relaunch.
        if (done && !update { it.copy(pushStarted = false, cleanupPending = false) }) {
            // Still marked as owed: nothing starts on it (it would only tear down again); Retry clears it.
            startAfterStop = false
            return notSaved()
        }
        if (!startAfterStop) return
        startAfterStop = false
        if (!effective()) return
        if (!done) return unavailable(PushUnavailable.TEARDOWN_FAILED)
        engage()
    }

    /** The pairing is gone (Forget, revocation, expiry): stop Firebase, forget the choice and anything owed. */
    private fun leave() {
        // Each not kept is tried again by the next evaluate: a teardown not begun, a choice not cleared.
        stopPlatform()
        update { it.copy(pendingUnregister = null) }
        setConsent(AlertsConsent.UNASKED)
    }

    /**
     * Keeps [next] as the choice; true once the store acknowledged it. Not kept, it is remembered
     * for the next [evaluate]; meanwhile a choice that ends alerts holds at once, and Turn on does not.
     */
    private fun setConsent(next: AlertsConsent): Boolean {
        val saved = update { it.copy(consent = next) }
        wantedConsent = if (saved) null else next
        if ((saved || next != AlertsConsent.OPTED_IN) && consent != next) {
            consent = next
            onConsent(next)
        }
        return saved
    }

    /**
     * Applies [change] to the last acknowledged state; true when the store acknowledged the result.
     * A change that leaves it as acknowledged writes nothing, unless a save was refused since: the
     * store may then hold anything, so the state is written again whatever it equals.
     */
    private fun update(change: (PushLocalState) -> PushLocalState): Boolean {
        val before = store.load()
        val after = change(before)
        if (after == before && !store.unacknowledged) return true
        return store.save(after)
    }

    /** A step could not be saved, so it was not begun: alerts stay off and Retry tries again. */
    private fun notSaved() = unavailable(PushUnavailable.STATE_NOT_SAVED)

    private fun newGeneration() {
        generation++
        failures = 0
        retryTimer?.cancel()
        retryTimer = null
    }

    /** A new lifecycle: whatever Firebase answers for an earlier one is dropped, and its token forgotten. */
    private fun newEpoch() {
        epoch++
        fetching = false
        token = null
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
                unavailable(PushUnavailable.REGISTRATION_REFUSED)
                onRevoked()
            }
            PushOutcome.Unsupported -> unavailable(PushUnavailable.UNSUPPORTED)
            PushOutcome.Stale -> setPhase(PushPhase.IDLE)
            is PushOutcome.Failed ->
                if (outcome.retryable) scheduleRetry() else unavailable(PushUnavailable.REGISTRATION_REFUSED)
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

    private fun unavailable(reason: PushUnavailable) = setPhase(PushPhase.UNAVAILABLE, reason)

    private fun setPhase(next: PushPhase, reason: PushUnavailable? = null) {
        if (phase == next && unavailable == reason) return
        unavailable = reason
        phase = next
        onPhase(next)
    }

    public companion object {
        /** Scheduled retries of an unregister that did not go through, before waiting for the next foreground. */
        public const val MAX_UNREGISTER_RETRIES: Int = 3
    }
}

/**
 * What the process does about push when it starts (`Application.onCreate`), before any screen or
 * session: possibly woken by an FCM message, with no activity. Firebase is resumed only for alerts
 * that are chosen, allowed by the system, and bound to a credential that can still open a session.
 */
public enum class PushColdStart {
    /** Start Firebase (no token fetch), so a message that woke the process is handled. Never while a teardown is owed. */
    RESUME,

    /**
     * Start nothing. Whatever is owed (a withdrawal, a teardown cut short or failed) waits for the
     * app's next adopt, which finishes a teardown before it starts Firebase or registers.
     */
    STAY,

    /**
     * Push state is left from a pairing that is gone (no credential, unreadable, expired): forget
     * it, tear Firebase down and clear the choice ([PushController.ended]). Nothing starts.
     */
    RETIRE,
    ;

    public companion object {
        /**
         * Decide from the remembered [state], the build, the system's [authorization] and the vault's
         * [usable] enrollment ([CompanionLifecycle.usable]), read only when there is push state to
         * decide about.
         */
        public fun decide(
            state: PushLocalState,
            configured: Boolean,
            authorization: AlertAuthorization,
            usable: () -> StoredEnrollment?,
        ): PushColdStart {
            if (!configured) return STAY
            if (state == PushLocalState()) return STAY
            if (usable() == null) return RETIRE
            // A teardown begun and not confirmed: the next adopt finishes it before anything starts.
            if (state.cleanupPending) return STAY
            if (state.consent != AlertsConsent.OPTED_IN || !state.pushStarted) return STAY
            if (authorization != AlertAuthorization.ALLOWED) return STAY
            return RESUME
        }
    }
}
