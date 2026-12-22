// The process's push registration (#1848): one PushController for the app, its remembered state, and
// whether alerts can be shown, for the screens.
package com.schadewitz.orrery.companion.push

import android.Manifest
import android.content.Context
import android.content.SharedPreferences
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import com.schadewitz.orrery.companion.BuildConfig
import com.schadewitz.orrery.companion.client.AlertAuthorization
import com.schadewitz.orrery.companion.client.AlertsStep
import com.schadewitz.orrery.companion.client.AndroidApplicationId
import com.schadewitz.orrery.companion.client.FcmToken
import com.schadewitz.orrery.companion.client.PushBackoff
import com.schadewitz.orrery.companion.client.PushController
import com.schadewitz.orrery.companion.client.PushLocalState
import com.schadewitz.orrery.companion.client.PushPhase
import com.schadewitz.orrery.companion.client.PushRegistrar
import com.schadewitz.orrery.companion.client.PushStateStore
import com.schadewitz.orrery.companion.client.PushUnpairing
import com.schadewitz.orrery.companion.client.StoredEnrollment
import com.schadewitz.orrery.companion.client.ThreadLoop
import com.schadewitz.orrery.companion.client.UrlConnectionExchange
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import java.util.concurrent.ThreadLocalRandom

/** What the alerts panel shows. */
enum class AlertsView {
    /** This build has no Firebase config: alerts are off; everything is read in the app. */
    UNAVAILABLE,

    /** Explain alerts and offer Allow (once, after pairing). */
    EXPLAIN,

    /** Notifications are off for Orrery: say so, and offer the system settings. */
    DENIED,

    /** Allowed; registration is under way or done. */
    ON,

    /** Allowed, but this daemon takes no FCM address. */
    UNSUPPORTED,

    /** Allowed, but registering failed in a way a retry will not fix (a token the daemon would refuse, a refused register). */
    FAILED,
}

/** [PushLocalState] in the app's private preferences (no secret: ids, a token digest and two flags). */
private class PreferencesPushStateStore(private val prefs: SharedPreferences) : PushStateStore {
    override fun load(): PushLocalState = PushLocalState.decode(prefs.getString(KEY_STATE, null)?.toByteArray(Charsets.UTF_8))

    override fun save(state: PushLocalState) {
        prefs.edit().putString(KEY_STATE, String(state.encode(), Charsets.UTF_8)).apply()
    }
}

private const val PREFS = "orrery.push"
private const val KEY_STATE = "state.v1"

/** Set while paired with push started, so a process FCM starts in the background starts Firebase too. */
private const val KEY_ACTIVE = "active"

class PushRuntime private constructor(private val context: Context) {
    private val prefs: SharedPreferences = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
    private val store: PushStateStore = PreferencesPushStateStore(prefs)
    private val phase = MutableStateFlow(PushPhase.IDLE)
    private val mutableView = MutableStateFlow(if (FcmConfig.available) AlertsView.EXPLAIN else AlertsView.UNAVAILABLE)

    /** What the alerts panel shows. */
    val view: StateFlow<AlertsView> = mutableView.asStateFlow()

    /**
     * The installed package's id, a debug build's suffix included: the app FCM delivers to. The
     * Android Gradle plugin refuses an application id that is not dotted Java identifiers, so the
     * daemon's pattern always holds for a build that compiled.
     */
    private val applicationId = checkNotNull(AndroidApplicationId.of(BuildConfig.APPLICATION_ID)) { "application id" }

    val controller =
        PushController(
            registrar = PushRegistrar(UrlConnectionExchange(), store, applicationId),
            loop = ThreadLoop("orrery-push"),
            // Between half and all of each delay, so phones that lost the daemon together do not return together.
            backoff = PushBackoff(jitter = { max -> max / 2 + ThreadLocalRandom.current().nextLong(max / 2 + 1) }),
            onPhase = { next ->
                phase.value = next
                updateView()
            },
        )

    /** Paired with push started: alerts are shown only then. */
    val active: Boolean get() = FcmConfig.available && prefs.getBoolean(KEY_ACTIVE, false)

    /** At process start: a paired phone starts Firebase so a message that woke the process is handled. */
    fun resume() {
        if (active) FirebasePush.start(context)
    }

    /** A live session started with [enrollment] (a pairing, or the app opened while paired). */
    fun adopt(enrollment: StoredEnrollment) {
        if (!FcmConfig.available) return
        prefs.edit().putBoolean(KEY_ACTIVE, true).apply()
        controller.adopt(enrollment)
        foreground()
    }

    fun renewed(enrollment: StoredEnrollment) {
        if (FcmConfig.available) controller.renewed(enrollment)
    }

    /** Firebase reported a token (first or rotated). */
    fun token(token: FcmToken) {
        if (active) controller.token(token)
    }

    /** Firebase reported a token the daemon would refuse: reported as a failure, never sent. */
    fun tokenRefused() {
        if (active) controller.tokenRefused()
    }

    /** The app came to the front, or the permission changed: read the permission, refresh the token. */
    fun foreground() {
        if (!FcmConfig.available) return updateView()
        val allowed = authorization() == AlertAuthorization.ALLOWED
        controller.alerts(allowed)
        if (active && allowed) FirebasePush.fetchToken(context, controller::token, controller::tokenRefused)
        controller.refresh()
        updateView()
    }

    /** The explanation was answered (Allow went to the system prompt, or Not now). Shown once. */
    fun asked() {
        store.save(store.load().copy(askedForAlerts = true))
        updateView()
    }

    /** A revocation or an expiry: the daemon dropped the address; forget it here and stop Firebase. */
    fun ended() {
        prefs.edit().putBoolean(KEY_ACTIVE, false).apply()
        controller.ended()
        FirebasePush.stop(context)
    }

    /** Forget: unregister while the credential works (best effort), then stop Firebase. Wait on the handle, bounded. */
    fun unpair(): PushUnpairing {
        prefs.edit().putBoolean(KEY_ACTIVE, false).apply()
        val unpairing = controller.unpair()
        FirebasePush.stop(context)
        return unpairing
    }

    fun authorization(): AlertAuthorization {
        if (NotificationManagerCompat.from(context).areNotificationsEnabled()) return AlertAuthorization.ALLOWED
        val canAsk =
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
                ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        return if (canAsk) AlertAuthorization.UNDECIDED else AlertAuthorization.REFUSED
    }

    private fun updateView() {
        mutableView.value =
            if (!FcmConfig.available) {
                AlertsView.UNAVAILABLE
            } else {
                when (AlertsStep.next(authorization(), store.load().askedForAlerts)) {
                    AlertsStep.EXPLAIN -> AlertsView.EXPLAIN
                    AlertsStep.DENIED -> AlertsView.DENIED
                    AlertsStep.REGISTER ->
                        when (phase.value) {
                            PushPhase.UNSUPPORTED -> AlertsView.UNSUPPORTED
                            PushPhase.FAILED -> AlertsView.FAILED
                            else -> AlertsView.ON
                        }
                }
            }
    }

    companion object {
        @Volatile private var instance: PushRuntime? = null

        @Synchronized
        fun get(context: Context): PushRuntime = instance ?: PushRuntime(context.applicationContext).also { instance = it }
    }
}
