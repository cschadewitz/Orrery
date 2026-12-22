// The two attention alerts (#475, #1848) as an FCM data-only message reaches the phone, read before
// anything is shown. The counterpart of the iPhone's AttentionAlert.
//
// The daemon's FCM data is `mobilePushFcmData` in packages/protocol/src/mobile-push.ts, checked
// there against `MobilePushFcmDataSchema`: the fixed APNs payload's fields flattened to strings,
// exactly one of
//
//   ATTENTION_WAITING  { locKey, count: ^[1-9][0-9]{0,5}$, badge: ^[1-9][0-9]{0,5}$, threadId, category, h }
//   ATTENTION_FAILED   { locKey, badge: "0", threadId, category, h }
//
// with `threadId` "attention", `category` "ORRERY_ATTENTION" and `h` 22 base64url characters.
// [AttentionAlert.read] accepts exactly those two shapes, as strictly as the daemon's schema: a
// missing, unknown or malformed member, another template, a count on a failure, is dropped and
// shows nothing. Unknown members are refused rather than ignored because RemoteMessage.getData()
// is the sender's data payload alone: firebase-messaging keeps its own entries (`google.*`,
// `gcm.*`, `from`, `message_type`, `collapse_key`) out of that map, so nothing but the daemon's
// members can legitimately be in it.
//
// Nothing read here is ever shown. The notification's words are the app's own fixed text for the
// alert's tier (the count and badge are not shown either: they are the payload's claim, not
// something the phone read), and a tap only opens the app, which reads `mobile.attention` with its
// own credential. The hint selects nothing.
package com.schadewitz.orrery.companion.client

/** The members of the data-only FCM message: `MobilePushFcmDataSchema` (packages/protocol/src/mobile-push.ts). */
public object FcmAlertPayload {
    /** The template: [AttentionAlert.WAITING_KEY] or [AttentionAlert.FAILED_KEY] (`MOBILE_PUSH_LOC_KEY`, `MOBILE_PUSH_FAILED_LOC_KEY`). */
    public const val TEMPLATE: String = "locKey"

    /** `ATTENTION_WAITING`'s one argument, the waiting count. Only on that template; never shown. */
    public const val COUNT: String = "count"

    /** The badge: the count for `ATTENTION_WAITING`, "0" for `ATTENTION_FAILED`. Never shown. */
    public const val BADGE: String = "badge"

    /** Always [THREAD_ID] (`MOBILE_PUSH_THREAD_ID`). */
    public const val THREAD: String = "threadId"

    /** Always [CATEGORY] (`MOBILE_PUSH_CATEGORY`). */
    public const val CATEGORY_KEY: String = "category"

    /** The hint id. */
    public const val HINT: String = "h"

    public const val THREAD_ID: String = "attention"
    public const val CATEGORY: String = "ORRERY_ATTENTION"

    /** Every member of `ATTENTION_WAITING`. */
    public val WAITING_MEMBERS: Set<String> = setOf(TEMPLATE, COUNT, BADGE, THREAD, CATEGORY_KEY, HINT)

    /** Every member of `ATTENTION_FAILED`: no count. */
    public val FAILED_MEMBERS: Set<String> = setOf(TEMPLATE, BADGE, THREAD, CATEGORY_KEY, HINT)
}

/**
 * How loud an alert is, and so its notification channel. The person can tune each channel in the
 * system settings; the app creates both at startup.
 */
public enum class AlertTier(public val channelId: String) {
    /** Something waits on an answer: a gate or a question holds a run. High importance. */
    WAITING("orrery.attention.waiting"),

    /** A run failed and nothing waits. Default importance. */
    FAILED("orrery.attention.failed"),
}

/** An opaque hint id: 22 base64url characters. Never shown, logged, sent or used to choose a read. */
public class PushHint private constructor(public val value: String) {
    override fun equals(other: Any?): Boolean = other is PushHint && other.value == value

    override fun hashCode(): Int = value.hashCode()

    override fun toString(): String = "PushHint(<opaque>)"

    public companion object {
        public fun of(value: String?): PushHint? {
            if (value == null || value.length != 22) return null
            return if (value.all { it in 'A'..'Z' || it in 'a'..'z' || it in '0'..'9' || it == '-' || it == '_' }) PushHint(value) else null
        }
    }
}

/** A data message read against the fixed templates. */
public class AttentionAlert private constructor(public val tier: AlertTier, public val hint: PushHint) {
    override fun equals(other: Any?): Boolean = other is AttentionAlert && other.tier == tier && other.hint == hint

    override fun hashCode(): Int = tier.hashCode() * 31 + hint.hashCode()

    override fun toString(): String = "AttentionAlert($tier)"

    public companion object {
        public const val WAITING_KEY: String = "ATTENTION_WAITING"
        public const val FAILED_KEY: String = "ATTENTION_FAILED"

        /**
         * Read a data message against the two templates. Anything that is not exactly one of them
         * is null; see the note at the top of this file.
         */
        public fun read(data: Map<String, String>?): AttentionAlert? {
            if (data == null) return null
            if (data[FcmAlertPayload.THREAD] != FcmAlertPayload.THREAD_ID) return null
            if (data[FcmAlertPayload.CATEGORY_KEY] != FcmAlertPayload.CATEGORY) return null
            val hint = PushHint.of(data[FcmAlertPayload.HINT]) ?: return null
            val badge = data[FcmAlertPayload.BADGE] ?: return null
            return when (data[FcmAlertPayload.TEMPLATE]) {
                WAITING_KEY ->
                    if (data.keys == FcmAlertPayload.WAITING_MEMBERS && isCount(data[FcmAlertPayload.COUNT]) && isCount(badge)) {
                        AttentionAlert(AlertTier.WAITING, hint)
                    } else {
                        null
                    }
                // No count, and a badge of zero: a failure never announces something waiting.
                FAILED_KEY -> if (data.keys == FcmAlertPayload.FAILED_MEMBERS && badge == "0") AttentionAlert(AlertTier.FAILED, hint) else null
                else -> null
            }
        }

        /** `^[1-9][0-9]{0,5}$`: the daemon's count and waiting badge, one to 999999. */
        internal fun isCount(text: String?): Boolean =
            text != null && text.length in 1..6 && text[0] in '1'..'9' && text.all { it in '0'..'9' }
    }
}

