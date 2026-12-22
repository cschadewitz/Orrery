// The process's push registration (#1848): one PushController for the app, its remembered state
// (the person's choice about alerts included), and what the alerts panel shows.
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
import com.schadewitz.orrery.companion.client.AlertsConsent
import com.schadewitz.orrery.companion.client.AlertsStep
import com.schadewitz.orrery.companion.client.AndroidApplicationId
import com.schadewitz.orrery.companion.client.FcmToken
import com.schadewitz.orrery.companion.client.PushBackoff
import com.schadewitz.orrery.companion.client.PushController
import com.schadewitz.orrery.companion.client.PushLocalState
import com.schadewitz.orrery.companion.client.PushPhase
import com.schadewitz.orrery.companion.client.PushPlatform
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

    /** Not chosen yet: explain alerts and offer Turn on and Not now, on every Android version. */
    EXPLAIN,

    /** The person chose Not now or turned alerts off: say so, and offer Turn on. */
    OFF,

    /** Turned on, and Android 13 or later can still ask: Turn on shows the system prompt. */
    PERMISSION,

    /** Turned on, but notifications are off for Orrery: say so, and offer the system settings. */
    DENIED,

    /** On; registration is under way or done. */
    ON,

    /** On, but this daemon takes no FCM address. */
    UNSUPPORTED,

    /** On, but registering failed in a way a retry will not fix (a token the daemon would refuse, a refused register). */
    FAILED,
}

/**
 * [PushLocalState] in the app's private preferences: ids, a token digest, the choice and two
 * flags; no secret. The app's backups exclude shared preferences (data_extraction_rules.xml,
 * allowBackup="false"), so the choice is never restored onto another install.
 */
private class PreferencesPushStateStore(private val prefs: SharedPreferences) : PushStateStore {
    @Synchronized
    override fun load(): PushLocalState = PushLocalState.decode(prefs.getString(KEY_STATE, null)?.toByteArray(Charsets.UTF_8))

    @Synchronized
    override fun save(state: PushLocalState) {
        prefs.edit().putString(KEY_STATE, String(state.encode(), Charsets.UTF_8)).apply()
    }
}

private const val PREFS = "orrery.push"
private const val KEY_STATE = "state.v1"

/** Set by version 1, before the choice was kept; removed at first start. */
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

    /** Firebase, started and stopped only by the controller, as alerts turn effectively on and off. */
    private inner class FirebasePlatform : PushPlatform {
        override val configured: Boolean get() = FcmConfig.available

        override fun start() {
            FirebasePush.fetchToken(context, { controller.token(it) }, { controller.tokenRefused() })
        }

        override fun stop() {
            FirebasePush.stop(context)
        }
    }

    val controller: PushController

    init {
        prefs.edit().remove(KEY_ACTIVE).apply()
        controller =
            PushController(
                registrar = PushRegistrar(UrlConnectionExchange(), store, applicationId),
                store = store,
                platform = FirebasePlatform(),
                loop = ThreadLoop("orrery-push"),
                // Between half and all of each delay, so phones that lost the daemon together do not return together.
                backoff = PushBackoff(jitter = { max -> max / 2 + ThreadLocalRandom.current().nextLong(max / 2 + 1) }),
                onPhase = { next ->
                    phase.value = next
                    updateView()
                },
                onConsent = { updateView() },
            )
    }

    /** Alerts were chosen and Firebase was started for them: a message is shown only then. */
    val active: Boolean
        get() = FcmConfig.available && controller.consent == AlertsConsent.OPTED_IN && store.load().pushStarted

    /** At process start: with alerts on, start Firebase (no token fetch) so a message that woke the process is handled. */
    fun resume() {
        if (active) FirebasePush.start(context)
    }

    /** A live session started with [enrollment] (a pairing, or the app opened while paired). */
    fun adopt(enrollment: StoredEnrollment) {
        if (!FcmConfig.available) return updateView()
        // The permission first, so the controller never decides on an unknown one.
        controller.alerts(authorization() == AlertAuthorization.ALLOWED)
        controller.adopt(enrollment)
        foreground()
    }

    fun renewed(enrollment: StoredEnrollment) {
        if (FcmConfig.available) controller.renewed(enrollment)
    }

    /** Firebase reported a token (first or rotated). The controller drops it unless alerts are on. */
    fun token(token: FcmToken) {
        if (FcmConfig.available) controller.token(token)
    }

    /** Firebase reported a token the daemon would refuse: reported as a failure, never sent. */
    fun tokenRefused() {
        if (FcmConfig.available) controller.tokenRefused()
    }

    /**
     * The app came to the front, or the permission prompt was answered: read the permission (a
     * switch turned off in Settings while away turns alerts off and withdraws the address), and
     * retry an owed unregister or register again.
     */
    fun foreground() {
        if (!FcmConfig.available) return updateView()
        controller.alerts(authorization() == AlertAuthorization.ALLOWED)
        controller.refresh()
        updateView()
    }

    /** Turn on alerts: the person's choice. On Android 13 and later the activity asks the system next. */
    fun optIn() {
        if (FcmConfig.available) controller.optIn()
    }

    /** Not now, or Turn off: the address is withdrawn and Firebase stopped. Turn on stays offered. */
    fun decline() {
        if (FcmConfig.available) controller.decline()
    }

    /** A revocation or an expiry: the daemon dropped the address; forget it here, stop Firebase, clear the choice. */
    fun ended() {
        controller.ended()
    }

    /** Forget: unregister while the credential works (best effort), stop Firebase, clear the choice. Wait on the handle, bounded. */
    fun unpair(): PushUnpairing = controller.unpair()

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
                when (AlertsStep.next(controller.consent, authorization())) {
                    AlertsStep.EXPLAIN -> AlertsView.EXPLAIN
                    AlertsStep.OFF -> AlertsView.OFF
                    AlertsStep.PERMISSION -> AlertsView.PERMISSION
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
