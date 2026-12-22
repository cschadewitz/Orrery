// The single activity: a secure window around Pairing, the live companion, or the synthetic preview.
package com.schadewitz.orrery.companion

import android.Manifest
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Scaffold
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import com.schadewitz.orrery.companion.client.AlertAuthorization
import com.schadewitz.orrery.companion.client.CompanionLifecycle
import com.schadewitz.orrery.companion.client.CompanionPhase
import com.schadewitz.orrery.companion.client.CredentialRenewer
import com.schadewitz.orrery.companion.client.DeviceDescription
import com.schadewitz.orrery.companion.client.ForgetGate
import com.schadewitz.orrery.companion.client.ForgetState
import com.schadewitz.orrery.companion.client.GuardedVault
import com.schadewitz.orrery.companion.client.LiveSession
import com.schadewitz.orrery.companion.client.PairingReason
import com.schadewitz.orrery.companion.client.PinnedOrigin
import com.schadewitz.orrery.companion.client.PushUnpairing
import com.schadewitz.orrery.companion.client.ScreenOwnership
import com.schadewitz.orrery.companion.client.SerialWork
import com.schadewitz.orrery.companion.client.SessionDriver
import com.schadewitz.orrery.companion.client.SessionTerminal
import com.schadewitz.orrery.companion.client.StoredEnrollment
import com.schadewitz.orrery.companion.client.ThreadLoop
import com.schadewitz.orrery.companion.client.TransportClock
import com.schadewitz.orrery.companion.client.UrlConnectionExchange
import com.schadewitz.orrery.companion.client.WebSocketConnector
import com.schadewitz.orrery.companion.platform.KeystoreCredentialVault
import com.schadewitz.orrery.companion.platform.KeystoreDeviceKeys
import com.schadewitz.orrery.companion.push.AlertNotifier
import com.schadewitz.orrery.companion.push.PushRuntime
import com.schadewitz.orrery.companion.state.FixturePlayback
import com.schadewitz.orrery.companion.state.LiveRepository
import com.schadewitz.orrery.companion.state.PairingModel
import com.schadewitz.orrery.companion.ui.AlertsUi
import com.schadewitz.orrery.companion.ui.CompanionTheme
import com.schadewitz.orrery.companion.ui.ForgetScreen
import com.schadewitz.orrery.companion.ui.PairingScreen
import com.schadewitz.orrery.companion.wire.FixtureCatalog
import java.io.IOException
import javax.net.ssl.HttpsURLConnection
import javax.net.ssl.SSLSocketFactory

/** What the window shows. [token] is its claim on the window ([ScreenOwnership]): callbacks made for it carry it. */
private sealed interface AppScreen {
    val token: Long

    class Pairing(override val token: Long, val model: PairingModel) : AppScreen

    class Live(override val token: Long, val repository: LiveRepository, val session: LiveSession) : AppScreen {
        val driver: SessionDriver get() = session.driver
    }

    class Preview(override val token: Long, val playback: FixturePlayback) : AppScreen

    /** A Forget has not succeeded yet: nothing reads the credential or pairs until it has. */
    class Forgetting(override val token: Long) : AppScreen
}

class MainActivity : ComponentActivity() {
    private val keys = KeystoreDeviceKeys()
    private val http = UrlConnectionExchange()
    private lateinit var vault: GuardedVault
    private lateinit var lifecycleOfPairing: CompanionLifecycle

    /** A callback from a screen that is no longer shown (or from a destroyed window) does nothing. */
    private val ownership = ScreenOwnership()

    private var screen by mutableStateOf<AppScreen?>(null)

    /** Push registration and the alerts panel's state, for the whole process (#1848). */
    private val push: PushRuntime by lazy { PushRuntime.get(this) }

    /** Moves on with each tapped alert: the live screens open Attention. */
    private var attentionRequests by mutableIntStateOf(0)

