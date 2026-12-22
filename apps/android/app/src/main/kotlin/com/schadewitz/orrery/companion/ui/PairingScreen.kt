// Pairing: scan the desktop's QR code with the app's own scanner (or paste its text), compare six
// digits, and wait for the credential.
package com.schadewitz.orrery.companion.ui

import android.Manifest
import android.content.pm.PackageManager
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import com.schadewitz.orrery.companion.R
import com.schadewitz.orrery.companion.client.PairingReason
import com.schadewitz.orrery.companion.client.ScanSession
import com.schadewitz.orrery.companion.client.ScanTicket
import com.schadewitz.orrery.companion.client.ScanVerdict
import com.schadewitz.orrery.companion.state.PairingProblem
import com.schadewitz.orrery.companion.state.PairingUi
import com.schadewitz.orrery.companion.state.toProblem
import com.schadewitz.orrery.companion.wire.ColorToken

/**
 * The one screen of an unpaired phone. The way in is the app's own QR scanner; pasting the text is
 * the fallback for a phone without a camera or a person who declines camera access. The text holds
 * the pairing token, so the field never shows it back (it is masked, like a password), and pasted
 * or scanned it is held only in this composition until it is handed to [onSubmit]. [onPreview] is
 * offered only in a build that carries the synthetic fixtures.
 */
@Composable
fun PairingScreen(ui: PairingUi, onSubmit: (String) -> Unit, onCancel: () -> Unit, onPreview: (() -> Unit)?) {
    Column(
        modifier = Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Heading(stringResource(R.string.pairing_title))
        when (ui) {
            is PairingUi.Ready -> Ready(ui, onSubmit, onPreview)
            PairingUi.Working -> Waiting(stringResource(R.string.pairing_working), onCancel)
            is PairingUi.Confirm -> {
                Text(stringResource(R.string.pairing_confirm_title), style = MaterialTheme.typography.titleMedium)
                // Read aloud digit by digit, not as one number.
                Text(
                    ui.code.chunked(3).joinToString(" "),
                    style = MaterialTheme.typography.displayMedium,
                    fontFamily = FontFamily.Monospace,
                    modifier = Modifier.semantics { contentDescription = ui.code.toList().joinToString(" ") },
                )
                Waiting(stringResource(R.string.pairing_confirm_body), onCancel)
            }
            is PairingUi.Paired -> Text(stringResource(R.string.pairing_working), style = MaterialTheme.typography.bodyMedium)
        }
    }
}

@Composable
private fun Ready(ui: PairingUi.Ready, onSubmit: (String) -> Unit, onPreview: (() -> Unit)?) {
    var text by remember { mutableStateOf("") }
    ui.reason?.let { Notice(reasonText(it), ColorToken.STATUS_BLOCKED) }
    Text(stringResource(R.string.pairing_steps), style = MaterialTheme.typography.bodyMedium)
    Scan(onSubmit)
    Text(stringResource(R.string.pairing_paste_steps), style = MaterialTheme.typography.bodyMedium)
    OutlinedTextField(
        value = text,
        onValueChange = { text = it },
        label = { Text(stringResource(R.string.pairing_field)) },
        visualTransformation = PasswordVisualTransformation(),
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
        singleLine = true,
        modifier = Modifier.fillMaxWidth(),
    )
    ui.problem?.let { Notice(problemText(it), ColorToken.STATUS_FAILED) }
    Button(
        onClick = {
            val pasted = text
            text = ""
            onSubmit(pasted)
        },
        enabled = text.isNotBlank(),
    ) {
        Text(stringResource(R.string.pairing_pair))
    }
    if (onPreview != null) {
        TextButton(onClick = onPreview) { Text(stringResource(R.string.pairing_preview)) }
    }
}

