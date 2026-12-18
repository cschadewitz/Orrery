// The read-only screens: Attention, Runs, run detail and Connection. None has a control that writes.
package com.schadewitz.orrery.companion.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import com.schadewitz.orrery.companion.R
import com.schadewitz.orrery.companion.state.Access
import com.schadewitz.orrery.companion.state.ConnectionView
import com.schadewitz.orrery.companion.state.Listing
import com.schadewitz.orrery.companion.state.RunDetailView
import com.schadewitz.orrery.companion.wire.ArtifactData
import com.schadewitz.orrery.companion.wire.ArtifactRef
import com.schadewitz.orrery.companion.wire.ArtifactState
import com.schadewitz.orrery.companion.wire.AttentionItem
import com.schadewitz.orrery.companion.wire.AttentionLifetime
import com.schadewitz.orrery.companion.wire.AttentionRow
import com.schadewitz.orrery.companion.wire.AttentionSource
import com.schadewitz.orrery.companion.wire.AttentionState
import com.schadewitz.orrery.companion.wire.Capability
import com.schadewitz.orrery.companion.wire.ColorToken
import com.schadewitz.orrery.companion.wire.Completeness
import com.schadewitz.orrery.companion.wire.ConnectionReason
import com.schadewitz.orrery.companion.wire.GenericAttentionItem
import com.schadewitz.orrery.companion.wire.OwnerAvailability
import com.schadewitz.orrery.companion.wire.RunSummary
import com.schadewitz.orrery.companion.wire.presentation
import com.schadewitz.orrery.companion.wire.tone

private val rowPadding = Modifier.padding(horizontal = 16.dp, vertical = 12.dp)

/**
 * One list screen in every state it can be in. Rows are drawn only for [Listing.Shown]; every
 * other state says why there are none, so a failed or denied read never looks like an empty one.
 */
@Composable
private fun <T> ListingScreen(
    listing: Listing<T>,
    loading: Int,
    empty: Int,
    unsupported: Int,
    onRetry: () -> Unit,
    key: (T) -> String,
    row: @Composable (T) -> Unit,
) {
    when (listing) {
        Listing.NotPaired -> NotPaired()
        is Listing.Blocked -> Notice(blockedText(listing.access), ColorToken.STATUS_BLOCKED)
        Listing.Unsupported -> Notice(stringResource(unsupported), ColorToken.INK_SECONDARY)
        Listing.Loading -> Notice(stringResource(loading), ColorToken.INK_SECONDARY)
        is Listing.NothingSaved -> {
            val failure = listing.failure
            when {
                listing.offline -> Notice(stringResource(R.string.offline_no_data), ColorToken.STATUS_STALE, onRetry = onRetry)
                failure != null ->
                    Notice(
                        failureText(failure),
                        ColorToken.STATUS_FAILED,
                        detail = stringResource(R.string.nothing_saved_failed),
                        onRetry = onRetry.takeIf { failure.retryable },
                    )
                else -> Notice(stringResource(loading), ColorToken.INK_SECONDARY)
            }
        }
        is Listing.Shown ->
            LazyColumn(modifier = Modifier.fillMaxSize()) {
                item { AgeNotice(listing.age, listing.asOf, listing.lastObserved, listing.failure, onRetry) }
                if (listing.partial) {
                    item {
                        Notice(
                            stringResource(R.string.partial_list),
                            ColorToken.INK_SECONDARY,
                            detail = pluralStringResource(R.plurals.rows_loaded, listing.items.size, listing.items.size),
                        )
                    }
                }
                if (listing.items.isEmpty()) {
                    item { Text(stringResource(empty), modifier = rowPadding) }
                }
                rows(listing.items, key, row)
            }
    }
}

private fun <T> LazyListScope.rows(items: List<T>, key: (T) -> String, row: @Composable (T) -> Unit) {
    // The index keeps keys unique even if a page repeats an id; the id keeps them stable.
    itemsIndexed(items, key = { index, item -> "$index/${key(item)}" }) { _, item ->
        row(item)
        HorizontalDivider()
    }
}

