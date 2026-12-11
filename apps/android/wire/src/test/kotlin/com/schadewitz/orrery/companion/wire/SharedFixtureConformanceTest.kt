// Conformance against the canonical fixtures every mobile client and the daemon are held to.
package com.schadewitz.orrery.companion.wire

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlin.test.fail

class SharedFixtureConformanceTest {
    private val trusted =
        TrustedEnrollment(
            workspaceId = "11111111-1111-4111-8111-111111111111",
            principalId = "synthetic-human-a",
            enrollmentId = "synthetic-phone-a",
        )

    private fun accepted(id: String): Packet =
        when (val decoded = Fixtures.reply(id)) {
            is Decoded.Accepted -> decoded.value
            is Decoded.Rejected -> fail("$id refused: ${decoded.reason.wire} at '${decoded.path}'")
        }

    private val session: PacketContext = accepted("session").context

    /**
     * What `decodeMobilePacket` (or, for a notification, `parseMobileInvalidated` on its params)
     * in packages/protocol/src/mobile.ts returns for every refused case in `cases.json`: the
     * reason, and the path, which is null when the contract reports none. `cases.json` states the
     * reason only; the paths are the TypeScript decoder's, read from it for these exact bytes.
     * A new refused case fails [every refused case matches the TypeScript reason and path] until
     * it is added here, so the two decoders cannot drift apart silently.
     */
    private val refusals: Map<String, Pair<String, String?>> =
        mapOf(
            "incompatible-schema" to ("schema-major" to null),
            "incompatible-protocol" to ("protocol-major" to null),
            "unknown-status" to ("invalid" to "data.items.0.status"),
            "fractional-seq" to ("invalid" to "data.items.0.observedSeq"),
            "unsafe-seq" to ("invalid" to "data.items.0.observedSeq"),
            "null-items" to ("invalid" to "data.items"),
            "write-mode" to ("invalid" to "data.mode"),
            "nested-steps-omitted-with-rows" to ("invalid" to "data.items.1.steps"),
            "nested-artifacts-omitted-with-rows" to ("invalid" to "data.items.1.artifacts"),
            "missing-detail-completeness" to ("invalid" to "data.items.1.detailCompleteness"),
            "missing-artifact-completeness" to ("invalid" to "data.items.1.detailCompleteness.artifacts"),
            "schema-minor-unsafe" to ("invalid" to "schema.minor"),
            "schema-minor-huge" to ("invalid" to "schema.minor"),
            "protocol-minor-unsafe" to ("invalid" to "data.protocol.minor"),
            "protocol-minor-huge" to ("invalid" to "data.protocol.minor"),
            "commands-mode" to ("invalid" to "data.mode"),
            "wrong-limits" to ("invalid" to "data.limits.maxPageSize"),
            "unknown-kind" to ("unknown-kind" to null),
            "null-source" to ("invalid" to "data.items.1"),
            "known-source-malformed" to ("invalid" to "data.items.0"),
            "fractional-waiting" to ("invalid" to "data.waiting"),
            "omitted-evidence-with-rows" to ("invalid" to "data.items.0"),
            "artifact-available-without-text" to ("invalid" to "data.text"),
            "artifact-redacted-with-text" to ("invalid" to "data.text"),
            "invalidation-unknown-collection" to ("invalid" to "collection"),
            "invalidation-null-seq" to ("invalid" to "seq"),
            "unknown-source-without-state" to ("invalid" to "data.items.1"),
            "unknown-source-unknown-state" to ("invalid" to "data.items.1"),
            "seq-integer-with-fraction" to ("invalid" to "data.items.0.observedSeq"),
            "seq-integer-with-exponent" to ("invalid" to "data.items.0.observedSeq"),
            "seq-rounds-to-integer" to ("invalid" to "data.items.0.observedSeq"),
            "seq-underflow" to ("invalid" to "data.items.0.observedSeq"),
            "schema-minor-with-fraction" to ("invalid" to "schema.minor"),
            "asof-microseconds" to ("invalid" to "asOf"),
            "asof-offset" to ("invalid" to "asOf"),
            "title-501-code-points" to ("invalid" to "data.items.0.title"),
            "lone-surrogate" to ("invalid-json" to null),
            "lone-surrogate-key" to ("invalid-json" to null),
            "byte-order-mark" to ("invalid-json" to null),
            "depth-17-empty-container" to ("too-deep" to null),
            "invalidation-seq-without-run" to ("invalid" to "seq"),
            "invalidation-session-with-run" to ("invalid" to "runId"),
        )

    private fun outcome(id: String): Decoded<*> =
        when (val delivery = Fixtures.catalog.decode(id)) {
            is Delivery.Reply -> delivery.decoded
            is Delivery.Notification -> delivery.decoded
            else -> fail("$id is not a wire fixture")
        }