/**
 * The scanner, behind the camera permission, which is asked for only when Scan is pressed. A
 * phone without a camera, a refusal, or a camera that cannot be opened leaves the paste field.
 *
 * Each scan is a [ScanTicket] of one [ScanSession]. Stop scanning, and this leaving the
 * composition (the screen moving on), end it at once, so a decode still in flight when that
 * happens is dropped before it reaches the gate or [onScanned].
 */
@Composable
private fun Scan(onScanned: (String) -> Unit) {
    val context = LocalContext.current
    val cameraPresent = remember { hasCamera(context) }
    val session = remember { ScanSession() }
    var ticket by remember { mutableStateOf<ScanTicket?>(null) }
    var denied by remember { mutableStateOf(false) }
    var unavailable by remember { mutableStateOf(false) }
    DisposableEffect(session) { onDispose { session.stop() } }
    fun stopScanning() {
        session.stop()
        ticket = null
    }
    val askForCamera =
        rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            denied = !granted
            ticket = if (granted) session.start() else null
        }
    val current = ticket
    when {
        !cameraPresent -> Notice(stringResource(R.string.pairing_no_camera), ColorToken.STATUS_BLOCKED)
        unavailable -> Notice(stringResource(R.string.pairing_camera_unavailable), ColorToken.STATUS_BLOCKED)
        current != null -> {
            // Keyed by the ticket: a new scan starts with no refusal shown.
            var refusal by remember(current) { mutableStateOf<PairingProblem?>(null) }
            Text(stringResource(R.string.pairing_scan_aim), style = MaterialTheme.typography.bodyMedium)
            QrScanner(
                description = stringResource(R.string.pairing_scan_preview),
                session = session,
                ticket = current,
                onVerdict = { verdict ->
                    when (verdict) {
                        // The session already ended this scan; one scan hands on at most one payload.
                        is ScanVerdict.Accepted -> {
                            ticket = null
                            onScanned(verdict.text)
                        }
                        is ScanVerdict.Refused -> refusal = verdict.error.toProblem()
                        ScanVerdict.Ignored -> Unit
                    }
                },
                onUnavailable = {
                    stopScanning()
                    unavailable = true
                },
            )
            refusal?.let { Notice(problemText(it), ColorToken.STATUS_FAILED) }
            TextButton(onClick = { stopScanning() }) { Text(stringResource(R.string.pairing_scan_stop)) }
        }
        else -> {
            if (denied) Notice(stringResource(R.string.pairing_camera_denied), ColorToken.STATUS_BLOCKED)
            Button(
                onClick = {
                    if (context.checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
                        denied = false
                        ticket = session.start()
                    } else {
                        askForCamera.launch(Manifest.permission.CAMERA)
                    }
                },
            ) {
                Text(stringResource(R.string.pairing_scan))
            }
        }
    }
}

@Composable
private fun Waiting(text: String, onCancel: () -> Unit) {
    Text(text, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite })
    TextButton(onClick = onCancel) { Text(stringResource(R.string.pairing_cancel)) }
}

@Composable
private fun reasonText(reason: PairingReason): String =
    stringResource(
        when (reason) {
            PairingReason.REVOKED -> R.string.pairing_reason_revoked
            PairingReason.EXPIRED -> R.string.pairing_reason_expired
            PairingReason.UNREADABLE -> R.string.pairing_reason_unreadable
        },
    )

@Composable
private fun problemText(problem: PairingProblem): String =
    stringResource(
        when (problem) {
            PairingProblem.NOT_A_PAIRING_CODE -> R.string.pairing_problem_not_code
            PairingProblem.UNSUPPORTED_VERSION -> R.string.pairing_problem_version
            PairingProblem.NOT_HTTPS -> R.string.pairing_problem_https
            PairingProblem.EXPIRED -> R.string.pairing_problem_expired
            PairingProblem.REFUSED -> R.string.pairing_problem_refused
            PairingProblem.OFFLINE -> R.string.pairing_problem_offline
            PairingProblem.MISMATCH -> R.string.pairing_problem_mismatch
            PairingProblem.VAULT -> R.string.pairing_problem_vault
        },
    )
