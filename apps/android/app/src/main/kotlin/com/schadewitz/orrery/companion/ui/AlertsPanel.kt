// Alerts on this phone (#1848): an explicit Turn on / Not now after pairing, on every Android version
// (the system permission alone never turns alerts on), and a plain statement of whether alerts are on
// with the switch to turn them off or on again. "On" only once the daemon confirmed this phone's
// address: until then pending, or unavailable with why and Retry where trying again can help. The
// app works the same either way: it reads in the app.
package com.schadewitz.orrery.companion.ui

import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import com.schadewitz.orrery.companion.R
import com.schadewitz.orrery.companion.client.AlertsDisplay
import com.schadewitz.orrery.companion.client.PushUnavailable

/** What the panel shows and what its buttons do. */
class AlertsUi(
    val view: AlertsDisplay,
    /** The person's choice; on Android 13 and later followed by the system prompt. */
    val onTurnOn: () -> Unit,
    val onNotNow: () -> Unit,
    /** Withdraws this phone's address and stops Firebase; Turn on stays offered. */
    val onTurnOff: () -> Unit,
    val onOpenSettings: () -> Unit,
    /** Tries again: a failed token fetch, teardown or register. */
    val onRetry: () -> Unit,
)

/** The explanation after pairing, on Attention, until Turn on or Not now is chosen. Nothing for any other state. */
@Composable
fun AlertsExplanation(alerts: AlertsUi) {
    if (alerts.view != AlertsDisplay.Explain) return
    Surface(color = MaterialTheme.colorScheme.surfaceVariant, modifier = Modifier.fillMaxWidth()) {
        Column(modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Heading(stringResource(R.string.alerts_heading))
            Text(stringResource(R.string.alerts_explain), style = MaterialTheme.typography.bodyMedium)
            Row {
                TextButton(onClick = alerts.onTurnOn) { Text(stringResource(R.string.alerts_turn_on)) }
                TextButton(onClick = alerts.onNotNow) { Text(stringResource(R.string.alerts_not_now)) }
            }
        }
    }
}

/** Whether alerts are on, on Connection, with the switch to turn them on or off. */
@Composable
fun AlertsStatus(alerts: AlertsUi) {
    Column(modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Heading(stringResource(R.string.alerts_heading))
        when (val view = alerts.view) {
            AlertsDisplay.Explain -> {
                Text(stringResource(R.string.alerts_explain), style = MaterialTheme.typography.bodyMedium)
                TextButton(onClick = alerts.onTurnOn) { Text(stringResource(R.string.alerts_turn_on)) }
            }
            AlertsDisplay.Off -> {
                Text(stringResource(R.string.alerts_off), style = MaterialTheme.typography.bodyMedium)
                TextButton(onClick = alerts.onTurnOn) { Text(stringResource(R.string.alerts_turn_on)) }
            }
            AlertsDisplay.Permission -> {
                Text(stringResource(R.string.alerts_permission), style = MaterialTheme.typography.bodyMedium)
                Row {
                    TextButton(onClick = alerts.onTurnOn) { Text(stringResource(R.string.alerts_turn_on)) }
                    TextButton(onClick = alerts.onTurnOff) { Text(stringResource(R.string.alerts_turn_off)) }
                }
            }
            AlertsDisplay.Denied -> {
                Text(stringResource(R.string.alerts_denied), style = MaterialTheme.typography.bodyMedium)
                Row {
                    TextButton(onClick = alerts.onOpenSettings) { Text(stringResource(R.string.alerts_open_settings)) }
                    TextButton(onClick = alerts.onTurnOff) { Text(stringResource(R.string.alerts_turn_off)) }
                }
            }
            AlertsDisplay.Pending, AlertsDisplay.On -> {
                val words = if (view == AlertsDisplay.On) R.string.alerts_on else R.string.alerts_pending
                Text(stringResource(words), style = MaterialTheme.typography.bodyMedium)
                TextButton(onClick = alerts.onTurnOff) { Text(stringResource(R.string.alerts_turn_off)) }
            }
            is AlertsDisplay.Unavailable -> {
                Text(stringResource(unavailableWords(view.reason)), style = MaterialTheme.typography.bodyMedium)
                // A build without a Firebase config has nothing to turn off.
                if (view.reason != PushUnavailable.NOT_CONFIGURED) {
                    Row {
                        if (view.retry) TextButton(onClick = alerts.onRetry) { Text(stringResource(R.string.alerts_retry)) }
                        TextButton(onClick = alerts.onTurnOff) { Text(stringResource(R.string.alerts_turn_off)) }
                    }
                }
            }
        }
    }
}

/** The fixed words for why alerts cannot be on. */
@StringRes
private fun unavailableWords(reason: PushUnavailable): Int =
    when (reason) {
        PushUnavailable.NOT_CONFIGURED -> R.string.alerts_unavailable
        PushUnavailable.NO_PLAY_SERVICES -> R.string.alerts_no_play_services
        PushUnavailable.TOKEN_FAILED -> R.string.alerts_token_failed
        PushUnavailable.REGISTRATION_REFUSED -> R.string.alerts_failed
        PushUnavailable.UNSUPPORTED -> R.string.alerts_unsupported
        PushUnavailable.TEARDOWN_FAILED -> R.string.alerts_teardown_failed
        PushUnavailable.STATE_NOT_SAVED -> R.string.alerts_state_not_saved
    }
