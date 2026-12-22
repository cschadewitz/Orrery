// Who may write the credential and who owns the screen, and closing a session in order.
package com.schadewitz.orrery.companion.client

import java.util.concurrent.ExecutionException
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.Future
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException
import java.util.concurrent.atomic.AtomicLong

/**
 * The app's one [CredentialVault], with writes that can be taken back. Each live session saves its
 * renewed credential through a [Writer] of its own. [clear] (Forget, a revocation, an expiry) and
 * [Writer.revoke] take the same lock a save holds, so a save either lands before them, and is then
 * cleared, or is refused with [VaultFailure.REVOKED]: never a save after a Forget.
 *
 * Saving through the vault itself is pairing's: the pairing flow decides for itself whether it was
 * cancelled, under its own lock, before it calls [save].
 */
public class GuardedVault(private val inner: CredentialVault) : CredentialVault {
    private val lock = Any()

    /** Moves on at each [clear]: a writer minted before it saves nothing. Guarded by [lock]. */
    private var epoch = 0L

    override fun load(): StoredEnrollment? = inner.load()

    override fun save(enrollment: StoredEnrollment) {
        synchronized(lock) { inner.save(enrollment) }
    }

    /**
     * Forgets the credential and refuses every writer handed out so far. Waits for a save in
     * progress. The writers are refused even when the clear itself throws ([CredentialVault.clear]).
     */
    override fun clear() {
        synchronized(lock) {
            epoch++
            inner.clear()
        }
    }

    /** A writer for a session that starts now. */
    public fun writer(): Writer = synchronized(lock) { Writer(epoch) }

    /** One session's way to save. Refused once revoked, or once the vault was cleared after it was made. */
    public inner class Writer internal constructor(private val minted: Long) : CredentialVault {
        private var revoked = false

        /** No save after this returns. A save in progress finishes first. */
        public fun revoke() {
            synchronized(lock) { revoked = true }
        }

        override fun load(): StoredEnrollment? = inner.load()

        override fun save(enrollment: StoredEnrollment) {
            synchronized(lock) {
                if (revoked || minted != epoch) throw VaultException(VaultFailure.REVOKED)
                inner.save(enrollment)
            }
        }

        /** A session never clears the credential itself; the app shell does, through the vault. */
        override fun clear(): Unit = this@GuardedVault.clear()
    }
}

/**
 * Which screen owns the window. Each new screen [claim]s a token; a callback from a screen's
 * session or pairing carries the token it was made with and does nothing once another screen has
 * claimed the window ([guard]). Check on the thread that changes screens, as the callback runs.
 */
public class ScreenOwnership {
    private val current = AtomicLong()

    public fun claim(): Long = current.incrementAndGet()

    public fun owns(token: Long): Boolean = current.get() == token

    /** [action], run only while [token] still owns the window when it is called. */
    public fun <T> guard(token: Long, action: (T) -> Unit): (T) -> Unit = { value -> if (owns(token)) action(value) }
}

/**
 * A live session's driver, the loop it runs on and the writer its renewals save through, closed in
 * one order by [close]: stop the driver (the watch socket closes at once), let the loop run what
 * was posted and end within the time, then revoke the writer. After [close] returns, nothing this
 * session started can save a credential or call back.
 */
public class LiveSession(
    public val driver: SessionDriver,
    private val loop: ThreadLoop,
    private val writer: GuardedVault.Writer,
) {
    /** Blocking, for up to [timeoutMillis] and a save in progress: call it off the main thread. Returns whether the loop ended in time. */
    public fun close(timeoutMillis: Long): Boolean {
        driver.stop()
        val ended = loop.close(timeoutMillis)
        writer.revoke()
        return ended
    }
}

/** Work run one piece at a time, in order, on one daemon thread: closing sessions and forgetting credentials. */
public class SerialWork(name: String) {
    private val executor: ExecutorService = Executors.newSingleThreadExecutor { runnable -> Thread(runnable, name).apply { isDaemon = true } }

    public fun submit(work: () -> Unit): Future<*> = executor.submit(work)

    /** Waits up to [timeoutMillis] for everything submitted so far. Returns whether it all ran. */
    public fun awaitIdle(timeoutMillis: Long): Boolean = await(executor.submit {}, timeoutMillis)

    public companion object {
        /** Waits up to [timeoutMillis] for [work]. Returns whether it ran (a failure counts as run). */
        public fun await(work: Future<*>?, timeoutMillis: Long): Boolean {
            if (work == null) return true
            return try {
                work.get(timeoutMillis, TimeUnit.MILLISECONDS)
                true
            } catch (_: TimeoutException) {
                false
            } catch (_: ExecutionException) {
                true
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
                false
            }
        }
    }
}