@Composable
private fun NotPaired() {
    Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Heading(stringResource(R.string.not_paired_title))
        Text(stringResource(R.string.not_paired_body), style = MaterialTheme.typography.bodyMedium)
    }
}

@Composable
fun AttentionScreen(listing: Listing<AttentionRow>, onOpenRun: (String) -> Unit, onRetry: () -> Unit) {
    ListingScreen(
        listing,
        loading = R.string.loading_attention,
        empty = R.string.empty_attention,
        unsupported = R.string.unsupported_attention,
        onRetry = onRetry,
        key = { it.runId },
    ) { row ->
        // One stop for TalkBack per row; opening it is a read, never an answer.
        Column(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .clickable(onClickLabel = stringResource(R.string.open_run), role = Role.Button) { onOpenRun(row.runId) }
                    .semantics(mergeDescendants = true) {}
                    .then(rowPadding),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            AttentionBody(row)
        }
    }
}

@Composable
private fun AttentionBody(row: AttentionRow) {
    Text(
        stringResource(
            when (row.lifetime) {
                AttentionLifetime.DURABLE -> R.string.lifetime_durable
                AttentionLifetime.LIVE -> R.string.lifetime_live
            },
        ) + ", " +
            stringResource(
                when (row.state) {
                    AttentionState.PENDING -> R.string.attention_pending
                    AttentionState.ANSWERED -> R.string.attention_answered
                    AttentionState.EXPIRED -> R.string.attention_expired
                },
            ),
        style = MaterialTheme.typography.labelLarge,
    )
    when (row) {
        is AttentionItem -> {
            Text(
                stringResource(
                    when (row.source) {
                        AttentionSource.GATE -> R.string.source_gate
                        AttentionSource.PERMISSION -> R.string.source_permission
                        AttentionSource.FAILURE -> R.string.source_failure
                    },
                ),
                style = MaterialTheme.typography.bodySmall,
            )
            // Literal text: nothing in a summary is rendered, linked or fetched.
            Text(row.summary, style = MaterialTheme.typography.bodyLarge)
            Text(
                stringResource(
                    when (row.owner) {
                        OwnerAvailability.AVAILABLE -> R.string.owner_available
                        OwnerAvailability.UNAVAILABLE -> R.string.owner_unavailable
                        OwnerAvailability.UNKNOWN -> R.string.owner_unknown
                    },
                ),
                style = MaterialTheme.typography.bodySmall,
            )
            Text(
                stringResource(
                    when (row.evidenceCompleteness) {
                        Completeness.COMPLETE -> R.string.evidence_complete
                        Completeness.TRUNCATED -> R.string.evidence_truncated
                        Completeness.OMITTED -> R.string.evidence_omitted
                    },
                ),
                style = MaterialTheme.typography.bodySmall,
            )
        }
        // A source this build does not know: no summary, no source name, only where to look.
        is GenericAttentionItem -> Text(stringResource(R.string.source_other), style = MaterialTheme.typography.bodyLarge)
    }
    Text(stringResource(R.string.review_on_desktop), style = MaterialTheme.typography.bodySmall)
}

@Composable
fun RunsScreen(listing: Listing<RunSummary>, onOpenRun: (String) -> Unit, onRetry: () -> Unit) {
    ListingScreen(
        listing,
        loading = R.string.loading_runs,
        empty = R.string.empty_runs,
        unsupported = R.string.unsupported_runs,
        onRetry = onRetry,
        key = { it.runId },
    ) { run ->
        Column(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .clickable(onClickLabel = stringResource(R.string.open_run), role = Role.Button) { onOpenRun(run.runId) }
                    .semantics(mergeDescendants = true) {}
                    .then(rowPadding),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            StatusLabel(run.status.presentation, run.status.tone)
            Text(run.title, style = MaterialTheme.typography.bodyLarge)
            Text(run.workflowId, style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace)
            Text(stringResource(R.string.updated_at, timeLabel(run.updatedAt)), style = MaterialTheme.typography.bodySmall)
        }
    }
}

