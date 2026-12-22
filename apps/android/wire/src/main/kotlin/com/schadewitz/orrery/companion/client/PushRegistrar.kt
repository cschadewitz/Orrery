// Gives the daemon this phone's push address (#475, #1848): `mobile.pushRegister` with the device
// credential, and `mobile.pushUnregister {}` when the phone forgets its pairing. The counterpart of
// the iPhone's PushRegistrar (apps/ios/OrreryKit/Sources/OrreryPush). An address grants nothing on
// the daemon; it only lets alerts reach this enrollment. Turning alerts off withdraws the address
// (`mobile.pushUnregister {}`) without retiring the enrollment, so they can be turned on again.
//
// What was last registered is kept on the phone as a digest of the token, never the token, so an
// unchanged address is not sent again within [PushRegistrar.REFRESH_MILLIS] and a changed one is.
//
// Unregistering or forgetting retires the enrollment, and retiring is final: no register for it is
// sent afterwards, and an answer that arrives for it is reported as Stale and kept nowhere.
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.JsonValue
import com.schadewitz.orrery.companion.wire.StrictJson
import com.schadewitz.orrery.companion.wire.WireRejected
import java.util.UUID

/** The last registration the daemon confirmed. Holds no secret: ids, a token digest and a time. */
public data class PushRegistration(
    val enrollmentId: String,
    val credentialId: String,
    /** [FcmToken.digest]. */
    val tokenDigest: String,
    val provider: String,
    /** Wall milliseconds since 1970. */
    val registeredAtMillis: Long,
)

/**
 * What the phone remembers about push: the last registration, the person's choice about alerts,
 * an unregister still owed to the daemon, and whether Firebase was started for push.
 */
public data class PushLocalState(
    val registration: PushRegistration? = null,
    /** The person's choice in the app, apart from the system's permission. */
    val consent: AlertsConsent = AlertsConsent.UNASKED,
    /**
     * The enrollment id whose address alerts were turned off for but whose unregister was not
     * confirmed: tried again on the next foreground, so the daemon does not keep the address.
     */
    val pendingUnregister: String? = null,
    /** Firebase was started and handed a token: an opt-out stops it, even after a relaunch. */
    val pushStarted: Boolean = false,
    /**
     * A Firebase teardown (token and installation deletion) was begun and has not been confirmed:
     * written before the deletion starts, cleared only once it succeeded. While set, nothing starts
     * Firebase, fetches a token or registers, in this process or after a relaunch, until a teardown
     * has finished; a cold start does not resume.
     */
    val cleanupPending: Boolean = false,
) {
    /** JSON, read back with the strict reader. */
    public fun encode(): ByteArray {
        val members =
            linkedMapOf<String, JsonValue>(
                "v" to JsonValue.Num(VERSION),
                "consent" to Json.str(consent.name),
                "pushStarted" to JsonValue.Bool(pushStarted),
                "cleanupPending" to JsonValue.Bool(cleanupPending),
            )
        pendingUnregister?.let { members["pendingUnregister"] = Json.str(it) }
        registration?.let {
            members["registration"] =
                Json.obj(
                    "enrollmentId" to Json.str(it.enrollmentId),
                    "credentialId" to Json.str(it.credentialId),
                    "tokenDigest" to Json.str(it.tokenDigest),
                    "provider" to Json.str(it.provider),
                    "registeredAtMillis" to JsonValue.Num(it.registeredAtMillis.toString()),
                )
        }
        return Json.bytes(JsonValue.Obj(members))
    }

    public companion object {
        private const val VERSION = "3"

        /**
         * What [encode] wrote; anything else reads as nothing remembered and nothing chosen. A
         * version 1 record (before the choice was kept) keeps only its registration, so an address
         * registered without a choice is unregistered at the next start rather than kept. A version
         * 2 record (before a teardown was kept) cannot say whether one was cut short, so a started
         * Firebase reads as owing one: the next adopt tears down before it starts again, which
         * costs a fresh token and a register at most, rather than resuming on a token that a
         * deletion may still remove.
         */
        public fun decode(bytes: ByteArray?): PushLocalState {
            if (bytes == null) return PushLocalState()
            val root =
                try {
                    StrictJson.parse(bytes)
                } catch (_: WireRejected) {
                    return PushLocalState()
                }
            val version = (Json.member(root, "v") as? JsonValue.Num)?.token
            if (version != VERSION && version != "2" && version != "1") return PushLocalState()
            val saved = Json.member(root, "registration")
            fun text(name: String): String? = Json.string(Json.member(saved, name))?.takeIf { it.isNotEmpty() }
            val at = (Json.member(saved, "registeredAtMillis") as? JsonValue.Num)?.token?.toLongOrNull()
            val enrollmentId = text("enrollmentId")
            val credentialId = text("credentialId")
            val digest = text("tokenDigest")
            val provider = text("provider")
            val registration =
                if (enrollmentId != null && credentialId != null && digest != null && provider != null && at != null) {
                    PushRegistration(enrollmentId, credentialId, digest, provider, at)
                } else {
                    null
                }
            if (version == "1") return PushLocalState(registration, pushStarted = registration != null)
            val consentName = Json.string(Json.member(root, "consent"))
            val consent = AlertsConsent.entries.firstOrNull { it.name == consentName } ?: AlertsConsent.UNASKED
            val pending = Json.string(Json.member(root, "pendingUnregister"))?.takeIf { it.isNotEmpty() }
            val started = Json.bool(Json.member(root, "pushStarted")) ?: false
            val cleanup = if (version == "2") started else Json.bool(Json.member(root, "cleanupPending")) ?: false
            return PushLocalState(registration, consent, pending, started, cleanup)
        }
    }
}

