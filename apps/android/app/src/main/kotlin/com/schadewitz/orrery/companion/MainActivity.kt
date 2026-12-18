// The single activity: a secure window around the Compose shell.
package com.schadewitz.orrery.companion

import android.os.Bundle
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import com.schadewitz.orrery.companion.state.CompanionRepository
import com.schadewitz.orrery.companion.state.FixturePlayback
import com.schadewitz.orrery.companion.state.UnpairedRepository
import com.schadewitz.orrery.companion.wire.FixtureCatalog
import java.io.IOException

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Run titles and decision summaries stay out of screenshots and the recent-apps preview.
        window.setFlags(WindowManager.LayoutParams.FLAG_SECURE, WindowManager.LayoutParams.FLAG_SECURE)
        enableEdgeToEdge()
        val repository = repository()
        setContent { CompanionApp(repository) }
    }

    /**
     * Debug builds package the shared synthetic fixtures as assets and play them; release builds
     * do not, and then there is nothing to show until pairing exists (#472).
     */
    private fun repository(): CompanionRepository =
        try {
            FixturePlayback(
                FixtureCatalog.load(
                    packets = asset("packets.json"),
                    notifications = asset("notifications.json"),
                    local = asset("local.json"),
                    cases = asset("cases.json"),
                    scenarios = asset("scenarios.json"),
                ),
            )
        } catch (_: IOException) {
            UnpairedRepository()
        } catch (_: IllegalArgumentException) {
            UnpairedRepository()
        }

    private fun asset(name: String): ByteArray = assets.open(name).use { it.readBytes() }
}
