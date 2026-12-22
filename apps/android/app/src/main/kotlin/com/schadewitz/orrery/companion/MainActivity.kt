// The single activity: a secure window around Pairing, the live companion, or the synthetic preview.
package com.schadewitz.orrery.companion

import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Scaffold
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import com.schadewitz.orrery.companion.client.CompanionLifecycle
import com.schadewitz.orrery.companion.client.CompanionPhase
import com.schadewitz.orrery.companion.client.CredentialRenewer
import com.schadewitz.orrery.companion.client.DeviceDescription
import com.schadewitz.orrery.companion.client.PairingReason
import com.schadewitz.orrery.companion.client.PinnedOrigin
import com.schadewitz.orrery.companion.client.SessionDriver
import com.schadewitz.orrery.companion.client.SessionTerminal
import com.schadewitz.orrery.companion.client.StoredEnrollment
import com.schadewitz.orrery.companion.client.ThreadLoop
import com.schadewitz.orrery.companion.client.TransportClock
import com.schadewitz.orrery.companion.client.UrlConnectionExchange
import com.schadewitz.orrery.companion.client.WebSocketConnector
import com.schadewitz.orrery.companion.platform.KeystoreCredentialVault
import com.schadewitz.orrery.companion.platform.KeystoreDeviceKeys
import com.schadewitz.orrery.companion.state.FixturePlayback
import com.schadewitz.orrery.companion.state.LiveRepository
import com.schadewitz.orrery.companion.state.PairingModel
import com.schadewitz.orrery.companion.ui.CompanionTheme
import com.schadewitz.orrery.companion.ui.PairingScreen
import com.schadewitz.orrery.companion.wire.FixtureCatalog
import java.io.IOException
import javax.net.ssl.HttpsURLConnection
import javax.net.ssl.SSLSocketFactory

/** What the window shows. */
private sealed interface AppScreen {
    class Pairing(val model: PairingModel) : AppScreen

    class Live(val repository: LiveRepository, val driver: SessionDriver, val loop: ThreadLoop) : AppScreen

    class Preview(val playback: FixturePlayback) : AppScreen
}

class MainActivity : ComponentActivity() {
    private val keys = KeystoreDeviceKeys()
    private val http = UrlConnectionExchange()
    private lateinit var vault: KeystoreCredentialVault
    private lateinit var lifecycleOfPairing: CompanionLifecycle

    private var screen by mutableStateOf<AppScreen?>(null)

    /** Debug builds package the shared synthetic fixtures; release builds carry none. */
    private val fixtures: FixtureCatalog? by lazy {
        try {
            FixtureCatalog.load(
                packets = asset("packets.json"),
                notifications = asset("notifications.json"),
                local = asset("local.json"),
                cases = asset("cases.json"),
                scenarios = asset("scenarios.json"),
            )
        } catch (_: IOException) {
            null
        } catch (_: IllegalArgumentException) {
            null
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Run titles and decision summaries stay out of screenshots and the recent-apps preview.
        window.setFlags(WindowManager.LayoutParams.FLAG_SECURE, WindowManager.LayoutParams.FLAG_SECURE)
        enableEdgeToEdge()
        vault = KeystoreCredentialVault(applicationContext)
        lifecycleOfPairing = CompanionLifecycle(vault, keys)
        // Reads the vault (a small file and a Keystore key) once, before the first frame.
        screen =
            when (val phase = lifecycleOfPairing.phase(System.currentTimeMillis())) {
                is CompanionPhase.Paired -> live(phase.enrollment)
                is CompanionPhase.NeedsPairing -> pairing(phase.reason)
            }
        setContent { Root() }
    }

    override fun onStart() {
        super.onStart()
        (screen as? AppScreen.Live)?.driver?.foreground()
    }

    override fun onStop() {
        (screen as? AppScreen.Live)?.driver?.background()
        super.onStop()
    }

    override fun onDestroy() {
        leave(screen)
        super.onDestroy()
    }

    @Composable
    private fun Root() {
        when (val current = screen) {
            is AppScreen.Pairing -> {
                val ui by current.model.ui.collectAsState()
                CompanionTheme {
                    Scaffold { padding ->
                        Box(modifier = Modifier.fillMaxSize().padding(padding)) {
                            PairingScreen(
                                ui,
                                onSubmit = current.model::submit,
                                onCancel = current.model::cancel,
                                onPreview = fixtures?.let { catalog -> { show(AppScreen.Preview(FixturePlayback(catalog))) } },
                            )
                        }
                    }
                }
            }
            is AppScreen.Live -> CompanionApp(current.repository, onUnpair = ::unpair)
            is AppScreen.Preview -> {
                BackHandler { show(pairing(null)) }
                CompanionApp(current.playback)
            }
            null -> Unit
        }
    }

    private fun show(next: AppScreen) {
        val previous = screen
        if (previous === next) return
        leave(previous)
        screen = next
        if (next is AppScreen.Live) next.driver.foreground()
    }

    private fun leave(previous: AppScreen?) {
        when (previous) {
            is AppScreen.Live -> {
                previous.driver.stop()
                previous.loop.shutdown()
            }
            is AppScreen.Pairing -> previous.model.cancel()
            else -> Unit
        }
    }

    private fun pairing(reason: PairingReason?): AppScreen.Pairing =
        AppScreen.Pairing(
            PairingModel(
                http = http,
                keys = keys,
                vault = vault,
                device = DeviceDescription(deviceName(), appVersion()),
                reason = reason,
                onPaired = { enrollment -> runOnUiThread { show(live(enrollment)) } },
            ),
        )

    /** The connected session: the driver reads on its own thread into the repository the screens collect. */
    private fun live(enrollment: StoredEnrollment): AppScreen.Live {
        val origin = PinnedOrigin.parse(enrollment.origin) ?: error("the vault holds only pinned origins")
        val repository = LiveRepository(enrollment)
        val loop = ThreadLoop()
        val driver =
            SessionDriver(
                enrollment = enrollment,
                sink = repository,
                http = http,
                sockets = WebSocketConnector(SSLSocketFactory.getDefault(), HttpsURLConnection.getDefaultHostnameVerifier()),
                renewer = CredentialRenewer(origin, http, keys, vault, TransportClock.SYSTEM),
                loop = loop,
                onTerminal = { terminal -> runOnUiThread { ended(terminal) } },
            )
        repository.driver = driver
        return AppScreen.Live(repository, driver, loop)
    }

    /** A revocation or an expiry forgets the credential and returns to Pairing; a mismatch stays on the blocked screens. */
    private fun ended(terminal: SessionTerminal) {
        val next = lifecycleOfPairing.phaseAfter(terminal) as? CompanionPhase.NeedsPairing ?: return
        show(pairing(next.reason))
    }

    private fun unpair() {
        val current = screen as? AppScreen.Live ?: return
        leave(current)
        lifecycleOfPairing.forget()
        screen = pairing(null)
    }

    /** The phone's own name, as the person set it, for the desktop's device list. */
    private fun deviceName(): String = Settings.Global.getString(contentResolver, Settings.Global.DEVICE_NAME) ?: Build.MODEL

    @Suppress("DEPRECATION")
    private fun appVersion(): String = packageManager.getPackageInfo(packageName, 0).versionName ?: "0.0.0"

    private fun asset(name: String): ByteArray = assets.open(name).use { it.readBytes() }
}
