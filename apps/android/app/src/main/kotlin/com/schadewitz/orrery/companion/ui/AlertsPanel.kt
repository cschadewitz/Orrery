// Alerts on this phone (#1848): the one-time explanation before the system's permission prompt, and
// a plain statement of whether alerts are on. The app works the same either way: it reads in the app.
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
    val onAllow: () -> Unit,
    val onNotNow: () -> Unit,
    val onOpenSettings: () -> Unit,
)

/** The explanation, shown on Attention until it is answered once. Nothing for any other state. */
@Composable
fun AlertsExplanation(alerts: AlertsUi) {
    if (alerts.view != AlertsView.EXPLAIN) return
    Surface(color = MaterialTheme.colorScheme.surfaceVariant, modifier = Modifier.fillMaxWidth()) {
        Column(modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Heading(stringResource(R.string.alerts_heading))
            Text(stringResource(R.string.alerts_explain), style = MaterialTheme.typography.bodyMedium)
            Row {
                TextButton(onClick = alerts.onAllow) { Text(stringResource(R.string.alerts_allow)) }
                TextButton(onClick = alerts.onNotNow) { Text(stringResource(R.string.alerts_not_now)) }
            }
        }
    }
}

/** Whether alerts are on, on Connection, with the way to turn them on when they are off. */
@Composable
fun AlertsStatus(alerts: AlertsUi) {
    Column(modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Heading(stringResource(R.string.alerts_heading))
        when (alerts.view) {
            AlertsView.EXPLAIN -> {
                Text(stringResource(R.string.alerts_explain), style = MaterialTheme.typography.bodyMedium)
                TextButton(onClick = alerts.onAllow) { Text(stringResource(R.string.alerts_allow)) }
            }
            AlertsView.DENIED -> {
                Text(stringResource(R.string.alerts_denied), style = MaterialTheme.typography.bodyMedium)
                TextButton(onClick = alerts.onOpenSettings) { Text(stringResource(R.string.alerts_open_settings)) }
            }
            AlertsView.ON -> Text(stringResource(R.string.alerts_on), style = MaterialTheme.typography.bodyMedium)
            AlertsView.FAILED -> Text(stringResource(R.string.alerts_failed), style = MaterialTheme.typography.bodyMedium)
            AlertsView.UNSUPPORTED -> Text(stringResource(R.string.alerts_unsupported), style = MaterialTheme.typography.bodyMedium)
            AlertsView.UNAVAILABLE -> Text(stringResource(R.string.alerts_unavailable), style = MaterialTheme.typography.bodyMedium)
        }
    }
}
