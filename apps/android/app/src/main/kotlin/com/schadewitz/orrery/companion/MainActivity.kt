// The single activity: a secure window around the Compose shell.
package com.schadewitz.orrery.companion

import android.os.Bundle
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import com.schadewitz.orrery.companion.wire.PacketDecoder
import java.io.IOException

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Run titles and decision summaries stay out of screenshots and the recent-apps preview.
        window.setFlags(WindowManager.LayoutParams.FLAG_SECURE, WindowManager.LayoutParams.FLAG_SECURE)
        enableEdgeToEdge()
        val preview = syntheticPreview()
        setContent { CompanionApp(preview) }
    }

    /**
     * Debug builds package the shared synthetic fixtures as an asset; release builds do not, and
     * then there is nothing to show until pairing exists (#472).
     */
    private fun syntheticPreview(): PreviewModel? =
        try {
            assets.open("packets.json").use { previewModel(PacketDecoder.decodeBundle(it.readBytes())) }
        } catch (_: IOException) {
            null
        }
}
