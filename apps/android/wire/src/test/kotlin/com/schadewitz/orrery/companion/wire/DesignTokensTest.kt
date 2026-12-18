// The phone's colours are the design system's tokens, in both themes.
package com.schadewitz.orrery.companion.wire

import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

class DesignTokensTest {
    private fun parse(property: String): Map<String, JsonValue> =
        (StrictJson.parse(File(System.getProperty(property)).readBytes()) as JsonValue.Obj).members

    private val tokens: Map<String, Map<String, JsonValue>> =
        ((parse("orrery.design.tokens").getValue("color") as JsonValue.Obj).members.getValue("tokens") as JsonValue.Arr).items.associate {
            val members = (it as JsonValue.Obj).members
            (members.getValue("name") as JsonValue.Str).value to (members.getValue("value") as JsonValue.Obj).members
        }

    private val semantics = parse("orrery.design.semantics")

    /** tokens.json writes #rrggbb or #rrggbbaa; the phone holds 0xAARRGGBB. */
    private fun argb(hex: String): Long {
        val digits = hex.removePrefix("#")
        val rgb = digits.substring(0, 6)
        val alpha = if (digits.length == 8) digits.substring(6, 8) else "ff"
        return (alpha + rgb).toLong(16)
    }

    @Test
    fun `every colour token has the value tokens json gives it, in light and dark`() {
        for (token in ColorToken.entries) {
            val values = tokens[token.tokenName] ?: error("${token.tokenName} is not in tokens.json")
            assertEquals(argb((values.getValue("light") as JsonValue.Str).value), token.light, "${token.tokenName} light")
            assertEquals(argb((values.getValue("dark") as JsonValue.Str).value), token.dark, "${token.tokenName} dark")
            assertEquals(token.dark, token.argb(dark = true))
            assertEquals(token.light, token.argb(dark = false))
        }
    }

    @Test
    fun `token names are unique and opaque where a screen draws text`() {
        assertEquals(ColorToken.entries.size, ColorToken.entries.map { it.tokenName }.toSet().size)
        for (token in ColorToken.entries) {
            assertTrue(token.light ushr 24 == 0xffL && token.dark ushr 24 == 0xffL, "${token.tokenName} is translucent")
        }
    }

    private fun tone(group: String, key: String): Pair<String, String?> {
        val entry = ((semantics.getValue(group) as JsonValue.Obj).members.getValue(key) as JsonValue.Obj).members
        return (entry.getValue("fg") as JsonValue.Str).value to (entry["bg"] as? JsonValue.Str)?.value
    }

    @Test
    fun `each status is drawn in the tokens semantics json names`() {
        for (status in RunStatus.entries) {
            assertEquals(tone("runStatus", status.wire), status.tone.fg.tokenName to status.tone.bg?.tokenName, status.wire)
        }
        for (state in ConnectionState.entries) {
            assertEquals(tone("connectionState", state.wire), state.tone.fg.tokenName to state.tone.bg?.tokenName, state.wire)
        }
    }
}
