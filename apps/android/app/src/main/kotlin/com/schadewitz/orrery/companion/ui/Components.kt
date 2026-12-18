// The small pieces every screen shares: a status, a notice, a heading and a time.
package com.schadewitz.orrery.companion.ui

import androidx.compose.foundation.background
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
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.schadewitz.orrery.companion.R
import com.schadewitz.orrery.companion.state.Access
import com.schadewitz.orrery.companion.state.DataAge
import com.schadewitz.orrery.companion.state.Failure
import com.schadewitz.orrery.companion.state.FailureKind
import com.schadewitz.orrery.companion.state.absoluteTime
import com.schadewitz.orrery.companion.wire.ColorToken
import com.schadewitz.orrery.companion.wire.StatusPresentation
import com.schadewitz.orrery.companion.wire.Tone
import java.time.Instant
import java.time.ZoneId

/**
 * A glyph and a word, always both, in the status's tone (docs/design/RULES.md rule 3). The glyph
 * is silent to TalkBack; the word is what is read aloud. As wide as its text, never sized here.
 */
@Composable
fun StatusLabel(presentation: StatusPresentation, tone: Tone, modifier: Modifier = Modifier) {
    val fg = tone.fg.color()
    val chip = tone.bg?.let { Modifier.background(it.color(), MaterialTheme.shapes.small) } ?: Modifier
    Row(
        modifier = modifier.then(chip).padding(horizontal = 6.dp, vertical = 2.dp),
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(presentation.glyph, color = fg, style = MaterialTheme.typography.labelLarge, modifier = Modifier.clearAndSetSemantics {})
        Text(presentation.word, color = fg, style = MaterialTheme.typography.labelLarge, maxLines = 1)
    }
}

/** A section heading TalkBack can jump between. */
@Composable
fun Heading(text: String, modifier: Modifier = Modifier) {
    Text(
        text,
        style = MaterialTheme.typography.titleMedium,
        modifier = modifier.semantics { heading() }.padding(top = 8.dp),
    )
}

/** The server's observation time, absolute, in this device's zone and locale. */
@Composable
fun timeLabel(instant: Instant): String {
    val locale = LocalConfiguration.current.locales[0]
    return absoluteTime(instant, ZoneId.systemDefault(), locale)
}

/**
 * A state the reader must not miss: offline, stale, failed, blocked. It is announced once when it
 * appears (a polite live region), never on every refresh. Words carry the meaning; the tone only
 * repeats it.
 */
@Composable
fun Notice(
    text: String,
    tone: ColorToken,
    modifier: Modifier = Modifier,
    detail: String? = null,
    onRetry: (() -> Unit)? = null,
) {
    Surface(
        color = MaterialTheme.colorScheme.surfaceVariant,
        modifier = modifier.fillMaxWidth().semantics { liveRegion = LiveRegionMode.Polite },
    ) {
        Column(modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(text, color = tone.color(), style = MaterialTheme.typography.bodyMedium)
            if (detail != null) Text(detail, style = MaterialTheme.typography.bodySmall)
            if (onRetry != null) {
                // A retry is a read, the one remote action this app has.
                TextButton(onClick = onRetry) { Text(stringResource(R.string.read_again)) }
            }
        }
    }
}

/** How old the rows below are, in words; null when they are current and nothing failed. */
@Composable
fun AgeNotice(age: DataAge, asOf: Instant, lastObserved: Instant, failure: Failure?, onRetry: () -> Unit) {
    when {
        failure != null ->
            Notice(
                failureText(failure),
                ColorToken.STATUS_FAILED,
                detail = stringResource(R.string.failure_kept) + " " + stringResource(R.string.stale_last_observed, timeLabel(lastObserved)),
                onRetry = onRetry,
            )
        age == DataAge.OFFLINE ->
            Notice(stringResource(R.string.offline_last_observed, timeLabel(lastObserved)), ColorToken.STATUS_STALE, onRetry = onRetry)
        age == DataAge.STALE ->
            Notice(stringResource(R.string.stale_last_observed, timeLabel(lastObserved)), ColorToken.STATUS_STALE, onRetry = onRetry)
        else ->
            Text(
                stringResource(R.string.current_as_of, timeLabel(asOf)),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
            )
    }
}

@Composable
fun failureText(failure: Failure): String =
    stringResource(
        when (failure.kind) {
            FailureKind.UNAVAILABLE -> R.string.failure_unavailable
            FailureKind.MALFORMED -> R.string.failure_malformed
            FailureKind.TOO_LARGE -> R.string.failure_too_large
            FailureKind.CAPABILITY_MISSING -> R.string.failure_capability
            FailureKind.INCOMPATIBLE -> R.string.failure_incompatible
        },
    )

@Composable
fun blockedText(access: Access): String =
    stringResource(
        when (access) {
            Access.REVOKED -> R.string.blocked_revoked
            Access.DENIED -> R.string.blocked_denied
            Access.IDENTITY_MISMATCH, Access.OPEN -> R.string.blocked_identity
        },
    )
