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
     * Alerts turned on: let Firebase keep the token current (it refreshes it and reports a new one through
     * the service), and fetch it now. [onToken] runs on a Firebase thread, or [onRefused] instead
     * when the token is not one the daemon takes.
     */
    @Suppress("DEPRECATION")
    fun fetchToken(context: Context, onToken: (FcmToken) -> Unit, onRefused: () -> Unit) {
        if (!start(context)) return
        val messaging = FirebaseMessaging.getInstance()
        messaging.isAutoInitEnabled = true
        messaging.token.addOnSuccessListener { value -> FcmToken.of(value)?.let(onToken) ?: onRefused() }
    }

    /**
     * Alerts turned off, Forget, a revocation or an expiry: stop keeping a token, delete it and
     * this installation's Firebase installation ID at Google. Called only when Firebase was
     * started for alerts, in this process or before a relaunch, so it starts Firebase if needed to
     * reach them. Best effort: a phone offline keeps them until FCM expires them. The next Turn on
     * starts Firebase again and fetches a new token.
     */
    @Suppress("DEPRECATION")
    fun stop(context: Context) {
        if (!start(context)) return
        val messaging = FirebaseMessaging.getInstance()
        messaging.isAutoInitEnabled = false
        messaging.deleteToken().addOnCompleteListener { FirebaseInstallations.getInstance().delete() }
    }
}
