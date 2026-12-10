// Conformance against the shared, platform-neutral fixtures every mobile client is held to.
package com.schadewitz.orrery.companion.wire

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertTrue
import kotlin.test.fail

class SharedFixtureConformanceTest {
    private val trusted =
        TrustedEnrollment(
            workspaceId = "11111111-1111-4111-8111-111111111111",
            principalId = "synthetic-human-a",
            enrollmentId = "synthetic-phone-a",
        )

    private fun accepted(bytes: ByteArray): Packet =
        when (val decoded = PacketDecoder.decode(bytes)) {
            is Decoded.Accepted -> decoded.packet
            is Decoded.Rejected -> fail("refused: ${decoded.reason} at '${decoded.path}'")
        }

    private fun acceptedCase(id: String): Packet = accepted(Fixtures.encode(Fixtures.case(id).build()))

    private val session: PacketContext = accepted(Fixtures.packetBytes("session")).context!!

    @Test
    fun `every canonical packet is accepted`() {
        assertTrue(Fixtures.packets.isNotEmpty())
        for (name in Fixtures.packets.keys) {
            val decoded = PacketDecoder.decode(Fixtures.packetBytes(name))
            assertIs<Decoded.Accepted>(decoded, "packet '$name': $decoded")
        }
    }

    @Test
    fun `every case decodes or is refused as the fixture states`() {
        assertTrue(Fixtures.cases.isNotEmpty())
        val wrong =
            Fixtures.cases.mapNotNull { case ->
                val decoded = PacketDecoder.decode(Fixtures.encode(case.build()))
                val accepted = decoded is Decoded.Accepted
                if (accepted == case.accept) null else "${case.id}: expected ${if (case.accept) "accept" else "reject"}, got $decoded"
            }
        assertEquals(emptyList(), wrong)
    }

    @Test
    fun `the canonical runs packet carries all eight statuses`() {
        val runs = accepted(Fixtures.packetBytes("runs")).data as RunsPage
        assertEquals(RunStatus.entries.toSet(), runs.items.map { it.status }.toSet())
    }

    @Test
    fun `a packet for another workspace, person or enrollment decodes and is still not shown`() {
        for (id in listOf("wrong-host", "wrong-principal", "wrong-enrollment")) {
            assertEquals(IdentityVerdict.MISMATCH, checkIdentity(trusted, session, acceptedCase(id).context), id)
        }
        assertEquals(IdentityVerdict.MATCH, checkIdentity(trusted, session, accepted(Fixtures.packetBytes("runs")).context))
    }

    @Test
    fun `a new boot and a new policy are told apart from a wrong identity`() {
        assertEquals(IdentityVerdict.NEW_BOOT, checkIdentity(trusted, session, acceptedCase("new-boot").context))
        assertEquals(IdentityVerdict.POLICY_CHANGED, checkIdentity(trusted, session, acceptedCase("new-policy").context))
    }

    @Test
    fun `a denial without identity is unverified`() {
        val denied = acceptedCase("denied")
        assertEquals(ErrorCode.DENIED, (denied.data as ErrorData).code)
        assertEquals(IdentityVerdict.UNVERIFIED, checkIdentity(trusted, session, denied.context))
    }

    @Test
    fun `a write-looking capability is dropped, not kept`() {
        val data = acceptedCase("write-looking-capability").data as SessionData
        assertEquals(setOf(ReadCapability.RUNS), data.capabilities)
    }

    @Test
    fun `a missing capability leaves only what the server offers`() {
        val data = acceptedCase("missing-capability").data as SessionData
        assertEquals(setOf(ReadCapability.RUNS), data.capabilities)
    }

    @Test
    fun `omitted and truncated nested lists stay distinguishable from empty ones`() {
        val omitted = (acceptedCase("nested-steps-omitted").data as RunsPage).items[1]
        assertEquals(Completeness.OMITTED, omitted.stepsCompleteness)
        assertTrue(omitted.steps.isEmpty())
        val truncated = (acceptedCase("nested-artifacts-truncated").data as RunsPage).items[1]
        assertEquals(Completeness.TRUNCATED, truncated.artifactsCompleteness)
    }

    @Test
    fun `an artifact that is not available carries no text`() {
        for (id in listOf("artifact-redacted", "artifact-missing", "artifact-binary", "artifact-tooLarge")) {
            assertEquals(null, (acceptedCase(id).data as ArtifactData).text, id)
        }
    }

    @Test
    fun `refusals name the reason the contract gives`() {
        fun reason(id: String) = (PacketDecoder.decode(Fixtures.encode(Fixtures.case(id).build())) as Decoded.Rejected).reason
        assertEquals(WireRejection.INCOMPATIBLE_SCHEMA, reason("incompatible-schema"))
        assertEquals(WireRejection.INCOMPATIBLE_PROTOCOL, reason("incompatible-protocol"))
        assertEquals(WireRejection.NOT_READ_ONLY, reason("write-mode"))
        assertEquals(WireRejection.UNKNOWN_VALUE, reason("unknown-status"))
        assertEquals(WireRejection.WRONG_TYPE, reason("fractional-seq"))
        assertEquals(WireRejection.OUT_OF_RANGE, reason("unsafe-seq"))
        assertEquals(WireRejection.WRONG_TYPE, reason("null-items"))
        assertEquals(WireRejection.INCONSISTENT, reason("nested-steps-omitted-with-rows"))
        assertEquals(WireRejection.MISSING_FIELD, reason("missing-detail-completeness"))
        assertEquals(WireRejection.OUT_OF_RANGE, reason("schema-minor-huge"))
    }

    @Test
    fun `the fixture bundle decodes member by member`() {
        val bundle = PacketDecoder.decodeBundle(java.io.File(System.getProperty("orrery.contract.fixtures"), "packets.json").readBytes())
        assertEquals(Fixtures.packets.keys, bundle.keys)
        assertTrue(bundle.values.all { it is Decoded.Accepted })
        assertEquals(emptyMap(), PacketDecoder.decodeBundle("[]".toByteArray()))
        val mixed = PacketDecoder.decodeBundle("{\"bad\":{},\"worse\":1}".toByteArray())
        assertTrue(mixed.values.all { it is Decoded.Rejected })
    }
}
