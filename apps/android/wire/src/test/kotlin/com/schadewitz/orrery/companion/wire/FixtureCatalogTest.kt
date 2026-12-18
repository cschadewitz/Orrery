// Fixture playback resolves exactly what the conformance tests resolve, and every scenario plays.
package com.schadewitz.orrery.companion.wire

import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertIs
import kotlin.test.assertNull
import kotlin.test.assertTrue

class FixtureCatalogTest {
    private val catalog = Fixtures.catalog

    @Test
    fun `every fixture and case resolves, and only those`() {
        val all = Fixtures.packets.keys + Fixtures.notifications.keys + Fixtures.local.keys + Fixtures.cases.map { it.id }
        assertEquals(all, catalog.ids)
        for (id in all) assertTrue(catalog.decode(id) != null, id)
        for (id in Fixtures.packets.keys) assertIs<Decoded.Accepted<Packet>>(Fixtures.reply(id), id)
    }

    @Test
    fun `a case is its base with the changes applied`() {
        val partial = assertIs<RunsPage>(assertIs<Decoded.Accepted<Packet>>(Fixtures.reply("partial-page")).value.data)
        assertEquals("synthetic-page-2", partial.nextCursor)
        assertTrue(partial.truncated)
        val redacted = assertIs<ArtifactData>(assertIs<Decoded.Accepted<Packet>>(Fixtures.reply("artifact-redacted")).value.data)
        assertEquals(ArtifactState.REDACTED, redacted.state)
        assertNull(redacted.text)
    }

    @Test
    fun `a raw change is spliced in verbatim, and a byte prefix goes in front`() {
        val seq = String(catalog.bytes("seq-integer-with-fraction")!!, Charsets.UTF_8)
        assertTrue("\"observedSeq\":13.0," in seq, seq.take(400))
        val surrogate = String(catalog.bytes("lone-surrogate")!!, Charsets.UTF_8)
        assertTrue("\"title\":\"\\ud800\"" in surrogate)
        val bom = catalog.bytes("byte-order-mark")!!
        assertContentEquals(byteArrayOf(0xEF.toByte(), 0xBB.toByte(), 0xBF.toByte()), bom.copyOf(3))
        assertContentEquals(Fixtures.packetBytes("session"), bom.copyOfRange(3, bom.size))
    }

    @Test
    fun `every scenario delivery names a fixture or case the catalog resolves`() {
        assertTrue(catalog.scenarios.isNotEmpty())
        for (scenario in catalog.scenarios) {
            assertTrue(scenario.steps.isNotEmpty(), scenario.id)
            assertTrue(scenario.expected.isNotEmpty(), scenario.id)
            for (step in scenario.steps.filterIsInstance<ScenarioStep.Deliver>()) {
                assertTrue(step.fixture in catalog.ids, "${scenario.id}: ${step.fixture}")
                assertTrue(step.generation > 0, "${scenario.id}: ${step.fixture}")
            }
        }
        val revocation = catalog.scenarios.single { it.id == "revocation-during-read" }
        assertEquals(ScenarioStep.BeginRead("pending", 1), revocation.steps[1])
        val suspension = catalog.scenarios.single { it.id == "suspension-and-new-boot" }
        assertEquals(listOf(ScenarioStep.Background, ScenarioStep.Foreground(2)), suspension.steps.subList(2, 4))
    }

    @Test
    fun `a scenario step's resource and changes are read, and the changes apply to the delivered fixture`() {
        val policy = catalog.scenarios.single { it.id == "policy-change-before-rediscovery" }
        assertEquals(ScenarioStep.BeginRead("runs-2", 1, ReadResource.RUNS), policy.steps[3])
        val changed = policy.steps[4] as ScenarioStep.Deliver
        assertEquals(listOf(FixtureChange("/context/policyRevision", "\"synthetic-policy-2\"")), changed.changes)
        val reply = assertIs<Decoded.Accepted<Packet>>(assertIs<Delivery.Reply>(catalog.decode(changed)).decoded)
        assertEquals("synthetic-policy-2", reply.value.context.policyRevision)
        assertEquals(PacketKind.RUNS, reply.value.kind)
        // Without changes the fixture is untouched.
        val plain = assertIs<Decoded.Accepted<Packet>>(assertIs<Delivery.Reply>(catalog.decode("runs")).decoded)
        assertEquals("synthetic-policy-1", plain.value.context.policyRevision)
        // Removing a required member makes the reply refused, the same as a case would.
        assertIs<Decoded.Rejected>(assertIs<Delivery.Reply>(catalog.decode("runs", listOf(FixtureChange("/context", null)))).decoded)
        assertFailsWith<IllegalArgumentException> {
            FixtureCatalog.load(
                "{}".toByteArray(),
                scenarios = """[{"id":"x","steps":[{"event":"begin-read","ticket":"t","generation":1,"resource":"writes"}],"expected":[]}]""".toByteArray(),
            )
        }
    }

    @Test
    fun `an unknown id resolves to nothing, and files in the wrong shape are refused`() {
        assertNull(catalog.decode("no-such-fixture"))
        assertFailsWith<IllegalArgumentException> { FixtureCatalog.load("[]".toByteArray()) }
        assertFailsWith<IllegalArgumentException> { FixtureCatalog.load("{".toByteArray()) }
        assertFailsWith<IllegalArgumentException> { FixtureCatalog.load("{}".toByteArray(), cases = "{}".toByteArray()) }
        assertFailsWith<IllegalArgumentException> {
            FixtureCatalog.load("{}".toByteArray(), cases = """[{"id":"x","base":"y","changes":[],"bytePrefix":"EF"}]""".toByteArray())
        }
        assertTrue(FixtureCatalog.load("{}".toByteArray()).ids.isEmpty())
    }
}
