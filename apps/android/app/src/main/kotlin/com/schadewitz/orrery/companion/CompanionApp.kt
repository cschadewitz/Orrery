// The read-only shell: Attention, Runs and Connection, with run detail pushed on top.
package com.schadewitz.orrery.companion

import androidx.activity.compose.BackHandler
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.dp
import com.schadewitz.orrery.companion.state.CompanionRepository
import com.schadewitz.orrery.companion.state.FixturePlayback
import com.schadewitz.orrery.companion.state.attentionListing
import com.schadewitz.orrery.companion.state.connectionView
import com.schadewitz.orrery.companion.state.runDetail
import com.schadewitz.orrery.companion.state.runsListing
import com.schadewitz.orrery.companion.ui.AlertsExplanation
import com.schadewitz.orrery.companion.ui.AlertsStatus
import com.schadewitz.orrery.companion.ui.AlertsUi
import com.schadewitz.orrery.companion.ui.AttentionScreen
import com.schadewitz.orrery.companion.ui.CompanionTheme
import com.schadewitz.orrery.companion.ui.ConnectionScreen
import com.schadewitz.orrery.companion.ui.RunDetailScreen
import com.schadewitz.orrery.companion.ui.RunsScreen
import com.schadewitz.orrery.companion.ui.ScenarioPicker
import com.schadewitz.orrery.companion.wire.ConnectionState
import com.schadewitz.orrery.companion.wire.RunStatus
import com.schadewitz.orrery.companion.wire.presentation

/** The three top-level destinations of the read-only companion (#1846 maps the full inventory). */
enum class Destination(@param:StringRes val label: Int, val glyph: String) {
    ATTENTION(R.string.tab_attention, RunStatus.WAITING.presentation.glyph),
    RUNS(R.string.tab_runs, RunStatus.RUNNING.presentation.glyph),
    CONNECTION(R.string.tab_connection, ConnectionState.LIVE.presentation.glyph),
}

/**
 * The whole app. It renders [repository]'s state and can ask it for one thing, a read
 * ([CompanionRepository.refresh]). A paired phone may also forget its pairing ([onUnpair]), which
 * changes nothing on the daemon but removing this phone's alert address: the owner revokes the device there. Navigation is local: a destination, and at most one run
 * pushed on top of it, which Back pops.
 *
 * A paired phone also shows [alerts] (#1848). Each new [attentionRequest] (a tapped alert) opens
 * Attention; the read it needs is the activity's, with the phone's own credential.
 */
@Composable
fun CompanionApp(
    repository: CompanionRepository,
    onUnpair: (() -> Unit)? = null,
    alerts: AlertsUi? = null,
    attentionRequest: Int = 0,
) {
    val state by repository.state.collectAsState()
    val playback = repository as? FixturePlayback
    val scenario = playback?.scenario?.collectAsState()
    CompanionTheme {
        var current by rememberSaveable { mutableStateOf(Destination.ATTENTION) }
        var openRun by rememberSaveable { mutableStateOf<String?>(null) }
        BackHandler(enabled = openRun != null) { openRun = null }
        LaunchedEffect(attentionRequest) {
            if (attentionRequest > 0) {
                current = Destination.ATTENTION
                openRun = null
            }
        }
        Scaffold(
            bottomBar = {
                NavigationBar {
                    for (destination in Destination.entries) {
                        NavigationBarItem(
                            selected = destination == current && openRun == null,
                            onClick = {
                                current = destination
                                openRun = null
                            },
                            // The glyph decorates the label; a screen reader hears the label once.
                            icon = { Text(destination.glyph, modifier = Modifier.clearAndSetSemantics {}) },
                            label = { Text(stringResource(destination.label)) },
                        )
                    }
                }
            },
        ) { padding ->
            Column(modifier = Modifier.fillMaxSize().padding(padding)) {
                Banner(synthetic = state.synthetic)
                HorizontalDivider()
                val run = openRun
                when {
                    run != null -> {
                        TextButton(onClick = { openRun = null }, modifier = Modifier.padding(horizontal = 8.dp)) {
                            Text(stringResource(R.string.back))
                        }
                        RunDetailScreen(state.runDetail(run), onRetry = repository::refresh)
                    }
                    current == Destination.ATTENTION -> {
                        if (alerts != null) AlertsExplanation(alerts)
                        AttentionScreen(state.attentionListing(), onOpenRun = { openRun = it }, onRetry = repository::refresh)
                    }
                    current == Destination.RUNS ->
                        RunsScreen(state.runsListing(), onOpenRun = { openRun = it }, onRetry = repository::refresh)
                    else -> {
                        if (onUnpair != null) Unpair(onUnpair)
                        if (alerts != null) AlertsStatus(alerts)
                        ConnectionScreen(
                            state.connectionView(),
                            picker =
                                if (playback != null && scenario != null) {
                                    ScenarioPicker(playback.scenarios, scenario.value, playback::select)
                                } else {
                                    null
                                },
                            onRetry = repository::refresh,
                        )
                    }
                }
            }
        }
    }
}

/**
 * Forgetting the pairing cannot be undone from the phone, so it confirms in place: Keep first, then
 * the act itself. It clears the credential and the device key on this phone only.
 */
@Composable
private fun Unpair(onUnpair: () -> Unit) {
    var confirming by rememberSaveable { mutableStateOf(false) }
    Row(modifier = Modifier.padding(horizontal = 8.dp)) {
        if (confirming) {
            TextButton(onClick = { confirming = false }) { Text(stringResource(R.string.unpair_keep)) }
            TextButton(onClick = onUnpair) { Text(stringResource(R.string.unpair_confirm)) }
        } else {
            TextButton(onClick = { confirming = true }) { Text(stringResource(R.string.unpair)) }
        }
    }
}

/** Always visible: this app only reads, and fixture data is never passed off as a live daemon. */
@Composable
private fun Banner(synthetic: Boolean) {
    Surface(color = MaterialTheme.colorScheme.surfaceVariant, modifier = Modifier.fillMaxWidth()) {
        Column(modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp)) {
            Text(stringResource(R.string.view_only), style = MaterialTheme.typography.bodyMedium)
            if (synthetic) {
                Text(stringResource(R.string.synthetic_preview), style = MaterialTheme.typography.labelMedium)
            }
        }
    }
}
