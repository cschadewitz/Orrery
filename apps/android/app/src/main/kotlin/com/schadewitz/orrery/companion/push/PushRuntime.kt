// The process's push registration (#1848): one PushController for the app, its remembered state
// (the person's choice about alerts included), what the process does about push at start, and what
// the alerts panel shows ([AlertsDisplay]: on only once the daemon confirmed the address).
package com.schadewitz.orrery.companion.push

import android.Manifest
import android.content.Context
import android.content.SharedPreferences
import android.content.pm.PackageManager
import android.os.Build
import android.os.Looper
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import com.schadewitz.orrery.companion.BuildConfig
import com.schadewitz.orrery.companion.client.AlertAuthorization
import com.schadewitz.orrery.companion.client.AlertsConsent
import com.schadewitz.orrery.companion.client.AlertsDisplay
import com.schadewitz.orrery.companion.client.AndroidApplicationId
import com.schadewitz.orrery.companion.client.CompanionLifecycle
import com.schadewitz.orrery.companion.client.CredentialVault
import com.schadewitz.orrery.companion.client.PushBackoff
import com.schadewitz.orrery.companion.client.PushColdStart
import com.schadewitz.orrery.companion.client.PushController
import com.schadewitz.orrery.companion.client.PushLocalState
import com.schadewitz.orrery.companion.client.PushPhase
import com.schadewitz.orrery.companion.client.PushPlatform
import com.schadewitz.orrery.companion.client.PushRegistrar
import com.schadewitz.orrery.companion.client.PushStateStore
import com.schadewitz.orrery.companion.client.PushUnavailable
import com.schadewitz.orrery.companion.client.PushUnpairing
import com.schadewitz.orrery.companion.client.StoredEnrollment
import com.schadewitz.orrery.companion.client.ThreadLoop
import com.schadewitz.orrery.companion.client.TokenFetch
import com.schadewitz.orrery.companion.client.UrlConnectionExchange
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import java.util.concurrent.ThreadLocalRandom

/**
 * [PushLocalState] in the app's private preferences: ids, a token digest, the choice and three
 * flags; no secret. The app's backups exclude shared preferences (data_extraction_rules.xml,
 * allowBackup="false"), so the choice is never restored onto another install.
 */
private class PreferencesPushStateStore(private val prefs: SharedPreferences) : PushStateStore {
    @Synchronized
    override fun load(): PushLocalState = PushLocalState.decode(prefs.getString(KEY_STATE, null)?.toByteArray(Charsets.UTF_8))

    /**
     * `commit()`, not `apply()`: `apply()` changes memory at once and writes the disk later, with
     * no word of a failure, so a teardown could begin before the record that it is owed reached
     * the disk. `commit()` writes synchronously and says whether it succeeded. It blocks on disk,
     * so only the push loop calls it, never the main thread.
     */
    @Synchronized
    override fun save(state: PushLocalState): Boolean {
        check(Looper.myLooper() != Looper.getMainLooper()) { "push state is saved on the push loop, not the main thread" }
        return prefs.edit().putString(KEY_STATE, String(state.encode(), Charsets.UTF_8)).commit()
    }
}

private const val PREFS = "orrery.push"
private const val KEY_STATE = "state.v1"

/** Set by version 1, before the choice was kept; removed at first start. */
private const val KEY_ACTIVE = "active"

class PushRuntime private constructor(private val context: Context) {
    private val prefs: SharedPreferences = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
    private val store: PushStateStore = PreferencesPushStateStore(prefs)
    private val mutableView =
        MutableStateFlow<AlertsDisplay>(
            if (FcmConfig.available) AlertsDisplay.Explain else AlertsDisplay.Unavailable(PushUnavailable.NOT_CONFIGURED),
        )

    /** What the alerts panel shows. */
    val view: StateFlow<AlertsDisplay> = mutableView.asStateFlow()

    /** Firebase was resumed at process start ([resume]) for alerts that were on and bound to a usable pairing. */
    @Volatile private var resumed = false

    /**
     * The installed package's id, a debug build's suffix included: the app FCM delivers to. The
     * Android Gradle plugin refuses an application id that is not dotted Java identifiers, so the
     * daemon's pattern always holds for a build that compiled.
     */
    private val applicationId = checkNotNull(AndroidApplicationId.of(BuildConfig.APPLICATION_ID)) { "application id" }

    /**
     * Firebase, started and stopped only by the controller, as alerts turn effectively on and off.
     * Each answer goes back to the controller, which drops one from an earlier lifecycle.
     */
    private inner class FirebasePlatform : PushPlatform {
        override val configured: Boolean get() = FcmConfig.available

        override fun start(report: (TokenFetch) -> Unit) {
            FirebasePush.fetchToken(context, report)
        }

        override fun stop(done: (Boolean) -> Unit) {
            resumed = false
            FirebasePush.stop(context, done)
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
                onPhase = { updateView() },
                onConsent = { updateView() },
            )
    }

    /**
     * Whether a message that arrives now may be shown: alerts chosen and allowed, Firebase started
     * for them (resumed at process start for a usable pairing, or running for this session), and
     * no teardown under way or owed.
     */
    val active: Boolean
        get() =
            FcmConfig.available && controller.consent == AlertsConsent.OPTED_IN &&
                store.load().let { it.pushStarted && !it.cleanupPending } &&
                !controller.tearingDown && (resumed || controller.phase != PushPhase.IDLE) &&
                authorization() == AlertAuthorization.ALLOWED

    /**
     * At process start, possibly woken by a message with no activity: start Firebase (no token
     * fetch) only when alerts are chosen, the system allows them, no teardown is owed and [vault]
     * holds a usable, unexpired credential (an owed teardown waits for the next adopt). Push state left from a pairing that is gone (no credential, unreadable,
     * expired) is retired instead: forgotten, Firebase torn down, the choice cleared. The vault is
     * read only when there is push state to decide about.
     */
    fun resume(vault: CredentialVault) {
        val decision =
            PushColdStart.decide(store.load(), FcmConfig.available, authorization()) {
                CompanionLifecycle.usable(vault, System.currentTimeMillis())
            }
        when (decision) {
            PushColdStart.RESUME -> resumed = FirebasePush.start(context)
            PushColdStart.RETIRE -> controller.ended()
            PushColdStart.STAY -> Unit
        }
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

    /**
     * Firebase reported that the token may have changed (`onNewToken`). Its value is not passed on:
     * the controller fetches the token again, bound to the running lifecycle, only while Firebase
     * runs for alerts that are on, and otherwise does nothing.
     */
    fun tokenChanged() {
        if (FcmConfig.available) controller.tokenChanged()
    }

    /**
     * The app came to the front, the permission prompt was answered, or the person chose Retry:
     * read the permission (a switch turned off in Settings while away turns alerts off and
     * withdraws the address), and retry an owed unregister, a failed teardown or a failed token
     * fetch, or register again.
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
            AlertsDisplay.of(FcmConfig.available, controller.consent, authorization(), controller.phase, controller.unavailable)
    }

    companion object {
        @Volatile private var instance: PushRuntime? = null

        @Synchronized
        fun get(context: Context): PushRuntime = instance ?: PushRuntime(context.applicationContext).also { instance = it }
    }
}