/** Where [PushLocalState] is kept. On a phone, the app's private preferences. */
public interface PushStateStore {
    public fun load(): PushLocalState

    /**
     * Keeps [state] and returns only once it is durable: true when it was written, so it survives
     * the process being killed now; false when it was not (what [load] returns afterwards is then
     * unspecified). May block on storage, so it is called only on the push loop, never the main
     * thread. The controller begins no step that relies on what it saved (a teardown, a start, a
     * change of choice) until this has returned true. The push loop never reads back after a
     * refusal: it goes by [AcknowledgedPushStateStore], the last state acknowledged here.
     */
    public fun save(state: PushLocalState): Boolean
}

/** In memory: tests and previews. */
public class InMemoryPushStateStore(private var state: PushLocalState = PushLocalState()) : PushStateStore {
    @Synchronized override fun load(): PushLocalState = state

    @Synchronized override fun save(state: PushLocalState): Boolean {
        this.state = state
        return true
    }
}

/**
 * What the push loop knows the store holds: the last state [PushStateStore.save] acknowledged
 * (#1848 review). A refused save leaves [PushStateStore.load] unspecified, and Android's
 * SharedPreferences changes its memory before the disk write that then fails, so reading back
 * after a refusal could see a state that never reached the disk. This view never does: [load]
 * answers the last acknowledged state, and a refused save leaves it as it was and marks the view
 * [unacknowledged] until a save goes through, so the next change is written even when it equals
 * what was acknowledged.
 *
 * A fresh process trusts the disk: the view starts from the inner store's [PushStateStore.load],
 * which then holds only what an earlier process got acknowledged (or less).
 *
 * The registrar and the controller share one view, so neither reads back a write the other had refused.
 */
internal class AcknowledgedPushStateStore(private val inner: PushStateStore) : PushStateStore {
    private var acknowledged: PushLocalState = inner.load()

    /** A save was refused since the last acknowledged one: what the store holds is not known. */
    @get:Synchronized var unacknowledged: Boolean = false
        private set

    @Synchronized override fun load(): PushLocalState = acknowledged

    @Synchronized override fun save(state: PushLocalState): Boolean {
        if (!inner.save(state)) {
            unacknowledged = true
            return false
        }
        acknowledged = state
        unacknowledged = false
        return true
    }

