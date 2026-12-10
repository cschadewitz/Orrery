// The read-only shell: Attention, Runs and Connection over one model, with no control that writes.
package com.schadewitz.orrery.companion

import androidx.annotation.StringRes
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import com.schadewitz.orrery.companion.wire.ApprovalLifetime
import com.schadewitz.orrery.companion.wire.ApprovalStatus
import com.schadewitz.orrery.companion.wire.ApprovalSummary
import com.schadewitz.orrery.companion.wire.ConnectionState
import com.schadewitz.orrery.companion.wire.RunStatus
import com.schadewitz.orrery.companion.wire.RunSummary
import com.schadewitz.orrery.companion.wire.StatusPresentation
import com.schadewitz.orrery.companion.wire.presentation

/** The three top-level destinations of the read-only companion (#1846 maps the full inventory). */
enum class Destination(@StringRes val label: Int, val glyph: String) {
    ATTENTION(R.string.tab_attention, RunStatus.WAITING.presentation.glyph),
    RUNS(R.string.tab_runs, RunStatus.RUNNING.presentation.glyph),
    CONNECTION(R.string.tab_connection, ConnectionState.LIVE.presentation.glyph),
}

/**
 * @param preview fixture playback, or null when this build has nothing it may show.
 */
@Composable
fun CompanionApp(preview: PreviewModel?) {
    // Material's own schemes for now: the token-generated theme is #1846. No literal colour here.
    MaterialTheme(colorScheme = if (isSystemInDarkTheme()) darkColorScheme() else lightColorScheme()) {
        var current by rememberSaveable { mutableStateOf(Destination.ATTENTION) }
        Scaffold(
            bottomBar = {
                NavigationBar {
                    for (destination in Destination.entries) {
                        NavigationBarItem(
                            selected = destination == current,
                            onClick = { current = destination },
                            // The glyph decorates the label; a screen reader hears the label once.
                            icon = { Text(destination.glyph, modifier = Modifier.clearAndSetSemantics {}) },
                            label = { Text(stringResource(destination.label)) },
                        )
                    }
                }
            },
        ) { padding ->
            Column(modifier = Modifier.fillMaxSize().padding(padding)) {
                Banner(synthetic = preview != null)
                HorizontalDivider()
                if (preview == null) {
                    NotPaired()
                } else {
                    when (current) {
                        Destination.ATTENTION -> Attention(preview.pending)
                        Destination.RUNS -> Runs(preview.runs)
                        Destination.CONNECTION -> Connection(preview)
                    }
                }
            }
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

@Composable
private fun NotPaired() {
    Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            stringResource(R.string.not_paired_title),
            style = MaterialTheme.typography.titleMedium,
            modifier = Modifier.semantics { heading() },
        )
        Text(stringResource(R.string.not_paired_body), style = MaterialTheme.typography.bodyMedium)
    }
}

/** A glyph and a word, always both. The glyph is silent; the word is what is read aloud. */
@Composable
private fun Status(presentation: StatusPresentation) {
    Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(presentation.glyph, style = MaterialTheme.typography.labelLarge, modifier = Modifier.clearAndSetSemantics {})
        Text(presentation.word, style = MaterialTheme.typography.labelLarge)
    }
}

@Composable
private fun Attention(pending: List<ApprovalSummary>) {
    if (pending.isEmpty()) {
        Text(stringResource(R.string.empty_attention), modifier = Modifier.padding(16.dp))
        return
    }
    LazyColumn(modifier = Modifier.fillMaxSize()) {
        items(pending, key = { it.requestId }) { approval ->
            Column(
                modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Text(
                    stringResource(
                        when (approval.lifetime) {
                            ApprovalLifetime.DURABLE -> R.string.lifetime_durable
                            ApprovalLifetime.LIVE -> R.string.lifetime_live
                        },
                    ) + " · " +
                        stringResource(
                            when (approval.status) {
                                ApprovalStatus.PENDING -> R.string.approval_pending
                                ApprovalStatus.ANSWERED -> R.string.approval_answered
                                ApprovalStatus.EXPIRED -> R.string.approval_expired
                            },
                        ),
                    style = MaterialTheme.typography.labelLarge,
                )
                // Literal text: nothing in a summary is rendered, linked or fetched.
                Text(approval.summary, style = MaterialTheme.typography.bodyLarge)
                Text(stringResource(R.string.review_on_desktop), style = MaterialTheme.typography.bodySmall)
            }
            HorizontalDivider()
        }
    }
}

@Composable
private fun Runs(runs: List<RunSummary>) {
    if (runs.isEmpty()) {
        Text(stringResource(R.string.empty_runs), modifier = Modifier.padding(16.dp))
        return
    }
    LazyColumn(modifier = Modifier.fillMaxSize()) {
        items(runs, key = { it.id }) { run ->
            Column(
                modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Status(run.status.presentation)
                Text(run.title, style = MaterialTheme.typography.bodyLarge)
                Text(run.workflowId, style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace)
            }
            HorizontalDivider()
        }
    }
}

@Composable
private fun Connection(model: PreviewModel) {
    Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        model.connection?.let { Status(it.state.presentation) }
        val lastRead = model.connection?.lastSuccessAt
        Text(
            if (lastRead == null) {
                stringResource(R.string.connection_no_read)
            } else {
                // An absolute time with its zone; a relative "just now" would go stale on screen.
                stringResource(R.string.connection_last_read, lastRead.toString())
            },
            style = MaterialTheme.typography.bodyMedium,
        )
        Text(
            stringResource(R.string.connection_schema, model.schema.major, model.schema.minor),
            style = MaterialTheme.typography.bodyMedium,
        )
        Text(
            stringResource(R.string.connection_protocol, model.protocol.major, model.protocol.minor),
            style = MaterialTheme.typography.bodyMedium,
        )
    }
}