    @Test
    fun `every canonical packet is accepted, as its own kind only`() {
        assertEquals(PacketKind.entries.map { it.wire }.toSet(), Fixtures.packets.keys)
        for (kind in PacketKind.entries) {
            val bytes = Fixtures.packetBytes(kind.wire)
            assertEquals(kind, assertIs<Decoded.Accepted<Packet>>(PacketDecoder.decode(bytes, kind), kind.wire).value.kind)
            for (other in PacketKind.entries - kind) {
                assertEquals(Decoded.Rejected(WireRejection.UNEXPECTED_KIND), PacketDecoder.decode(bytes, other), "${kind.wire} as ${other.wire}")
            }
        }
    }

    @Test
    fun `every canonical notification is accepted`() {
        assertTrue(Fixtures.notifications.isNotEmpty())
        for (id in Fixtures.notifications.keys) assertIs<Decoded.Accepted<Invalidation>>(Fixtures.notification(id), id)
        assertEquals(Invalidation(InvalidatedCollection.RUNS, "synthetic-run-waiting", 13, "changed"), (Fixtures.notification("changed") as Decoded.Accepted).value)
    }

    @Test
    fun `every refused case matches the TypeScript reason and path`() {
        val refused = Fixtures.cases.filter { !it.accept }
        assertTrue(refused.size > 20)
        assertEquals(refused.map { it.id }.toSet(), refusals.keys, "the table of TypeScript outcomes is out of date")
        val wrong =
            refused.mapNotNull { case ->
                val (reason, path) = refusals.getValue(case.id)
                assertEquals(case.reason, reason, "${case.id}: cases.json and the table disagree")
                val got = outcome(case.id)
                val expected = Decoded.Rejected(WireRejection.entries.single { it.wire == reason }, path)
                if (got == expected) null else "${case.id}: expected $expected, got $got"
            }
        assertEquals(emptyList(), wrong)
    }

    @Test
    fun `every accepted case decodes`() {
        val wrong =
            Fixtures.cases.filter { it.accept }.mapNotNull { case ->
                when (Fixtures.catalog.kindOf(case.id)) {
                    FixtureKind.LOCAL -> if (Fixtures.catalog.decode(case.id) is Delivery.Local) null else "${case.id}: not a local event"
                    else -> (outcome(case.id) as? Decoded.Rejected)?.let { "${case.id}: refused $it" }
                }
            }
        assertEquals(emptyList(), wrong)
    }

    @Test
    fun `every kind has cases of both outcomes`() {
        for (kind in PacketKind.entries) {
            assertTrue(Fixtures.cases.any { it.base == kind.wire }, kind.wire)
        }
        assertTrue(Fixtures.cases.any { it.base in Fixtures.notifications && !it.accept })
    }

    @Test
    fun `the canonical runs packet carries all eight statuses, in order`() {
        val runs = accepted("runs").data as RunsPage
        assertEquals(RunStatus.entries, runs.items.map { it.status })
    }

    @Test
    fun `the canonical attention packet has one item per known source, and its own count`() {
        val attention = accepted("attention").data as AttentionPage
        assertEquals(AttentionSource.entries, attention.items.map { (it as AttentionItem).source })
        assertEquals(2L, attention.waiting)
    }

    @Test
    fun `a session states the fixed v1 limits and the read-only mode`() {
        val data = accepted("session").data as SessionData
        assertEquals(Capability.entries.toSet(), data.capabilities)
        assertEquals(Version(2, 0), data.protocol)
        assertEquals(WorkflowScope.Listed(listOf("synthetic-workflow")), data.workflows)
        assertEquals(WorkflowScope.All, (accepted("all-workflows").data as SessionData).workflows)
        assertEquals(Version(WireLimits.SCHEMA_MAJOR, WireLimits.SCHEMA_MINOR), accepted("session").schema)
        assertEquals(SessionPolicy(PolicyMode.READ_ONLY), data.policy)
        assertFalse(data.commandsListed)
    }

    @Test
    fun `a commands session stays a read-only session in this build`() {
        val commands = accepted("commands-session").data as SessionData
        assertEquals(SessionPolicy(PolicyMode.COMMANDS), commands.policy)
        assertTrue(commands.commandsListed)
        // The read capabilities are unchanged and no method beyond the reads is allowed.
        assertEquals(Capability.entries.toSet(), commands.capabilities)
        assertEquals(MobileMethod.entries, MobileMethod.entries.filter(commands::allows))
        assertTrue(MobileMethod.entries.none { it.wire in CommandsCapability.METHODS })
        assertFalse(CommandsCapability.OFFERED)
        // An unknown policy mode is held as unknown and enables nothing.
        val future = accepted("future-policy-mode").data as SessionData
        assertEquals(SessionPolicy(null), future.policy)
        assertFalse(future.commandsListed)
        // A minor 0 session has no policy and still decodes.
        val minor0 = accepted("session-without-policy")
        assertEquals(0L, minor0.schema.minor)
        assertNull((minor0.data as SessionData).policy)
    }