    companion object {
        fun of(store: PushStateStore): AcknowledgedPushStateStore = store as? AcknowledgedPushStateStore ?: AcknowledgedPushStateStore(store)
    }
}

/** What one unregister gave. */
public sealed interface Withdrawal {
    /** The daemon holds no address for the enrollment any more. */
    public data object Done : Withdrawal

    /** Not confirmed. [retryable]: a later attempt may succeed (offline, 5xx, rate limited). */
    public data class Failed(val retryable: Boolean) : Withdrawal
}

/** What one register gave. */
public sealed interface PushOutcome {
    public data object Registered : PushOutcome

    /** The same address was registered for this credential within the refresh interval: nothing was sent. */
    public data object Unchanged : PushOutcome

    /** The credential is gone: the session pairs again. */
    public data object Revoked : PushOutcome

    /** This daemon does not take push addresses (an older daemon, the flag is off, or no FCM provider). */
    public data object Unsupported : PushOutcome

    /** Not registered this time. [retryable]: a later attempt may succeed (offline, 5xx, rate limited). */
    public data class Failed(val retryable: Boolean) : PushOutcome

    /** The enrollment was retired (unregistered or forgotten) before or while this ran. Nothing was kept. */
    public data object Stale : PushOutcome
}

/**
 * Registers and unregisters the push address of one enrollment at a time. Blocking: the
 * [PushController] calls it on its own loop, one call at a time, so an unregister always follows
 * any register sent before it.
 */
