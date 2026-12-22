// Nothing reads the credential or starts a pairing until a Forget has actually finished.
package com.schadewitz.orrery.companion.client

import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/** Where the last Forget stands. Only [Idle] lets the app read the vault or start a pairing. */
public sealed interface ForgetState {
    /** No Forget pending, and the last one (if any) cleared the credential and the device key. */
    public data object Idle : ForgetState

    /** A Forget is queued or running. The screen waits; it does not time out into anything else. */
    public data object Forgetting : ForgetState

    /** The last Forget threw: the credential or the key may still be there. The screen offers [ForgetGate.retry]. */
    public class Failed(public val cause: Throwable) : ForgetState {
        override fun toString(): String = "Failed(${cause::class.simpleName})"
    }
}

/**
 * The one decision about Forget: until a Forget's cleanup returns normally, nothing may load the
 * credential being forgotten or start a pairing whose new key the cleanup could delete.
 *
 * [forget] runs the cleanup on [submit] (the app's serial teardown thread, after any session
 * close queued before it). A cleanup that throws leaves [ForgetState.Failed], never [Idle]:
 * [retry] runs the same cleanup again. Work that needs the vault is handed to [whenIdle], which runs
 * it at once when idle or later, on the thread that completed the Forget, once one succeeds. Nothing
 * here blocks the caller; [await] is a bounded wait for a background thread or a test, and its
 * timeout answers [ForgetState.Forgetting], not success.
 */
public class ForgetGate(private val submit: (Runnable) -> Unit) {
    private val lock = Any()

    // All guarded by [lock].
    private var current: ForgetState = ForgetState.Idle
    private var generation = 0L
    private var lastCleanup: (() -> Unit)? = null
    private val waiting = mutableListOf<Waiter>()
    private val observers = mutableListOf<(ForgetState) -> Unit>()

    public val state: ForgetState get() = synchronized(lock) { current }

    /** Forgets with [cleanup]. Until it returns normally, the gate is not [ForgetState.Idle]. */
    public fun forget(cleanup: () -> Unit) {
        val ticket =
            synchronized(lock) {
                lastCleanup = cleanup
                ++generation
            }
        transition(ForgetState.Forgetting)
        run(ticket, cleanup)
    }

    /** Runs the failed Forget again. Does nothing unless the gate is [ForgetState.Failed]. */
    public fun retry() {
        val (ticket, cleanup) =
            synchronized(lock) {
                val cleanup = lastCleanup
                if (current !is ForgetState.Failed || cleanup == null) return
                ++generation to cleanup
            }
        transition(ForgetState.Forgetting)
        run(ticket, cleanup)
    }

    /**
     * Runs [action] once the gate is [ForgetState.Idle]: now, on this thread, if it already is;
     * otherwise on the thread that finishes the successful Forget. [Pending.cancel] drops it.
     */
    public fun whenIdle(action: () -> Unit): Pending {
        val waiter = Waiter(action)
        val now =
            synchronized(lock) {
                if (current == ForgetState.Idle) {
                    true
                } else {
                    waiting += waiter
                    false
                }
            }
        if (now) waiter.fire()
        return waiter
    }

    /** Calls [observer] with the state now and at each change. Remove it with the returned handle. */
    public fun observe(observer: (ForgetState) -> Unit): Pending {
        val now =
            synchronized(lock) {
                observers += observer
                current
            }
        observer(now)
        return object : Pending {
            override fun cancel() {
                synchronized(lock) { observers.remove(observer) }
            }
        }
    }

    /**
     * Waits up to [timeoutMillis] for the gate to leave [ForgetState.Forgetting]. Blocking: never on
     * the main thread. A timeout answers [ForgetState.Forgetting]; a thrown cleanup [ForgetState.Failed].
     */
    public fun await(timeoutMillis: Long): ForgetState {
        val settled = CountDownLatch(1)
        val watch = observe { state -> if (state != ForgetState.Forgetting) settled.countDown() }
        try {
            settled.await(timeoutMillis, TimeUnit.MILLISECONDS)
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
        } finally {
            watch.cancel()
        }
        return state
    }

    private fun run(ticket: Long, cleanup: () -> Unit) {
        submit(
            Runnable {
                val outcome =
                    try {
                        cleanup()
                        ForgetState.Idle
                    } catch (failure: Throwable) {
                        ForgetState.Failed(failure)
                    }
                // A newer Forget (or a retry) decides the state; this one's outcome is stale.
                val ours = synchronized(lock) { ticket == generation }
                if (ours) transition(outcome, ticket)
            },
        )
    }

    /** Sets [next] (unless [ticket] went stale meanwhile), tells observers, and on Idle runs the waiters. */
    private fun transition(next: ForgetState, ticket: Long? = null) {
        val (watchers, ready) =
            synchronized(lock) {
                if (ticket != null && ticket != generation) return
                current = next
                val ready =
                    if (next == ForgetState.Idle) {
                        waiting.toList().also { waiting.clear() }
                    } else {
                        emptyList()
                    }
                observers.toList() to ready
            }
        watchers.forEach { it(next) }
        ready.forEach { it.fire() }
    }

    /** A queued [whenIdle] action or an [observe] registration. */
    public fun interface Pending {
        public fun cancel()
    }

    private inner class Waiter(private val action: () -> Unit) : Pending {
        private var progress = 0 // 0 waiting, 1 fired, 2 cancelled; guarded by [lock]

        fun fire() {
            val go =
                synchronized(lock) {
                    if (progress != 0) {
                        false
                    } else {
                        progress = 1
                        true
                    }
                }
            if (go) action()
        }

        override fun cancel() {
            synchronized(lock) {
                if (progress == 0) progress = 2
                waiting.remove(this)
            }
        }
    }
}
