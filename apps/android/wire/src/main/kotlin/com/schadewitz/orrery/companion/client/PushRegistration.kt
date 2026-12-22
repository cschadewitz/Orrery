// The one place that knows the FCM shape of `mobile.pushRegister`'s params (#1848).
//
// `mobile.pushRegister` and `mobile.pushUnregister` are #475's, extended by #1848, and defined in
// packages/protocol/src/mobile-push.ts:
//
//   MobilePushFcmRegisterParamsSchema  { provider: "fcm", token: FCM_REGISTRATION_TOKEN, topic: AndroidApplicationId }, strict
//   MobilePushUnregisterParamsSchema   {}, strict
//
// [FcmToken] and [AndroidApplicationId] check the same patterns here, so a value the daemon would
// refuse is refused on the phone and reported, rather than sent and refused again on every retry.
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.JsonValue
import java.security.MessageDigest

/**
 * An FCM registration token, as Firebase Messaging hands it over: opaque text the phone passes on
 * and never reads. It addresses this app installation and grants nothing. Never logged or shown.
 */
public class FcmToken private constructor(public val value: String) {
    /** SHA-256 of the token, hex: what the phone remembers to notice a changed token without keeping it. */
    public val digest: String
        get() = MessageDigest.getInstance("SHA-256").digest(value.toByteArray(Charsets.UTF_8)).joinToString("") { "%02x".format(it) }

    override fun equals(other: Any?): Boolean = other is FcmToken && other.value == value

    override fun hashCode(): Int = value.hashCode()

    /** Never the token. */
    override fun toString(): String = "FcmToken(<redacted>)"

    public companion object {
        /** `FCM_REGISTRATION_TOKEN`'s bounds. */
        public const val MIN_LENGTH: Int = 100
        public const val MAX_LENGTH: Int = 1024

        /**
         * A token the daemon takes (`FCM_REGISTRATION_TOKEN`, `^[A-Za-z0-9_:-]{100,1024}$`: base64url
         * and `:`), or null for anything else.
         */
        public fun of(value: String?): FcmToken? {
            if (value == null || value.length !in MIN_LENGTH..MAX_LENGTH) return null
            val allowed = value.all { it in 'A'..'Z' || it in 'a'..'z' || it in '0'..'9' || it == '-' || it == '_' || it == ':' }
            return if (allowed) FcmToken(value) else null
        }
    }
}

/**
 * The app's Android application id, sent as the FCM address's `topic`: the id of the installed
 * package (`BuildConfig.APPLICATION_ID`, a debug build's suffix included), which is the app FCM
 * delivers to. The daemon's `AndroidApplicationId`: dotted Java identifiers, two segments or more,
 * at most 255 characters.
 */
public class AndroidApplicationId private constructor(public val value: String) {
    override fun equals(other: Any?): Boolean = other is AndroidApplicationId && other.value == value

    override fun hashCode(): Int = value.hashCode()

    override fun toString(): String = "AndroidApplicationId($value)"

    public companion object {
        public const val MAX_LENGTH: Int = 255

        /** `^[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z][A-Za-z0-9_]*)+$`, at most [MAX_LENGTH]; or null. */
        public fun of(value: String?): AndroidApplicationId? {
            if (value == null || value.length > MAX_LENGTH) return null
            val segments = value.split('.')
            if (segments.size < 2) return null
            val valid =
                segments.all { segment ->
                    segment.isNotEmpty() && (segment[0] in 'A'..'Z' || segment[0] in 'a'..'z') &&
                        segment.all { it in 'A'..'Z' || it in 'a'..'z' || it in '0'..'9' || it == '_' }
                }
            return if (valid) AndroidApplicationId(value) else null
        }
    }
}

/** The params the push methods are called with. See the note at the top of this file. */
internal object FcmRegistrationParams {
    /** The provider kind the FCM address is registered under (`MobilePushProviderSchema`). */
    const val PROVIDER: String = "fcm"

    /** `mobile.pushRegister`'s params for [token], addressed to the app [topic]. */
    fun register(token: FcmToken, topic: AndroidApplicationId): JsonValue =
        Json.obj("provider" to Json.str(PROVIDER), "token" to Json.str(token.value), "topic" to Json.str(topic.value))

    /** `mobile.pushUnregister`'s params: none. The daemon removes whatever address this enrollment holds. */
    fun unregister(): JsonValue = Json.obj()
}
