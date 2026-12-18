// Light (Paper) and dark (Ink) from the design system's colour tokens; no literal colour here.
package com.schadewitz.orrery.companion.ui

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import com.schadewitz.orrery.companion.wire.ColorToken

private val LocalDarkTheme = staticCompositionLocalOf { false }

/** A token's colour in the current theme. Screens take every colour through this. */
@Composable
@ReadOnlyComposable
fun ColorToken.color(): Color = Color(argb(LocalDarkTheme.current))

/**
 * Material 3 roles mapped onto the token set (packages/design/tokens.json). The mapping is the
 * phone's: which token plays `primary` or `surfaceVariant` is decided here once, so no screen
 * names a Material role for a colour the tokens already give a meaning to (a status, an ink).
 */
@Composable
fun CompanionTheme(dark: Boolean = isSystemInDarkTheme(), content: @Composable () -> Unit) {
    fun c(token: ColorToken) = Color(token.argb(dark))
    val scheme =
        if (dark) {
            darkColorScheme(
                primary = c(ColorToken.ACCENT),
                onPrimary = c(ColorToken.ON_ACCENT),
                primaryContainer = c(ColorToken.ACCENT_SUBTLE),
                onPrimaryContainer = c(ColorToken.INK_PRIMARY),
                secondaryContainer = c(ColorToken.SURFACE_SELECTED),
                onSecondaryContainer = c(ColorToken.INK_PRIMARY),
                background = c(ColorToken.SURFACE_CANVAS),
                onBackground = c(ColorToken.INK_PRIMARY),
                surface = c(ColorToken.SURFACE_BASE),
                onSurface = c(ColorToken.INK_PRIMARY),
                surfaceVariant = c(ColorToken.SURFACE_SUNKEN),
                onSurfaceVariant = c(ColorToken.INK_SECONDARY),
                surfaceContainer = c(ColorToken.SURFACE_RAISED),
                outline = c(ColorToken.BORDER_CONTROL),
                outlineVariant = c(ColorToken.BORDER_HAIRLINE),
                error = c(ColorToken.STATUS_FAILED),
                onError = c(ColorToken.INK_INVERSE),
                errorContainer = c(ColorToken.STATUS_FAILED_BG),
                onErrorContainer = c(ColorToken.INK_PRIMARY),
            )
        } else {
            lightColorScheme(
                primary = c(ColorToken.ACCENT),
                onPrimary = c(ColorToken.ON_ACCENT),
                primaryContainer = c(ColorToken.ACCENT_SUBTLE),
                onPrimaryContainer = c(ColorToken.INK_PRIMARY),
                secondaryContainer = c(ColorToken.SURFACE_SELECTED),
                onSecondaryContainer = c(ColorToken.INK_PRIMARY),
                background = c(ColorToken.SURFACE_CANVAS),
                onBackground = c(ColorToken.INK_PRIMARY),
                surface = c(ColorToken.SURFACE_BASE),
                onSurface = c(ColorToken.INK_PRIMARY),
                surfaceVariant = c(ColorToken.SURFACE_SUNKEN),
                onSurfaceVariant = c(ColorToken.INK_SECONDARY),
                surfaceContainer = c(ColorToken.SURFACE_RAISED),
                outline = c(ColorToken.BORDER_CONTROL),
                outlineVariant = c(ColorToken.BORDER_HAIRLINE),
                error = c(ColorToken.STATUS_FAILED),
                onError = c(ColorToken.INK_INVERSE),
                errorContainer = c(ColorToken.STATUS_FAILED_BG),
                onErrorContainer = c(ColorToken.INK_PRIMARY),
            )
        }
    CompositionLocalProvider(LocalDarkTheme provides dark) {
        MaterialTheme(colorScheme = scheme, content = content)
    }
}
