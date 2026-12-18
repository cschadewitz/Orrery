// The status and connection words are the design system's, not this module's.
package com.schadewitz.orrery.companion.wire

import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals

class VocabularyTest {
    private val semantics =
        (StrictJson.parse(File(System.getProperty("orrery.design.semantics")).readBytes()) as JsonValue.Obj).members

    private fun keys(name: String): List<String> = (semantics.getValue(name) as JsonValue.Obj).members.keys.toList()

    @Test
    fun `run statuses are exactly the design system's eight, in its order`() {
        assertEquals(keys("runStatus"), RunStatus.entries.map { it.wire })
    }

    @Test
    fun `connection states are the design system's, without desktop file mode`() {
        assertEquals(keys("connectionState") - "file", ConnectionState.entries.map { it.wire })
    }

    private fun presentation(group: String, key: String): StatusPresentation {
        val entry = ((semantics.getValue(group) as JsonValue.Obj).members.getValue(key) as JsonValue.Obj).members
        return StatusPresentation((entry.getValue("glyph") as JsonValue.Str).value, (entry.getValue("word") as JsonValue.Str).value)
    }

    @Test
    fun `each status has the design system's glyph and word`() {
        for (status in RunStatus.entries) assertEquals(presentation("runStatus", status.wire), status.presentation)
        for (state in ConnectionState.entries) assertEquals(presentation("connectionState", state.wire), state.presentation)
    }
}