    /** The system's notification prompt (Android 13 and later), shown only after the person chose Turn on. */
    private val askForAlerts =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) {
            push.foreground()
        }

    /** The process-wide Forget's state, as last seen on the main thread. */
    private var forgetState by mutableStateOf<ForgetState>(ForgetState.Idle)
    private var forgetWatch: ForgetGate.Pending? = null

    /** The screen to open once the pending Forget succeeds, if one is waited for. */
    private var afterForget: ForgetGate.Pending? = null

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
        vault = sharedVault(this)
        lifecycleOfPairing = CompanionLifecycle(vault, keys)
        forgetWatch = forgetGate.observe { runOnUiThread { forgetState = forgetGate.state } }
        // A Forget from an earlier window must succeed before this one reads the vault: until then
        // the window waits (or offers Retry after a failure). With none pending, this reads the
        // vault (a small file and a Keystore key) once, here, before the first frame.
        whenForgotten {
            when (val phase = lifecycleOfPairing.phase(System.currentTimeMillis())) {
                is CompanionPhase.Paired -> live(phase.enrollment)
                is CompanionPhase.NeedsPairing -> {
                    // No usable credential: push state from the pairing that was (an expiry while
                    // the process lived, say) is retired; nothing of it resumes.
                    push.ended()
                    pairing(phase.reason)
                }
            }
        }
        setContent { Root() }
        opened(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        opened(intent)
    }

    override fun onStart() {
        super.onStart()
        val live = screen as? AppScreen.Live ?: return
        live.driver.foreground()
        // The permission may have changed in Settings, and the token may have rotated.
        push.foreground()
    }

    /**
     * A tapped alert: open Attention and read again with this phone's own credential. The intent
     * carries nothing but its action, so nothing in it chooses what is read or shown.
     */
    private fun opened(intent: Intent?) {
        if (intent?.action != AlertNotifier.ACTION_OPEN_ATTENTION) return
        setIntent(Intent(this, MainActivity::class.java))
        val live = screen as? AppScreen.Live ?: return
        attentionRequests++
        live.repository.refresh()
    }

    override fun onStop() {
        (screen as? AppScreen.Live)?.driver?.background()
        super.onStop()
    }

    override fun onDestroy() {
        afterForget?.cancel()
        forgetWatch?.cancel()
        leave(screen)
        // Whatever is still on its way back (a pairing's end, a session's terminal) finds no owner.
        ownership.claim()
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
                                onPreview = fixtures?.let { catalog -> { show(AppScreen.Preview(ownership.claim(), FixturePlayback(catalog))) } },
                            )
                        }
                    }
                }
            }
            is AppScreen.Live -> {
                val view by push.view.collectAsState()
                CompanionApp(
                    current.repository,
                    onUnpair = ::unpair,
                    alerts =
                        AlertsUi(
                            view,
                            onTurnOn = ::turnOnAlerts,
                            onNotNow = push::decline,
                            onTurnOff = push::decline,
                            onOpenSettings = ::openNotificationSettings,
                            onRetry = push::foreground,
                        ),
                    attentionRequest = attentionRequests,
                )
            }
            is AppScreen.Preview -> {
                BackHandler { show(pairing(null)) }
                CompanionApp(current.playback)
            }
            is AppScreen.Forgetting ->
                CompanionTheme {
                    Scaffold { padding ->
                        Box(modifier = Modifier.fillMaxSize().padding(padding)) {
                            ForgetScreen(forgetState, onRetry = forgetGate::retry)
                        }
                    }
                }
            null -> Unit
        }
    }

    /** Shows [next]. */
    private fun show(next: AppScreen) {
        val previous = screen
        if (previous === next) return
        leave(previous)
        screen = next
        if (next is AppScreen.Live) next.driver.foreground()
    }

    /**
     * Opens the screen [next] makes once the gate is idle: at once when no Forget is pending,
     * otherwise the window shows [AppScreen.Forgetting] (waiting, or Retry after a failure) until a
     * Forget succeeds. [next] runs on the main thread, and only while that screen still owns the window.
     */
    private fun whenForgotten(next: () -> AppScreen) {
        afterForget?.cancel()
        val waiting = AppScreen.Forgetting(ownership.claim())
        show(waiting)
        val open = ownership.guard(waiting.token) { _: Unit -> show(next()) }
        afterForget = forgetGate.whenIdle { runOnUiThread { open(Unit) } }
    }

    /**
     * Closes the screen shown, forgets the credential and the device key after it, and pairs once
     * that has succeeded. A Forget first waits, for a bounded time, for [unpairing]: the push
     * address's unregister, sent with the credential before it is cleared.
     */
    private fun forgetThenPair(reason: PairingReason?, unpairing: PushUnpairing? = null) {
        // Leaving the live screen queues its session's close; the Forget queues behind it on the
        // same serial thread, and the gate is Forgetting before anything asks it.
        show(AppScreen.Forgetting(ownership.claim()))
        val lifecycle = lifecycleOfPairing
        forgetGate.forget {
            unpairing?.await(PUSH_UNREGISTER_TIMEOUT_MILLIS)
            lifecycle.forget()
        }
        whenForgotten { pairing(reason) }
    }

    /**
     * Closes [previous] off the main thread, in order: the session stops (its watch socket closes
     * at once), its loop ends within [CLOSE_TIMEOUT_MILLIS] and its credential writes are revoked.
     * A Forget queued after this ([forgetThenPair]) runs only then. A pairing screen is closed:
     * cancelled, and it reports nothing more.
     */
    private fun leave(previous: AppScreen?) {
        (previous as? AppScreen.Pairing)?.model?.close()
        val session = (previous as? AppScreen.Live)?.session ?: return
        teardown.submit { session.close(CLOSE_TIMEOUT_MILLIS) }
    }

    private fun pairing(reason: PairingReason?): AppScreen.Pairing {
        val token = ownership.claim()
        val paired = ownership.guard(token) { enrollment: StoredEnrollment -> show(live(enrollment)) }
        return AppScreen.Pairing(
            token,
            PairingModel(
                http = http,
                keys = keys,
                vault = vault,
                device = DeviceDescription(deviceName(), appVersion()),
                // One pairing at a time, and never before a Forget has succeeded: a key made for the
                // new pairing is not the one the Forget deletes. A Forget still running (or failed)
                // holds the pairing back; no timeout lets it through.
                launch = { work -> forgetGate.whenIdle { pairingRuns.submit(work::run) } },
                reason = reason,
                onPaired = { enrollment -> runOnUiThread { paired(enrollment) } },
            ),
        )
    }

    /** The connected session: the driver reads on its own thread into the repository the screens collect. */
    private fun live(enrollment: StoredEnrollment): AppScreen.Live {
        val token = ownership.claim()
        val origin = PinnedOrigin.parse(enrollment.origin) ?: error("the vault holds only pinned origins")
        val repository = LiveRepository(enrollment)
        val loop = ThreadLoop()
        val writer = vault.writer()
        val terminal = ownership.guard(token) { outcome: SessionTerminal -> ended(outcome) }
        val driver =
            SessionDriver(
                enrollment = enrollment,
                sink = repository,
                http = http,
                sockets = WebSocketConnector(SSLSocketFactory.getDefault(), HttpsURLConnection.getDefaultHostnameVerifier()),
                renewer = CredentialRenewer(origin, http, keys, writer, TransportClock.SYSTEM),
                loop = loop,
                onCredential = push::renewed,
                onTerminal = { outcome -> runOnUiThread { terminal(outcome) } },
            )
        repository.driver = driver
        // Push registration follows the enrollment this session uses (a no-op without a Firebase config).
        push.adopt(enrollment)
        return AppScreen.Live(token, repository, LiveSession(driver, loop, writer))
    }

    /** A revocation or an expiry forgets the credential and returns to Pairing; a mismatch stays on the blocked screens. */
    private fun ended(terminal: SessionTerminal) {
        val reason = lifecycleOfPairing.reasonAfter(terminal) ?: return
        // The daemon already dropped the push address with the credential: forget it here only.
        push.ended()
        forgetThenPair(reason)
    }

    /** Forget: unregister the push address, close the session, then clear the credential and the device key. */
    private fun unpair() {
        if (screen !is AppScreen.Live) return
        forgetThenPair(null, push.unpair())
    }

    /**
     * Turn on alerts: the person's choice, kept apart from the system permission, so nothing
     * registers on Android 12 and earlier (where notifications are on by default) until it is made.
     * Then, on Android 13 and later, the system prompt if the permission is not granted yet.
     */
    private fun turnOnAlerts() {
        push.optIn()
        // UNDECIDED only on Android 13 and later, with the permission neither granted nor refused.
        if (push.authorization() == AlertAuthorization.UNDECIDED) {
            askForAlerts.launch(Manifest.permission.POST_NOTIFICATIONS)
        } else {
            push.foreground()
        }
    }

    /** Alerts are off: the app's notification settings, where only the person can turn them on. */
    private fun openNotificationSettings() {
        startActivity(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, packageName))
    }

    /** The phone's own name, as the person set it, for the desktop's device list. */
    private fun deviceName(): String = Settings.Global.getString(contentResolver, Settings.Global.DEVICE_NAME) ?: Build.MODEL

    @Suppress("DEPRECATION")
    private fun appVersion(): String = packageManager.getPackageInfo(packageName, 0).versionName ?: "0.0.0"

    private fun asset(name: String): ByteArray = assets.open(name).use { it.readBytes() }

    internal companion object {
        /** How long a closing session's loop may take to finish the work in hand. */
        const val CLOSE_TIMEOUT_MILLIS = 2_000L

        /** How long a Forget waits for the push address's unregister before it clears the credential regardless. */
        const val PUSH_UNREGISTER_TIMEOUT_MILLIS = 5_000L

        /** Closing sessions and forgetting, in order, off the main thread. Outlives a window. */
        val teardown = SerialWork("orrery-teardown")

        /** Pairings, one at a time: a cancelled one ends (and deletes its key) before the next begins. */
        val pairingRuns = SerialWork("orrery-pairing")

        /** Forget, on the teardown thread after the sessions closed before it. Outlives a window. */
        val forgetGate = ForgetGate { work -> teardown.submit(work::run) }

        /** One vault for the process, so a Forget revokes every session's writes. */
        @Volatile private var processVault: GuardedVault? = null

        @Synchronized
        fun sharedVault(context: Context): GuardedVault =
            processVault ?: GuardedVault(KeystoreCredentialVault(context.applicationContext)).also { processVault = it }
    }
}
