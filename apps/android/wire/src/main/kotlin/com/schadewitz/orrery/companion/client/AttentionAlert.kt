// The two attention alerts (#475, #1848) as an FCM data-only message reaches the phone, read before
// anything is shown. The counterpart of the iPhone's AttentionAlert.
//
// The daemon's templates are `ATTENTION_WAITING` (one or more things wait on an answer; the count is
// its one argument) and `ATTENTION_FAILED` (a run failed and nothing waits; no count), each with
// `h`, a random hint id (packages/protocol/src/mobile-push.ts). FCM data values are strings, so the
// relay sends them flat. This file ASSUMES the data keys in [FcmAlertPayload]; if the relay's
// mapping differs, change that object (and AttentionAlertTest) and nothing else.
//
// Nothing read here is ever shown. The notification's words are the app's own fixed text for the
// alert's tier (the count is not shown either: it is the payload's claim, not something the phone
// read), and a tap only opens the app, which reads `mobile.attention` with its own credential. The
// hint selects nothing. Anything that is not exactly a template (an unknown key, a malformed or
// oversized payload) is dropped and shows nothing.
package com.schadewitz.orrery.companion.client

/** The keys of the data-only FCM message. See the note at the top of this file. */
public object FcmAlertPayload {
    /** The template: [AttentionAlert.WAITING_KEY] or [AttentionAlert.FAILED_KEY] (`MOBILE_PUSH_LOC_KEY`, `MOBILE_PUSH_FAILED_LOC_KEY`). */
    public const val TEMPLATE: String = "loc-key"

    /** `ATTENTION_WAITING`'s one argument, the waiting count, as the daemon writes it. Optional; never shown. */
    public const val COUNT: String = "count"

    /** The hint id. */
    public const val HINT: String = "h"

    /** FCM refuses a data payload larger than this, so a larger one did not come through FCM. */
    public const val MAX_BYTES: Int = 4096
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

        /** The largest count the template carries. */
        public const val MAX_COUNT: Int = 999_999

        /**
         * Read a data message's members. Members the template does not name are ignored (FCM's own
         * keys never reach the data map, and a newer daemon may add some). Anything else wrong is null.
         */
        public fun read(data: Map<String, String>?): AttentionAlert? {
            if (data == null) return null
            var bytes = 0L
            for ((key, value) in data) bytes += key.toByteArray(Charsets.UTF_8).size + value.toByteArray(Charsets.UTF_8).size
            if (bytes > FcmAlertPayload.MAX_BYTES) return null
            val hint = PushHint.of(data[FcmAlertPayload.HINT]) ?: return null
            val countText = data[FcmAlertPayload.COUNT]
            val claimed = countText?.let { count(it) ?: return null }
            return when (data[FcmAlertPayload.TEMPLATE]) {
                // A count, when given, is one or more.
                WAITING_KEY -> if (claimed == null || claimed >= 1) AttentionAlert(AlertTier.WAITING, hint) else null
                // No count, or zero: a failure never announces something waiting.
                FAILED_KEY -> if (claimed == null || claimed == 0) AttentionAlert(AlertTier.FAILED, hint) else null
                else -> null
            }
        }

        /** `^(0|[1-9][0-9]{0,5})$`, as the daemon writes the count. */
        internal fun count(text: String): Int? {
            if (text.length !in 1..6 || !text.all { it in '0'..'9' }) return null
            if (text.length > 1 && text[0] == '0') return null
            return text.toInt()
        }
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

/** What the app does about alerts once it is paired. The counterpart of the iPhone's AlertsStep. */
public enum class AlertsStep {
    /** Show the explanation, whose Allow button asks the system. */
    EXPLAIN,

    /** Get a token and register it. */
    REGISTER,

    /** Say alerts are off, and how to turn them on in the system settings. */
    DENIED,
    ;

    public companion object {
        public fun next(authorization: AlertAuthorization, askedBefore: Boolean): AlertsStep =
            when (authorization) {
                AlertAuthorization.ALLOWED -> REGISTER
                AlertAuthorization.UNDECIDED -> if (askedBefore) DENIED else EXPLAIN
                AlertAuthorization.REFUSED -> DENIED
            }
    }
}