public class PushRegistrar(
    private val http: HttpExchange,
    store: PushStateStore,
    /** The installed app's id, the address's `topic`. */
    private val applicationId: AndroidApplicationId,
    private val clock: TransportClock = TransportClock.SYSTEM,
    private val makeId: () -> String = { UUID.randomUUID().toString() },
) {
    /**
     * The store as acknowledged: the [PushController] driving this registrar reads and writes
     * through it too, so neither reads back a write the store refused.
     */
    internal val store: AcknowledgedPushStateStore = AcknowledgedPushStateStore.of(store)

    /** One enrollment on one daemon. */
    private data class Key(val origin: String, val workspaceId: String, val enrollmentId: String) {
        constructor(enrollment: StoredEnrollment) : this(enrollment.origin, enrollment.workspaceId, enrollment.enrollmentId)
    }

    /** Enrollments unregistered or forgotten here. Never registered again. */
    private val retired = mutableSetOf<Key>()

    /** Register [token] for [enrollment], unless exactly that was registered recently. */
    public fun register(token: FcmToken, enrollment: StoredEnrollment): PushOutcome {
        val key = Key(enrollment)
        if (isRetired(key)) return PushOutcome.Stale
        val origin = PinnedOrigin.parse(enrollment.origin) ?: return PushOutcome.Failed(retryable = false)
        val now = clock.wallMillis()
        val registration =
            PushRegistration(enrollment.enrollmentId, enrollment.credentialId, token.digest, FcmRegistrationParams.PROVIDER, now)
        val last = store.load().registration
        if (last != null && last.copy(registeredAtMillis = now) == registration && now >= last.registeredAtMillis &&
            now - last.registeredAtMillis < REFRESH_MILLIS
        ) {
            return PushOutcome.Unchanged
        }
        val answer = RpcClient(origin, http, makeId).call(REGISTER_METHOD, FcmRegistrationParams.register(token, applicationId), enrollment.token)
        // Retired while on the wire: the unregister that follows removes the address.
        if (isRetired(key)) return PushOutcome.Stale
        return when (answer) {
            is RpcResult.Ok -> {
                if (Json.bool(Json.member(answer.result, "registered")) != true) return PushOutcome.Failed(retryable = false)
                // Not kept, the record only means the next refresh sends the register again.
                store.save(store.load().copy(registration = registration))
                PushOutcome.Registered
            }
            is RpcResult.Failed -> outcome(answer.failure)
        }
    }

    /**
     * Forget: remove [enrollment]'s address while its credential still works, and retire it: no
     * register is sent for it afterwards. Best effort: the local record is cleared whatever the
     * daemon answers. Returns whether the daemon confirmed the address is gone.
     */
    public fun unregister(enrollment: StoredEnrollment): Boolean {
        retire(Key(enrollment))
        return send(enrollment) == Withdrawal.Done
    }

    /**
     * Alerts were turned off: remove [enrollment]'s address and its record, without retiring the
     * enrollment, so turning alerts on again registers as usual. Idempotent: the daemon removes
     * whatever address the enrollment holds, and an address already gone answers the same.
     */
    public fun withdraw(enrollment: StoredEnrollment): Withdrawal {
        val outcome = send(enrollment)
        if (outcome == Withdrawal.Done) clearRecord(Key(enrollment))
        return outcome
    }

    /** `mobile.pushUnregister {}` with [enrollment]'s credential. */
    private fun send(enrollment: StoredEnrollment): Withdrawal {
        val origin = PinnedOrigin.parse(enrollment.origin) ?: return Withdrawal.Failed(retryable = false)
        return when (val answer = RpcClient(origin, http, makeId).call(UNREGISTER_METHOD, FcmRegistrationParams.unregister(), enrollment.token)) {
            is RpcResult.Ok ->
                if (Json.bool(Json.member(answer.result, "unregistered")) != null) Withdrawal.Done else Withdrawal.Failed(retryable = false)
            // The credential is gone (the daemon dropped the address with it), or this daemon keeps
            // no address: either way nothing is left to remove.
            is RpcResult.Failed ->
                when (outcome(answer.failure)) {
                    PushOutcome.Revoked, PushOutcome.Unsupported -> Withdrawal.Done
                    is PushOutcome.Failed -> Withdrawal.Failed(answer.failure.readFailure.retryable)
                    else -> Withdrawal.Failed(retryable = true)
                }
        }
    }

    /**
     * Forget the last registration without calling anything: the enrollment was revoked or has
     * expired, and the daemon deleted its address itself. Given the enrollment, it is retired too.
     */
    public fun forget(enrollment: StoredEnrollment?) {
        if (enrollment != null) retire(Key(enrollment)) else clearRecord(null)
    }

    /** Whether [enrollment] was unregistered or forgotten here. */
    public fun isRetired(enrollment: StoredEnrollment): Boolean = isRetired(Key(enrollment))

    @Synchronized private fun isRetired(key: Key): Boolean = key in retired

    private fun retire(key: Key) {
        synchronized(this) { retired += key }
        clearRecord(key)
    }

    /** Clear the remembered registration: any, or only [key]'s, so a late retirement keeps a newer pairing's record. */
    private fun clearRecord(key: Key?) {
        val state = store.load()
        val last = state.registration ?: return
        if (key != null && last.enrollmentId != key.enrollmentId) return
        // Not kept, the record left behind only costs one more unregister when alerts are off.
        store.save(state.copy(registration = null))
    }

    public companion object {
        public const val REGISTER_METHOD: String = "mobile.pushRegister"
        public const val UNREGISTER_METHOD: String = "mobile.pushUnregister"

        /** An unchanged registration is repeated after this long, so an address the daemon dropped comes back. */
        public const val REFRESH_MILLIS: Long = 24L * 60 * 60 * 1000

        internal fun outcome(failure: TransportFailure): PushOutcome {
            if (failure.isCredentialInvalid) return PushOutcome.Revoked
            if (failure is TransportFailure.Server &&
                (
                    failure.code == DaemonErrorCode.PROTOCOL_METHOD || failure.code == DaemonErrorCode.AUTH_FORBIDDEN ||
                        // The params were refused: a daemon without the FCM provider kind.
                        failure.code == DaemonErrorCode.PROTOCOL_MESSAGE ||
                        (failure.code == DaemonErrorCode.MOBILE_UNAVAILABLE && !failure.retryable)
                    )
            ) {
                return PushOutcome.Unsupported
            }
            return PushOutcome.Failed(failure.readFailure.retryable)
        }
    }
}
