// Alerts on this phone (#1848): an explicit Turn on / Not now after pairing, on every Android version
// (the system permission alone never turns alerts on), and a plain statement of whether alerts are on
// with the switch to turn them off or on again. The app works the same either way: it reads in the app.
package com.schadewitz.orrery.companion.ui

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
import com.schadewitz.orrery.companion.push.AlertsView

/** What the panel shows and what its buttons do. */
class AlertsUi(
    val view: AlertsView,
    /** The person's choice; on Android 13 and later followed by the system prompt. */
    val onTurnOn: () -> Unit,
    val onNotNow: () -> Unit,
    /** Withdraws this phone's address and stops Firebase; Turn on stays offered. */
    val onTurnOff: () -> Unit,
    val onOpenSettings: () -> Unit,
)

/** The explanation after pairing, on Attention, until Turn on or Not now is chosen. Nothing for any other state. */
@Composable
fun AlertsExplanation(alerts: AlertsUi) {
    if (alerts.view != AlertsView.EXPLAIN) return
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
        when (alerts.view) {
            AlertsView.EXPLAIN -> {
                Text(stringResource(R.string.alerts_explain), style = MaterialTheme.typography.bodyMedium)
                TextButton(onClick = alerts.onTurnOn) { Text(stringResource(R.string.alerts_turn_on)) }
            }
            AlertsView.OFF -> {
                Text(stringResource(R.string.alerts_off), style = MaterialTheme.typography.bodyMedium)
                TextButton(onClick = alerts.onTurnOn) { Text(stringResource(R.string.alerts_turn_on)) }
            }
            AlertsView.PERMISSION -> {
                Text(stringResource(R.string.alerts_permission), style = MaterialTheme.typography.bodyMedium)
                Row {
                    TextButton(onClick = alerts.onTurnOn) { Text(stringResource(R.string.alerts_turn_on)) }
                    TextButton(onClick = alerts.onTurnOff) { Text(stringResource(R.string.alerts_turn_off)) }
                }
            }
            AlertsView.DENIED -> {
                Text(stringResource(R.string.alerts_denied), style = MaterialTheme.typography.bodyMedium)
                Row {
                    TextButton(onClick = alerts.onOpenSettings) { Text(stringResource(R.string.alerts_open_settings)) }
                    TextButton(onClick = alerts.onTurnOff) { Text(stringResource(R.string.alerts_turn_off)) }
                }
            }
            AlertsView.ON, AlertsView.FAILED, AlertsView.UNSUPPORTED -> {
                val words =
                    when (alerts.view) {
                        AlertsView.FAILED -> R.string.alerts_failed
                        AlertsView.UNSUPPORTED -> R.string.alerts_unsupported
                        else -> R.string.alerts_on
                    }
                Text(stringResource(words), style = MaterialTheme.typography.bodyMedium)
                TextButton(onClick = alerts.onTurnOff) { Text(stringResource(R.string.alerts_turn_off)) }
            }
            AlertsView.UNAVAILABLE -> Text(stringResource(R.string.alerts_unavailable), style = MaterialTheme.typography.bodyMedium)
        }
    }
}
