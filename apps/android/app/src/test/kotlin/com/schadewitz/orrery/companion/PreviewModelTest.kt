// The shell's model is built only from accepted packets that belong to the session.
package com.schadewitz.orrery.companion

import com.schadewitz.orrery.companion.wire.ApprovalStatus
import com.schadewitz.orrery.companion.wire.ConnectionState
import com.schadewitz.orrery.companion.wire.Decoded
import com.schadewitz.orrery.companion.wire.IdentityVerdict
import com.schadewitz.orrery.companion.wire.PacketDecoder
import com.schadewitz.orrery.companion.wire.RunStatus
import com.schadewitz.orrery.companion.wire.TrustedEnrollment
import com.schadewitz.orrery.companion.wire.checkIdentity
import com.schadewitz.orrery.companion.wire.WireLimits
import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

class PreviewModelTest {
    private val bundleText = File(System.getProperty("orrery.contract.fixtures"), "packets.json").readText(Charsets.UTF_8)

    private fun model(text: String = bundleText): PreviewModel? = previewModel(PacketDecoder.decodeBundle(text.toByteArray(Charsets.UTF_8)))

    @Test
    fun `the shared fixtures give all eight statuses, the pending decisions and a live connection`() {
        val model = assertNotNull(model())
        assertEquals(RunStatus.entries.toSet(), model.runs.map { it.status }.toSet())
        assertEquals(2, model.pending.size)
        assertTrue(model.pending.all { it.status == ApprovalStatus.PENDING })
        assertEquals(ConnectionState.LIVE, model.connection?.state)
        assertEquals(WireLimits.SCHEMA_MAJOR, model.schema.major)
        assertEquals(WireLimits.PROTOCOL_MAJOR, model.protocol.major)
    }

    @Test
    fun `runs that belong to another person are not shown`() {
        // Every packet in the bundle names synthetic-human-a. Rewrite the runs packet's context alone.
        val kindAt = bundleText.indexOf("\"kind\": \"runs\"")
        assertTrue(kindAt > 0)
        val foreign = bundleText.substring(0, kindAt) + bundleText.substring(kindAt).replaceFirst("synthetic-human-a", "synthetic-human-b")
        // The rewritten packet is well formed: it is withheld for its identity, not refused.
        val bundle = PacketDecoder.decodeBundle(foreign.toByteArray(Charsets.UTF_8))
        val runs = assertIs<Decoded.Accepted>(bundle["runs"]).packet
        val session = assertNotNull(assertIs<Decoded.Accepted>(bundle["session"]).packet.context)
        val trusted = TrustedEnrollment(session.workspaceId, session.principalId, session.enrollmentId)
        assertEquals(IdentityVerdict.MISMATCH, checkIdentity(trusted, session, runs.context))
        val model = assertNotNull(model(foreign))
        assertTrue(model.runs.isEmpty())
        assertEquals(2, model.pending.size)
    }

    @Test
    fun `without an accepted session nothing is shown`() {
        assertNull(model(bundleText.replace("\"read-only\"", "\"read-write\"")))
        assertNull(model("{}"))
        assertNull(model("not json"))
        assertTrue(PacketDecoder.decodeBundle("{}".toByteArray()).isEmpty())
        assertTrue(PacketDecoder.decodeBundle(bundleText.toByteArray()).values.all { it is Decoded.Accepted })
    }
}