    @Test
    fun `commands json holds command results for a commands client, no packet or decode case`() {
        // commands.json is the command surface (#1850). Its bodies are method results, not packets,
        // and it states no decode outcome, reason or path: there is nothing in it a read-only client
        // decodes. If it gains a packet or a decode case, this fails and a conformance test is due.
        val commands = (StrictJson.parse(Fixtures.file("commands")) as JsonValue.Obj).members
        assertTrue(commands.isNotEmpty())
        for ((id, entry) in commands) {
            val members = (entry as JsonValue.Obj).members
            for (key in listOf("schema", "decode", "reason", "base", "changes")) assertNull(members[key], "$id.$key")
        }
    }

    @Test
    fun `a packet for another workspace, person or enrollment decodes and is still not shown`() {
        for (id in listOf("wrong-host", "wrong-principal", "wrong-enrollment")) {
            assertEquals(IdentityVerdict.MISMATCH, checkIdentity(trusted, session, accepted(id).context), id)
        }
        assertEquals(IdentityVerdict.MATCH, checkIdentity(trusted, session, accepted("runs").context))
    }

    @Test
    fun `a new boot and a new policy are told apart from a wrong identity`() {
        assertEquals(IdentityVerdict.NEW_BOOT, checkIdentity(trusted, session, accepted("new-boot").context))
        assertEquals(IdentityVerdict.POLICY_CHANGED, checkIdentity(trusted, session, accepted("new-policy").context))
    }

    @Test
    fun `an unknown or write-looking capability enables nothing`() {
        for (id in listOf("missing-capability", "write-looking-capability")) {
            val data = accepted(id).data as SessionData
            assertEquals(setOf(Capability.RUNS), data.capabilities, id)
            assertEquals(listOf(MobileMethod.SESSION, MobileMethod.RUNS, MobileMethod.RUN), MobileMethod.entries.filter(data::allows), id)
        }
    }

    @Test
    fun `each capability maps to the methods MOBILE_CAPABILITIES names`() {
        assertEquals(listOf("mobile.runs", "mobile.run"), Capability.RUNS.methods.map { it.wire })
        assertEquals(listOf("mobile.attention"), Capability.ATTENTION.methods.map { it.wire })
        assertEquals(listOf("mobile.artifact"), Capability.ARTIFACT.methods.map { it.wire })
        assertEquals(listOf("mobile.invalidated"), Capability.WATCH.methods.map { it.wire })
        assertNull(MobileMethod.SESSION.capability)
    }

    @Test
    fun `an unknown attention source degrades that one item to a generic row`() {
        val original = accepted("attention").data as AttentionPage
        val page = accepted("unknown-source-answered").data as AttentionPage
        assertEquals(original.waiting, page.waiting)
        assertEquals(original.items.size, page.items.size)
        val generic = assertIs<GenericAttentionItem>(page.items[1])
        assertEquals("coordinator-question", generic.source)
        assertEquals(AttentionState.ANSWERED, generic.state)
        assertEquals(AttentionLifetime.LIVE, generic.lifetime)
        assertIs<AttentionItem>(page.items[0])
        assertIs<AttentionItem>(page.items[2])
        // A later source's own shape decodes too, keeping nothing that source defines.
        assertIs<GenericAttentionItem>((accepted("unknown-source-new-shape").data as AttentionPage).items[1])
    }

    @Test
    fun `-0 is the integer zero`() {
        assertEquals(0L, (accepted("seq-negative-zero").data as RunsPage).items[0].observedSeq)
    }

    @Test
    fun `an additive field decodes and is dropped, numbers in unknown fields included`() {
        assertIs<Decoded.Accepted<Packet>>(Fixtures.reply("unknown-field"))
        assertIs<Decoded.Accepted<Packet>>(Fixtures.reply("decimal-in-unknown-field"))
    }

    @Test
    fun `omitted and truncated nested lists stay distinguishable from empty ones`() {
        val omitted = (accepted("nested-steps-omitted").data as RunsPage).items[1]
        assertEquals(Completeness.OMITTED, omitted.stepsCompleteness)
        assertTrue(omitted.steps.isEmpty())
        val truncated = (accepted("nested-artifacts-truncated").data as RunsPage).items[1]
        assertEquals(Completeness.TRUNCATED, truncated.artifactsCompleteness)
    }

    @Test
    fun `an artifact that is not available carries no text`() {
        for (id in listOf("artifact-redacted", "artifact-missing", "artifact-binary", "artifact-tooLarge")) {
            assertEquals(null, (accepted(id).data as ArtifactData).text, id)
        }
    }

    @Test
    fun `local events are what the client reports, never decoded from the wire`() {
        val denied = assertIs<Delivery.Local>(Fixtures.catalog.decode("denied")).event
        assertEquals(ErrorData(ErrorCode.DENIED, retryable = false), denied)
        val empty = assertIs<ConnectionData>(assertIs<Delivery.Local>(Fixtures.catalog.decode("offline-empty")).event)
        assertNull(empty.lastSuccessAt)
        assertNull(Fixtures.catalog.bytes("denied"))
    }
}