/**
 * One run: its status, its pending decisions, its steps and its evidence. One vertical scroll
 * region with headings; no log, graph or editor. Evidence text is inert: shown as plain
 * characters, with no link detection, markup or fetch.
 */
@Composable
fun RunDetailScreen(view: RunDetailView, onRetry: () -> Unit) {
    when (view) {
        is RunDetailView.Unavailable ->
            when (val listing = view.listing) {
                is Listing.Blocked -> Notice(blockedText(listing.access), ColorToken.STATUS_BLOCKED)
                Listing.NotPaired -> NotPaired()
                else -> Notice(stringResource(R.string.run_unavailable), ColorToken.INK_SECONDARY, onRetry = onRetry)
            }
        is RunDetailView.Shown -> {
            val run = view.run
            Column(modifier = Modifier.fillMaxSize().verticalScroll(rememberScrollState())) {
                AgeNotice(view.age, view.asOf, view.asOf, view.failure, onRetry)
                Column(modifier = Modifier.padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(run.title, style = MaterialTheme.typography.titleLarge, modifier = Modifier.semantics { heading() })
                    StatusLabel(run.status.presentation, run.status.tone)
                    Text(run.workflowId, style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace)
                    Text(stringResource(R.string.updated_at, timeLabel(run.updatedAt)), style = MaterialTheme.typography.bodySmall)

                    if (view.pending.isNotEmpty()) {
                        Heading(stringResource(R.string.heading_pending))
                        for (row in view.pending) {
                            Column(modifier = Modifier.semantics(mergeDescendants = true) {}) { AttentionBody(row) }
                        }
                    }

                    Heading(stringResource(R.string.heading_steps))
                    CompletenessNotice(run.stepsCompleteness, run.steps.isEmpty(), R.string.steps_none, R.string.steps_truncated, R.string.steps_omitted)
                    for (step in run.steps) {
                        Row(
                            modifier = Modifier.semantics(mergeDescendants = true) {},
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            StatusLabel(step.status.presentation, step.status.tone)
                            Text(step.nodeId, style = MaterialTheme.typography.bodyMedium, fontFamily = FontFamily.Monospace)
                        }
                    }

                    Heading(stringResource(R.string.heading_evidence))
                    CompletenessNotice(
                        run.artifactsCompleteness,
                        run.artifacts.isEmpty(),
                        R.string.evidence_none,
                        R.string.evidence_list_truncated,
                        R.string.evidence_list_omitted,
                    )
                    for ((ref, artifact) in view.evidence) Evidence(ref, artifact)
                }
            }
        }
    }
}

/** A nested list's completeness, stated on its own: an omitted list is never "none". */
@Composable
private fun CompletenessNotice(completeness: Completeness, empty: Boolean, none: Int, truncated: Int, omitted: Int) {
    val text =
        when (completeness) {
            Completeness.COMPLETE -> if (empty) none else return
            Completeness.TRUNCATED -> truncated
            Completeness.OMITTED -> omitted
        }
    Text(stringResource(text), style = MaterialTheme.typography.bodySmall)
}

@Composable
private fun Evidence(ref: ArtifactRef, artifact: ArtifactData?) {
    Column(modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Text(ref.artifactId, style = MaterialTheme.typography.labelMedium, fontFamily = FontFamily.Monospace)
        val omission =
            when (artifact?.state) {
                null -> R.string.artifact_not_read
                ArtifactState.AVAILABLE -> null
                ArtifactState.REDACTED -> R.string.artifact_redacted
                ArtifactState.MISSING -> R.string.artifact_missing
                ArtifactState.BINARY -> R.string.artifact_binary
                ArtifactState.TOO_LARGE -> R.string.artifact_too_large
            }
        if (omission != null) Text(stringResource(omission), style = MaterialTheme.typography.bodySmall)
        val text = artifact?.text
        if (text != null) {
            // A plain Text: no AnnotatedString, no link annotation, no markup, no image loading.
            Text(text, style = MaterialTheme.typography.bodyMedium, fontFamily = FontFamily.Monospace)
            if (artifact?.truncated == true) Text(stringResource(R.string.artifact_truncated), style = MaterialTheme.typography.bodySmall)
        }
    }
}