/**
 * What a tapped notification does. Either template opens Attention and causes one authenticated
 * `mobile.attention` read; nothing in the payload chooses what is read or shown. A message that is
 * not a template posts no notification, so there is nothing to tap.
 */
public enum class NotificationTap {
    ATTENTION,
    IGNORE,
    ;

    public companion object {
        public fun route(data: Map<String, String>?): NotificationTap = if (AttentionAlert.read(data) == null) IGNORE else ATTENTION
    }
}

/** Whether the phone shows the app's notifications, as far as the app cares. */
public enum class AlertAuthorization {
    ALLOWED,

    /** Not allowed, and the system can still ask (Android 13 and later, permission not refused). */
    UNDECIDED,

    /** Refused, or switched off for the app; only the system settings turn it on. */
    REFUSED,
}

/**
 * Whether the person chose alerts in the app, kept apart from the system's notification permission
 * (#1848). On Android 12 and earlier notifications are on by default, and on any version they can
 * be on for reasons that are not a choice about Orrery's alerts, so the permission alone never
 * registers a push address. Kept for the app installation; a Forget asks again.
 */
public enum class AlertsConsent {
    /** Not asked yet: nothing registers. */
    UNASKED,

    /** The person chose Turn on alerts. */
    OPTED_IN,

    /** The person chose Not now, or turned alerts off. Turn on is still offered. */
    DECLINED,
}

/**
 * What the app does about alerts once it is paired. Like the iPhone's AlertsStep, but the in-app
 * choice comes first: Android may allow notifications without ever asking.
 */
public enum class AlertsStep {
    /** Explain alerts and offer Turn on and Not now. Shown on every version, whatever the permission. */
    EXPLAIN,

    /** The person chose Not now or turned alerts off: say so, and offer Turn on. */
    OFF,

    /** Chosen, and the system can still ask (Android 13 and later): Turn on shows the system prompt. */
    PERMISSION,

    /** Chosen and allowed: get a token and register it. */
    REGISTER,

    /** Chosen, but notifications are off for the app: only the system settings turn them on. */
    DENIED,
    ;

    public companion object {
        public fun next(consent: AlertsConsent, authorization: AlertAuthorization): AlertsStep =
            when (consent) {
                AlertsConsent.UNASKED -> EXPLAIN
                AlertsConsent.DECLINED -> OFF
                AlertsConsent.OPTED_IN ->
                    when (authorization) {
                        AlertAuthorization.ALLOWED -> REGISTER
                        AlertAuthorization.UNDECIDED -> PERMISSION
                        AlertAuthorization.REFUSED -> DENIED
                    }
            }
    }
}

/**
 * What the alerts panel says (#1848 review). "On" only once the daemon confirmed the address;
 * Pending while Firebase starts, a token is fetched or a register is under way or retried; and
 * Unavailable, with why, when alerts are chosen and allowed but cannot be on.
 */
public sealed interface AlertsDisplay {
    /** Explain alerts and offer Turn on and Not now. */
    public data object Explain : AlertsDisplay

    /** Not now, or turned off: offer Turn on. */
    public data object Off : AlertsDisplay

    /** Chosen; Android 13 and later can still ask. */
    public data object Permission : AlertsDisplay

    /** Chosen, but notifications are off for the app: only the system settings turn them on. */
    public data object Denied : AlertsDisplay

    /** Chosen and allowed; starting, fetching a token, or registering. Not on yet. */
    public data object Pending : AlertsDisplay

    /** The daemon holds this phone's current address. */
    public data object On : AlertsDisplay

    /** Chosen and allowed, but alerts cannot be on. [retry]: offer Retry. */
    public data class Unavailable(val reason: PushUnavailable) : AlertsDisplay {
        val retry: Boolean get() = reason.retryable
    }

    public companion object {
        public fun of(
            configured: Boolean,
            consent: AlertsConsent,
            authorization: AlertAuthorization,
            phase: PushPhase,
            unavailable: PushUnavailable?,
        ): AlertsDisplay {
            if (!configured) return Unavailable(PushUnavailable.NOT_CONFIGURED)
            // A choice or a step the phone could not save holds alerts off whatever was chosen: say so, with Retry.
            if (phase == PushPhase.UNAVAILABLE && unavailable == PushUnavailable.STATE_NOT_SAVED) {
                return Unavailable(PushUnavailable.STATE_NOT_SAVED)
            }
            return when (AlertsStep.next(consent, authorization)) {
                AlertsStep.EXPLAIN -> Explain
                AlertsStep.OFF -> Off
                AlertsStep.PERMISSION -> Permission
                AlertsStep.DENIED -> Denied
                AlertsStep.REGISTER ->
                    when (phase) {
                        PushPhase.REGISTERED -> On
                        PushPhase.UNAVAILABLE -> Unavailable(unavailable ?: PushUnavailable.TOKEN_FAILED)
                        else -> Pending
                    }
            }
        }
    }
}
