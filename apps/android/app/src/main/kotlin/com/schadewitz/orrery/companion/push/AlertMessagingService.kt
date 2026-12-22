// FCM's way in (#1848): a rotated token asks the controller to fetch the token again; a data-only message is read against the
// two templates and drawn with the app's own words. Nothing from a message is shown, logged or kept.
package com.schadewitz.orrery.companion.push

import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import com.schadewitz.orrery.companion.client.AttentionAlert

class AlertMessagingService : FirebaseMessagingService() {
    /**
     * The token may have changed. The value is not used: this callback is not bound to the alerts
     * lifecycle it was raised in and may arrive late, so the controller, only while alerts are on,
     * fetches the current token again under its own lifecycle and registers that.
     */
    @Deprecated("Firebase Messaging 25.1 deprecates the token callback; see FirebasePush")
    override fun onNewToken(token: String) {
        PushRuntime.get(applicationContext).tokenChanged()
    }

    override fun onMessageReceived(message: RemoteMessage) {
        // Alerts not turned on, turned off, or stopped by a Forget: a late message shows nothing.
        if (!PushRuntime.get(applicationContext).active) return
        val alert = AttentionAlert.read(message.data) ?: return
        AlertNotifier.show(applicationContext, alert)
    }
}
