// Firebase, started by hand (#1848): only in a build given a Firebase config, and only once the
// person has turned alerts on (PushController decides when).
package com.schadewitz.orrery.companion.push

import android.content.Context
import com.google.firebase.FirebaseApp
import com.google.firebase.FirebaseOptions
import com.google.firebase.installations.FirebaseInstallations
import com.google.firebase.messaging.FirebaseMessaging
import com.schadewitz.orrery.companion.BuildConfig
import com.schadewitz.orrery.companion.client.FcmToken
import com.schadewitz.orrery.companion.client.PushUnavailable
import com.schadewitz.orrery.companion.client.TokenFetch

/**
 * The Firebase project's client config, from the build (`ORRERY_FCM_*`, see app/build.gradle.kts).
 * These identify the project to Firebase; they are not credentials and grant nothing on Orrery.
 */
object FcmConfig {
    /** The options, or null when any is missing: push is off in this build. */
    val options: FirebaseOptions? by lazy {
        val fields = listOf(BuildConfig.FCM_PROJECT_ID, BuildConfig.FCM_APP_ID, BuildConfig.FCM_API_KEY, BuildConfig.FCM_SENDER_ID)
        if (fields.any { it.isEmpty() }) {
            null
        } else {
            FirebaseOptions.Builder()
                .setProjectId(BuildConfig.FCM_PROJECT_ID)
                .setApplicationId(BuildConfig.FCM_APP_ID)
                .setApiKey(BuildConfig.FCM_API_KEY)
                .setGcmSenderId(BuildConfig.FCM_SENDER_ID)
                .build()
        }
    }

    val available: Boolean get() = options != null
}

/**
 * The Firebase calls the app makes, all of them. The registration token is what an FCM HTTP v1
 * send addresses (`message.token`), so the app uses [FirebaseMessaging.getToken] and
 * [com.google.firebase.messaging.FirebaseMessagingService.onNewToken], which firebase-messaging
 * 25.1 deprecated in favour of registering by installation ID; they still work, and moving to the
 * installation ID is a change on the relay too.
 */
object FirebasePush {
    /** Starts the default Firebase app if the build has a config. Returns whether it is running. */
    @Synchronized
    fun start(context: Context): Boolean {
        val options = FcmConfig.options ?: return false
        if (FirebaseApp.getApps(context).none { it.name == FirebaseApp.DEFAULT_APP_NAME }) {
            FirebaseApp.initializeApp(context.applicationContext, options)
        }
        return true
    }

    /**
     * Alerts turned on: let Firebase keep the token current (it refreshes it and reports a new one
     * through the service), and fetch it now. [report] gets exactly one answer, on a Firebase or
     * the calling thread: the token, or why there is none (no Google Play services, the fetch
     * failed, or a token the daemon would not take).
     */
    @Suppress("DEPRECATION")
    fun fetchToken(context: Context, report: (TokenFetch) -> Unit) {
        val messaging =
            try {
                if (!start(context)) return report(TokenFetch.Failed(PushUnavailable.NOT_CONFIGURED))
                FirebaseMessaging.getInstance().also { it.isAutoInitEnabled = true }
            } catch (error: RuntimeException) {
                return report(TokenFetch.Failed(reasonFor(error)))
            }
        messaging.token.addOnCompleteListener { task ->
            val answer =
                if (task.isSuccessful) {
                    FcmToken.of(task.result)?.let { TokenFetch.Fetched(it) } ?: TokenFetch.Failed(PushUnavailable.TOKEN_FAILED)
                } else {
                    TokenFetch.Failed(reasonFor(task.exception))
                }
            report(answer)
        }
    }

    /**
     * Why a fetch failed. Firebase reports a phone without Google Play services (or with one too
     * old to serve it) as `MISSING_INSTANCEID_SERVICE`; anything else is a failed fetch, which
     * Retry or the next foreground tries again.
     */
    private fun reasonFor(error: Throwable?): PushUnavailable {
        val text = generateSequence(error) { it.cause }.mapNotNull { it.message }.joinToString(" ")
        return if ("MISSING_INSTANCEID_SERVICE" in text) PushUnavailable.NO_PLAY_SERVICES else PushUnavailable.TOKEN_FAILED
    }

    /**
     * Alerts turned off, Forget, a revocation or an expiry: stop keeping a token, delete it and
     * this installation's Firebase installation ID at Google. Called only when Firebase was
     * started for alerts, in this process or before a relaunch, so it starts Firebase if needed to
     * reach them. [done] gets one answer once both deletions finished: whether both succeeded.
     * The controller starts nothing until then, so a deletion never lands on a token fetched
     * after it. A phone offline fails here; the next start (or opt-out) tears down again.
     */
    @Suppress("DEPRECATION")
    fun stop(context: Context, done: (Boolean) -> Unit) {
        val messaging =
            try {
                if (!start(context)) return done(true)
                FirebaseMessaging.getInstance().also { it.isAutoInitEnabled = false }
            } catch (_: RuntimeException) {
                return done(false)
            }
        messaging.deleteToken()
            .continueWithTask<Boolean> { deleted ->
                FirebaseInstallations.getInstance().delete().continueWith<Boolean> { installation ->
                    deleted.isSuccessful && installation.isSuccessful
                }
            }.addOnCompleteListener { task -> done(task.isSuccessful && task.result == true) }
    }
}
