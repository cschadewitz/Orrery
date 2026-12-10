// The word and glyph for each status, from the design system's vocabulary.
package com.schadewitz.orrery.companion.wire

/**
 * A status is always shown as a glyph and a word, never as colour alone (docs/design/RULES.md).
 * The values mirror packages/design/semantics.json; a test compares them with that file, so a
 * change there fails here instead of leaving the phone with its own vocabulary.
 */
public data class StatusPresentation(val glyph: String, val word: String)

public val RunStatus.presentation: StatusPresentation
    get() =
        when (this) {
            RunStatus.RUNNING -> StatusPresentation("◐", "running")
            RunStatus.WAITING -> StatusPresentation("◆", "waiting")
            RunStatus.SUCCEEDED -> StatusPresentation("✓", "succeeded")
            RunStatus.FAILED -> StatusPresentation("✕", "failed")
            RunStatus.CANCELLED -> StatusPresentation("⊘", "cancelled")
            RunStatus.BLOCKED -> StatusPresentation("▣", "blocked")
            RunStatus.HELD -> StatusPresentation("⏸", "held")
            RunStatus.STALE -> StatusPresentation("◷", "stale")
        }

public val ConnectionState.presentation: StatusPresentation
    get() =
        when (this) {
            ConnectionState.LIVE -> StatusPresentation("●", "connected")
            ConnectionState.RECONNECTING -> StatusPresentation("◌", "reconnecting")
            ConnectionState.DISCONNECTED -> StatusPresentation("◷", "disconnected")
            ConnectionState.MISMATCH -> StatusPresentation("▣", "version mismatch")
        }
