// Waiting for a Forget to finish, or offering to run it again after it failed.
package com.schadewitz.orrery.companion.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import com.schadewitz.orrery.companion.R
import com.schadewitz.orrery.companion.client.ForgetState
import com.schadewitz.orrery.companion.wire.ColorToken

/**
 * Shown while a Forget has not succeeded: the window neither reads the credential nor offers
 * pairing. A failed Forget says so and offers [onRetry]; it never moves on by itself.
 */
@Composable
fun ForgetScreen(state: ForgetState, onRetry: () -> Unit) {
    Column(
        modifier = Modifier.fillMaxSize().padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Heading(stringResource(R.string.forget_title))
        when (state) {
            is ForgetState.Failed -> {
                Notice(stringResource(R.string.forget_failed), ColorToken.STATUS_FAILED)
                Button(onClick = onRetry) { Text(stringResource(R.string.forget_retry)) }
            }
            // Idle is shown only for the moment before the window moves on.
            ForgetState.Forgetting, ForgetState.Idle ->
                Text(
                    stringResource(R.string.forget_waiting),
                    style = MaterialTheme.typography.bodyMedium,
                    modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                )
        }
    }
}
