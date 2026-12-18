// The design system's colour tokens that the phone uses, and the tone of each status.
package com.schadewitz.orrery.companion.wire

/**
 * Colour tokens from packages/design/tokens.json, by their semantic name, with the light (Paper)
 * and dark (Ink) value of each as 0xAARRGGBB. Screens take colours only from here, never as a
 * literal (docs/design/RULES.md rule 1); a test compares every value with tokens.json, so a change
 * there fails here instead of leaving the phone on an old palette.
 *
 * Only the tokens a phone screen uses are listed. A new one is added here and in that test's
 * expectations together, never as a literal in a screen.
 */
public enum class ColorToken(public val tokenName: String, public val light: Long, public val dark: Long) {
    SURFACE_CANVAS("surface-canvas", light = 0xFFF2EFE9L, dark = 0xFF131210L),
    SURFACE_BASE("surface-base", light = 0xFFFAF8F4L, dark = 0xFF1A1815L),
    SURFACE_RAISED("surface-raised", light = 0xFFFFFFFFL, dark = 0xFF221F1BL),
    SURFACE_SUNKEN("surface-sunken", light = 0xFFEAE6DEL, dark = 0xFF100F0DL),
    SURFACE_SELECTED("surface-selected", light = 0xFFDFEBE9L, dark = 0xFF14302EL),
    BORDER_HAIRLINE("border-hairline", light = 0xFFE4DFD5L, dark = 0xFF272420L),
    BORDER_CONTROL("border-control", light = 0xFF857E6FL, dark = 0xFF7D7669L),
    BORDER_STRONG("border-strong", light = 0xFF635C4FL, dark = 0xFF9C9588L),
    BORDER_FOCUS("border-focus", light = 0xFF0B6A63L, dark = 0xFF58C2B4L),
    INK_PRIMARY("ink-primary", light = 0xFF1E1B16L, dark = 0xFFF2EFE9L),
    INK_SECONDARY("ink-secondary", light = 0xFF5A544AL, dark = 0xFFA9A296L),
    INK_TERTIARY("ink-tertiary", light = 0xFF6B6458L, dark = 0xFF969083L),
    INK_INVERSE("ink-inverse", light = 0xFFFAF8F4L, dark = 0xFF17150FL),
    ACCENT("accent", light = 0xFF0B6A63L, dark = 0xFF58C2B4L),
    ACCENT_SUBTLE("accent-subtle", light = 0xFFDCEBE9L, dark = 0xFF10302DL),
    ON_ACCENT("on-accent", light = 0xFFF7FBFAL, dark = 0xFF08211FL),
    STATUS_RUNNING("status-running", light = 0xFF1A5FB4L, dark = 0xFF74B1F0L),
    STATUS_RUNNING_BG("status-running-bg", light = 0xFFE3EDFBL, dark = 0xFF16283FL),
    STATUS_WAITING("status-waiting", light = 0xFF8A5000L, dark = 0xFFF0B757L),
    STATUS_WAITING_BG("status-waiting-bg", light = 0xFFF8EEDBL, dark = 0xFF33260FL),
    STATUS_SUCCEEDED("status-succeeded", light = 0xFF1D6B3FL, dark = 0xFF6CC08AL),
    STATUS_SUCCEEDED_BG("status-succeeded-bg", light = 0xFFE2F0E7L, dark = 0xFF17301FL),
    STATUS_FAILED("status-failed", light = 0xFFA32A24L, dark = 0xFFF08A80L),
    STATUS_FAILED_BG("status-failed-bg", light = 0xFFFAE7E5L, dark = 0xFF38201DL),
    STATUS_CANCELLED("status-cancelled", light = 0xFF665F55L, dark = 0xFF948D81L),
    STATUS_CANCELLED_BG("status-cancelled-bg", light = 0xFFEEECE7L, dark = 0xFF2A2721L),
    STATUS_BLOCKED("status-blocked", light = 0xFF7A3AA8L, dark = 0xFFC09BEEL),
    STATUS_BLOCKED_BG("status-blocked-bg", light = 0xFFF0E8F9L, dark = 0xFF2A1F3AL),
    STATUS_HELD("status-held", light = 0xFF4D6373L, dark = 0xFF9FB8C9L),
    STATUS_HELD_BG("status-held-bg", light = 0xFFE8EEF2L, dark = 0xFF1E2930L),
    STATUS_STALE("status-stale", light = 0xFF6A6357L, dark = 0xFF9A9384L),
    STATUS_STALE_BG("status-stale-bg", light = 0xFFEDEAE4L, dark = 0xFF262420L),
    ;

    /** The value in the given theme. */
    public fun argb(dark: Boolean): Long = if (dark) this.dark else light
}

/** The colours a status is drawn in: its word and glyph in [fg], on [bg] where it has one. */
public data class Tone(val fg: ColorToken, val bg: ColorToken?)

/** From `runStatus` in packages/design/semantics.json (`fg` and `bg`). */
public val RunStatus.tone: Tone
    get() =
        when (this) {
            RunStatus.RUNNING -> Tone(ColorToken.STATUS_RUNNING, ColorToken.STATUS_RUNNING_BG)
            RunStatus.WAITING -> Tone(ColorToken.STATUS_WAITING, ColorToken.STATUS_WAITING_BG)
            RunStatus.SUCCEEDED -> Tone(ColorToken.STATUS_SUCCEEDED, ColorToken.STATUS_SUCCEEDED_BG)
            RunStatus.FAILED -> Tone(ColorToken.STATUS_FAILED, ColorToken.STATUS_FAILED_BG)
            RunStatus.CANCELLED -> Tone(ColorToken.STATUS_CANCELLED, ColorToken.STATUS_CANCELLED_BG)
            RunStatus.BLOCKED -> Tone(ColorToken.STATUS_BLOCKED, ColorToken.STATUS_BLOCKED_BG)
            RunStatus.HELD -> Tone(ColorToken.STATUS_HELD, ColorToken.STATUS_HELD_BG)
            RunStatus.STALE -> Tone(ColorToken.STATUS_STALE, ColorToken.STATUS_STALE_BG)
        }

/** From `connectionState` in packages/design/semantics.json, which gives a foreground only. */
public val ConnectionState.tone: Tone
    get() =
        when (this) {
            ConnectionState.LIVE -> Tone(ColorToken.STATUS_SUCCEEDED, null)
            ConnectionState.RECONNECTING -> Tone(ColorToken.STATUS_WAITING, null)
            ConnectionState.DISCONNECTED -> Tone(ColorToken.STATUS_STALE, null)
            ConnectionState.MISMATCH -> Tone(ColorToken.STATUS_BLOCKED, null)
        }
