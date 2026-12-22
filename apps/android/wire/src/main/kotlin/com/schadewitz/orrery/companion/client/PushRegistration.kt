// The one place that knows the FCM shape of `mobile.pushRegister`'s params (#1848).
//
// `mobile.pushRegister` and `mobile.pushUnregister` are #475's (packages/protocol/src/mobile-push.ts).
// Today their register params are the APNs address `{ token, environment, topic }`. #1848 adds a
// provider kind so one enrollment can hold an APNs or an FCM address; this file ASSUMES the FCM
// form is `{ "provider": "fcm", "token": "<FCM registration token>" }`. When the daemon's schema
// lands with a different shape, change [FcmRegistrationParams.register] (and its test,
// PushRegistrationTest) and nothing else.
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
        /** Far above any token FCM issues (about 160 characters today), and small enough to bound a request. */
        public const val MAX_LENGTH: Int = 4096

        /** A token as FCM writes them (letters, digits, `-`, `_`, `:` and `.`), or null for anything else. */
        public fun of(value: String?): FcmToken? {
            if (value == null || value.length !in 1..MAX_LENGTH) return null
            val allowed = value.all { it in 'A'..'Z' || it in 'a'..'z' || it in '0'..'9' || it == '-' || it == '_' || it == ':' || it == '.' }
            return if (allowed) FcmToken(value) else null
        }
    }
}

/** The params the push methods are called with. See the note at the top of this file. */
internal object FcmRegistrationParams {
    /** The provider kind the FCM address is registered under (assumed: #1848 adds it to #475's operation). */
    const val PROVIDER: String = "fcm"

    /** `mobile.pushRegister`'s params for [token]. */
    fun register(token: FcmToken): JsonValue = Json.obj("provider" to Json.str(PROVIDER), "token" to Json.str(token.value))

    /** `mobile.pushUnregister`'s params: none. The daemon removes whatever address this enrollment holds. */
    fun unregister(): JsonValue = Json.obj()
}
