// Fixture playback resolves exactly what the conformance tests resolve, and every scenario plays.
package com.schadewitz.orrery.companion.wire

import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertIs
import kotlin.test.assertNull
import kotlin.test.assertTrue

class FixtureCatalogTest {
    private val dir = File(System.getProperty("orrery.contract.fixtures"))

    private val catalog =
        FixtureCatalog.load(
            packets = File(dir, "packets.json").readBytes(),
            cases = File(dir, "cases.json").readBytes(),
            scenarios = File(dir, "scenarios.json").readBytes(),
        )

    @Test
    fun `every packet is accepted and every case decodes or is refused as the fixture states`() {
        for (name in Fixtures.packets.keys) assertIs<Decoded.Accepted>(catalog.decode(name), name)
        for (case in Fixtures.cases) {
            val decoded = catalog.decode(case.id)
            if (case.accept) assertIs<Decoded.Accepted>(decoded, case.id) else assertIs<Decoded.Rejected>(decoded, case.id)
        }
        assertEquals(Fixtures.packets.keys + Fixtures.cases.map { it.id }, catalog.ids)
    }

    @Test
    fun `a case is its base with the changes applied`() {
        val partial = assertIs<Decoded.Accepted>(catalog.decode("partial-page")).packet.data
        assertIs<RunsPage>(partial)
        assertEquals("synthetic-page-2", partial.nextCursor)
        assertTrue(partial.truncated)
        val redacted = assertIs<ArtifactData>(assertIs<Decoded.Accepted>(catalog.decode("artifact-redacted")).packet.data)
        assertEquals(ArtifactAvailability.REDACTED, redacted.availability)
        assertNull(redacted.text)
    }

    @Test
    fun `every scenario delivery names a packet or case the catalog resolves`() {
        assertTrue(catalog.scenarios.isNotEmpty())
        for (scenario in catalog.scenarios) {
            assertTrue(scenario.steps.isNotEmpty(), scenario.id)
            for (step in scenario.steps.filterIsInstance<ScenarioStep.Deliver>()) {
                assertTrue(step.fixture in catalog.ids, "${scenario.id}: ${step.fixture}")
            }
        }
        val revocation = catalog.scenarios.single { it.id == "revocation-during-read" }
        assertEquals(ScenarioStep.BeginRead("pending", 1), revocation.steps[1])
        val suspension = catalog.scenarios.single { it.id == "suspension-and-new-boot" }
        assertEquals(listOf(ScenarioStep.Background, ScenarioStep.Foreground(2)), suspension.steps.subList(2, 4))
    }

    @Test
    fun `an unknown id resolves to nothing, and files in the wrong shape are refused`() {
        assertNull(catalog.decode("no-such-fixture"))
        assertFailsWith<IllegalArgumentException> { FixtureCatalog.load("[]".toByteArray()) }
        assertFailsWith<IllegalArgumentException> { FixtureCatalog.load("{".toByteArray()) }
        assertFailsWith<IllegalArgumentException> { FixtureCatalog.load("{}".toByteArray(), cases = "{}".toByteArray()) }
        assertTrue(FixtureCatalog.load("{}".toByteArray()).ids.isEmpty())
    }
}
