// The process: notification channels by tier, and Firebase for a paired phone with push (#1848).
package com.schadewitz.orrery.companion

import android.app.Application
import com.schadewitz.orrery.companion.push.AlertNotifier
import com.schadewitz.orrery.companion.push.PushRuntime

class OrreryApplication : Application() {
    override fun onCreate() {
        super.onCreate()
        // Created at startup, before any alert, so each tier can be tuned in the system settings.
        AlertNotifier.createChannels(this)
        // Starts Firebase only when this build has a config, alerts are chosen and allowed, and the
        // vault holds a usable credential; push state left from a pairing that is gone is retired.
        // Otherwise nothing of Firebase runs in this process.
        PushRuntime.get(this).resume(MainActivity.sharedVault(this))
    }
}
