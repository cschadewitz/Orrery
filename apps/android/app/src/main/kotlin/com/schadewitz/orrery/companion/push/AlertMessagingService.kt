// FCM's way in (#1848): a rotated token goes to the registrar; a data-only message is read against the
// two templates and drawn with the app's own words. Nothing from a message is shown, logged or kept.
package com.schadewitz.orrery.companion.push

import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import com.schadewitz.orrery.companion.client.AttentionAlert
import com.schadewitz.orrery.companion.client.FcmToken

class AlertMessagingService : FirebaseMessagingService() {
    /** A new or rotated token. Registered for the current pairing while alerts are on; otherwise dropped. */
    @Deprecated("Firebase Messaging 25.1 deprecates the token callback; see FirebasePush")
    override fun onNewToken(token: String) {
        val runtime = PushRuntime.get(applicationContext)
        val parsed = FcmToken.of(token) ?: return runtime.tokenRefused()
        runtime.token(parsed)
    }

    override fun onMessageReceived(message: RemoteMessage) {
        // Alerts not turned on, turned off, or stopped by a Forget: a late message shows nothing.
        if (!PushRuntime.get(applicationContext).active) return
        val alert = AttentionAlert.read(message.data) ?: return
        AlertNotifier.show(applicationContext, alert)
    }
}