/** Optional fixture controls for the Connection screen: present only in a playback build. */
class ScenarioPicker(val scenarios: List<String>, val selected: String, val onSelect: (String) -> Unit)

@Composable
fun ConnectionScreen(view: ConnectionView, picker: ScenarioPicker?, onRetry: () -> Unit) {
    Column(
        modifier = Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (!view.paired) {
            NotPaired()
            return@Column
        }
        val connection = view.connection
        if (connection == null) {
            Text(stringResource(R.string.connection_no_report), style = MaterialTheme.typography.bodyMedium)
        } else {
            StatusLabel(connection.state.presentation, connection.state.tone)
            reasonText(connection.reason)?.let { Text(it, style = MaterialTheme.typography.bodyMedium) }
            val lastRead = connection.lastSuccessAt
            Text(
                if (lastRead == null) stringResource(R.string.connection_no_read) else stringResource(R.string.connection_last_read, timeLabel(lastRead)),
                style = MaterialTheme.typography.bodyMedium,
            )
        }
        if (view.access != Access.OPEN) {
            Notice(blockedText(view.access), ColorToken.STATUS_BLOCKED)
        }
        view.failure?.let { Notice(failureText(it), ColorToken.STATUS_FAILED, onRetry = onRetry.takeIf { _ -> it.retryable }) }

        val session = view.session
        if (session == null) {
            Text(stringResource(R.string.connection_no_session), style = MaterialTheme.typography.bodyMedium)
        } else {
            Text(stringResource(R.string.connection_person, session.context.principalId), style = MaterialTheme.typography.bodyMedium)
            Text(stringResource(R.string.connection_phone, session.context.enrollmentId), style = MaterialTheme.typography.bodyMedium)
            Text(stringResource(R.string.connection_schema, session.schema.major, session.schema.minor), style = MaterialTheme.typography.bodyMedium)
            Text(stringResource(R.string.connection_protocol, session.protocol.major, session.protocol.minor), style = MaterialTheme.typography.bodyMedium)
            Heading(stringResource(R.string.connection_reads))
            for (capability in view.capabilities) {
                Text(
                    stringResource(
                        when (capability) {
                            Capability.RUNS -> R.string.capability_runs
                            Capability.ATTENTION -> R.string.capability_attention
                            Capability.ARTIFACT -> R.string.capability_artifact
                            Capability.WATCH -> R.string.capability_watch
                        },
                    ),
                    style = MaterialTheme.typography.bodyMedium,
                )
            }
        }

        if (picker != null) {
            Heading(stringResource(R.string.scenario_heading))
            Text(stringResource(R.string.scenario_note), style = MaterialTheme.typography.bodySmall)
            Column(modifier = Modifier.selectableGroup()) {
                for (scenario in picker.scenarios) {
                    Row(
                        modifier =
                            Modifier
                                .fillMaxWidth()
                                .selectable(selected = scenario == picker.selected, role = Role.RadioButton) { picker.onSelect(scenario) }
                                .padding(vertical = 8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        RadioButton(selected = scenario == picker.selected, onClick = null)
                        Text(scenario, style = MaterialTheme.typography.bodyMedium, fontFamily = FontFamily.Monospace)
                    }
                }
            }
        }
    }
}

@Composable
private fun reasonText(reason: ConnectionReason): String? =
    when (reason) {
        ConnectionReason.NONE -> null
        ConnectionReason.OFFLINE -> stringResource(R.string.reason_offline)
        ConnectionReason.RECOVERING -> stringResource(R.string.reason_recovering)
        ConnectionReason.EXPIRED_CACHE -> stringResource(R.string.reason_expired_cache)
        ConnectionReason.PROTOCOL -> stringResource(R.string.reason_protocol)
        ConnectionReason.DENIED -> stringResource(R.string.reason_denied)
        ConnectionReason.UNAVAILABLE -> stringResource(R.string.reason_unavailable)
    }
