// What the Pairing screen shows: pasted text in, the code to compare, and a paired enrollment out.
package com.schadewitz.orrery.companion.state

import com.schadewitz.orrery.companion.client.CredentialVault
import com.schadewitz.orrery.companion.client.DeviceDescription
import com.schadewitz.orrery.companion.client.DeviceKeyStore
import com.schadewitz.orrery.companion.client.HttpExchange
import com.schadewitz.orrery.companion.client.PairingFailure
import com.schadewitz.orrery.companion.client.PairingFlow
import com.schadewitz.orrery.companion.client.PairingParse
import com.schadewitz.orrery.companion.client.PairingPayload
import com.schadewitz.orrery.companion.client.PairingPayloadError
import com.schadewitz.orrery.companion.client.PairingPhase
import com.schadewitz.orrery.companion.client.PairingReason
import com.schadewitz.orrery.companion.client.StoredEnrollment
import com.schadewitz.orrery.companion.client.TransportClock
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/** The Pairing screen's one state. Never holds the pasted text or the pairing token. */
sealed interface PairingUi {
    /** Waiting for pasted text. [reason] says why a phone that was paired must pair again; [problem] why the last text was not used. */
    data class Ready(val reason: PairingReason? = null, val problem: PairingProblem? = null) : PairingUi

    /** Claiming, or proving the key after confirmation: nothing to do but wait. */
    data object Working : PairingUi

    /** Claimed: show [code] and ask the person to confirm the same digits on the desktop. */
    data class Confirm(val code: String) : PairingUi

    class Paired(val enrollment: StoredEnrollment) : PairingUi {
        override fun toString(): String = "Paired"
    }
}

/** Why pairing did not happen, as one fixed category for the screen's words. */
enum class PairingProblem {
    NOT_A_PAIRING_CODE,
    UNSUPPORTED_VERSION,
    NOT_HTTPS,
    EXPIRED,
    REFUSED,
    OFFLINE,
    MISMATCH,
    VAULT,
}

/**
 * Runs one [PairingFlow] at a time on [launch] (a background thread), and reports it as
 * [PairingUi]. The pasted text is parsed here and then dropped; only the flow holds the token, and
 * only until it ends.
 */
class PairingModel(
    private val http: HttpExchange,
    private val keys: DeviceKeyStore,
    private val vault: CredentialVault,
    private val device: DeviceDescription,
    private val clock: TransportClock = TransportClock.SYSTEM,
    private val launch: (Runnable) -> Unit = { Thread(it, "orrery-pairing").apply { isDaemon = true }.start() },
    reason: PairingReason? = null,
    /** Called on the pairing thread once the credential is stored, unless the model was [close]d first. */
    private val onPaired: (StoredEnrollment) -> Unit = {},
) {
    /** Held while a finished pairing reports, and by [close]: nothing reports from a closed model. */
    private val lock = Any()

    private var active = true

    private val mutableUi = MutableStateFlow<PairingUi>(PairingUi.Ready(reason))
    val ui: StateFlow<PairingUi> = mutableUi.asStateFlow()

    @Volatile private var flow: PairingFlow? = null

    /** Pair with the pasted [text]. Ignored while a pairing runs. */
    fun submit(text: String) {
        if (flow != null || !synchronized(lock) { active }) return
        val payload =
            when (val parsed = PairingPayload.parse(text, clock.wallMillis())) {
                is PairingParse.Refused -> {
                    mutableUi.value = PairingUi.Ready(problem = parsed.error.toProblem())
                    return
                }
                is PairingParse.Parsed -> parsed.payload
            }
        val started = PairingFlow(payload, http, keys, vault, device, clock)
        flow = started
        mutableUi.value = PairingUi.Working
        launch {
            val outcome = started.run { phase -> phaseUi(phase)?.let { mutableUi.value = it } }
            flow = null
            synchronized(lock) {
                if (!active) return@launch
                if (outcome is PairingPhase.Failed && outcome.failure == PairingFailure.CANCELLED) mutableUi.value = PairingUi.Ready()
                if (outcome is PairingPhase.Paired) onPaired(outcome.enrollment)
            }
        }
    }

    /**
     * The Cancel control: stop a running pairing. Nothing is kept from it, unless its credential was
     * already stored, which a cancel cannot take back: then the pairing finishes as paired.
     */
    fun cancel() {
        flow?.cancel()
    }

    /**
     * The screen is going away: cancel as [cancel] does, and report nothing more. A pairing that
     * stored its credential before this is found by the next launch; [onPaired] is not called.
     */
    fun close() {
        synchronized(lock) { active = false }
        flow?.cancel()
    }

    private fun phaseUi(phase: PairingPhase): PairingUi? =
        when (phase) {
            PairingPhase.Claiming, PairingPhase.Delivering -> PairingUi.Working
            is PairingPhase.AwaitingConfirmation -> PairingUi.Confirm(phase.code)
            is PairingPhase.Paired -> PairingUi.Paired(phase.enrollment)
            is PairingPhase.Failed ->
                when (phase.failure) {
                    PairingFailure.CANCELLED -> null
                    PairingFailure.EXPIRED -> PairingUi.Ready(problem = PairingProblem.EXPIRED)
                    PairingFailure.REFUSED -> PairingUi.Ready(problem = PairingProblem.REFUSED)
                    PairingFailure.OFFLINE -> PairingUi.Ready(problem = PairingProblem.OFFLINE)
                    PairingFailure.MISMATCH -> PairingUi.Ready(problem = PairingProblem.MISMATCH)
                    PairingFailure.VAULT -> PairingUi.Ready(problem = PairingProblem.VAULT)
                }
        }
}

/** The screen's category for a pasted or scanned text that is not used. */
fun PairingPayloadError.toProblem(): PairingProblem =
    when (this) {
        PairingPayloadError.NOT_A_PAIRING_CODE -> PairingProblem.NOT_A_PAIRING_CODE
        PairingPayloadError.UNSUPPORTED_VERSION -> PairingProblem.UNSUPPORTED_VERSION
        PairingPayloadError.ENDPOINT_NOT_HTTPS -> PairingProblem.NOT_HTTPS
        PairingPayloadError.EXPIRED -> PairingProblem.EXPIRED
    }
