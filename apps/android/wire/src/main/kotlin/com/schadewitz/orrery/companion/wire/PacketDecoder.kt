// Turns untrusted bytes into an accepted packet or notification, or a refusal, per mobile contract v1.
package com.schadewitz.orrery.companion.wire

/** The outcome of decoding one reply body or notification frame. */
public sealed interface Decoded<out T> {
    public class Accepted<out T>(public val value: T) : Decoded<T>

    /**
     * [reason] and [path] are what `MobileDecodeResult` in @orrery/protocol reports for the same
     * bytes: a fixed reason, and for `invalid` the dotted path of the first field that failed
     * (`data.items.0.status`), relative to the packet or to the notification's `params`. The path
     * is null for every other reason. Neither ever holds a value from what was refused.
     */
    public data class Rejected(val reason: WireRejection, val path: String? = null) : Decoded<Nothing>
}

/**
 * The decoder every screen and cache reads through: `decodeMobilePacket` of
 * packages/protocol/src/mobile.ts, rule for rule. It fails closed: an unknown kind, status or other
 * enumerated value, a missing required field, an unexpected null, a schema major other than 1,
 * a session whose protocol major is not 2, whose mode is not `read-only` (a commands enrollment
 * says so in `policy` and the `commands` capability, schema minor 1, never in `mode`) or whose
 * limits are not the v1 ceilings, and any breach of [WireLimits] refuse the whole packet. Additive fields are
 * accepted and dropped. The one degradation is an attention item from a source this build does
 * not know, which becomes a [GenericAttentionItem]; the rest of its packet is unchanged.
 *
 * Accepting a packet says only that it is well formed. Whether it may be shown is a separate
 * question, answered by [checkIdentity] against the enrollment the app trusts, and by comparing
 * the ids in `data` with what was asked for.
 */
public object PacketDecoder {
    /**
     * Decodes one reply body. With [expected], a well-formed packet of another kind is refused as
     * `unexpected-kind`: the answer to `mobile.runs` is `runs` and nothing else.
     */
    public fun decode(bytes: ByteArray, expected: PacketKind? = null): Decoded<Packet> =
        try {
            Decoded.Accepted(packet(StrictJson.parse(bytes), expected))
        } catch (refused: WireRejected) {
            Decoded.Rejected(refused.reason, refused.path)
        }

    /**
     * Decodes the `result` of a response envelope the strict reader already read (with one level
     * and [WireLimits.ENVELOPE_ALLOWANCE_BYTES] more room, so the packet's own depth from its root
     * is still at most [WireLimits.MAX_DEPTH]). The same checks as [decode], in the same order.
     */
    internal fun decodeResult(result: JsonValue, expected: PacketKind?): Decoded<Packet> =
        try {
            Decoded.Accepted(packet(result, expected))
        } catch (refused: WireRejected) {
            Decoded.Rejected(refused.reason, refused.path)
        }

    /** `parseMobilePacket`: the checks that come before the schema, in its order, then the schema. */
    private fun packet(root: JsonValue, expected: PacketKind?): Packet {
        if (otherMajor(member(member(root, "schema"), "major"), WireLimits.SCHEMA_MAJOR)) reject(WireRejection.SCHEMA_MAJOR)
        val kindName = member(root, "kind") as? JsonValue.Str ?: reject(WireRejection.INVALID, "kind")
        val kind = PacketKind.entries.firstOrNull { it.wire == kindName.value } ?: reject(WireRejection.UNKNOWN_KIND)
        if (expected != null && kind != expected) reject(WireRejection.UNEXPECTED_KIND)
        val data = member(root, "data")
        if (kind == PacketKind.SESSION && otherMajor(member(member(data, "protocol"), "major"), WireLimits.PROTOCOL_MAJOR)) {
            reject(WireRejection.PROTOCOL_MAJOR)
        }
        // Bytes, not code points: the one limit that counts UTF-8 (README rule 8).
        val text = if (kind == PacketKind.ARTIFACT) member(data, "text") as? JsonValue.Str else null
        if (text != null && text.value.toByteArray(Charsets.UTF_8).size > WireLimits.MAX_TEXT_BYTES) reject(WireRejection.TEXT_TOO_LARGE)
        val issues = Issues()
        val packet = issues.packet(root, kind)
        return packet ?: reject(WireRejection.INVALID, issues.first?.dotted())
    }

    /** A well-formed major that is simply not [supported]: a version mismatch, not a malformed packet. */
    private fun otherMajor(value: JsonValue?, supported: Long): Boolean = Integers.exact(value)?.let { it >= 0 && it != supported } ?: false

    internal fun member(value: JsonValue?, key: String): JsonValue? = membersOf(value)?.get(key)

    internal fun reject(reason: WireRejection, path: String? = null): Nothing = throw WireRejected(reason, path)

    // The schemas below read fields in the order packages/protocol/src/mobile.ts declares them.

    private fun Issues.packet(value: JsonValue, kind: PacketKind): Packet? =
        obj(value, emptyList()) { m, start ->
            val schema =
                obj(m["schema"], listOf("schema")) { s, _ ->
                    val major = literal(s["major"], listOf("schema", "major"), WireLimits.SCHEMA_MAJOR)
                    val minor = count(s["minor"], listOf("schema", "minor"))
                    if (major == null || minor == null) null else Version(major, minor)
                }
            literal(m["kind"], listOf("kind"), kind.wire)
            val context = context(m["context"], listOf("context"))
            val asOf = instant(m["asOf"], listOf("asOf"))
            val revision = id(m["revision"], listOf("revision"))
            val data: PacketData? =
                when (kind) {
                    PacketKind.SESSION -> session(m["data"], listOf("data"))
                    PacketKind.RUNS -> runs(m["data"], listOf("data"))
                    PacketKind.ATTENTION -> attention(m["data"], listOf("data"))
                    PacketKind.ARTIFACT -> artifact(m["data"], listOf("data"))
                }
            if (size != start) null else Packet(schema!!, kind, context!!, asOf!!, revision!!, data!!)
        }

    private fun Issues.context(value: JsonValue?, p: Path): PacketContext? =
        obj(value, p) { m, start ->
            val workspaceId = uuid(m["workspaceId"], p / "workspaceId")
            val instanceId = uuid(m["instanceId"], p / "instanceId")
            val principalId = id(m["principalId"], p / "principalId")
            val enrollmentId = id(m["enrollmentId"], p / "enrollmentId")
            val policyRevision = id(m["policyRevision"], p / "policyRevision")
            if (size != start) null else PacketContext(workspaceId!!, instanceId!!, principalId!!, enrollmentId!!, policyRevision!!)
        }

    private fun Issues.session(value: JsonValue?, p: Path): SessionData? =
        obj(value, p) { m, start ->
            val protocol =
                obj(m["protocol"], p / "protocol") { v, _ ->
                    val major = literal(v["major"], p / "protocol" / "major", WireLimits.PROTOCOL_MAJOR)
                    val minor = count(v["minor"], p / "protocol" / "minor")
                    if (major == null || minor == null) null else Version(major, minor)
                }
            literal(m["mode"], p / "mode", "read-only")
            // `policy: { mode: name }.optional()` (schema minor 1): absent is fine, null is not.
            val policy =
                m["policy"]?.let { value ->
                    obj(value, p / "policy") { v, _ ->
                        name(v["mode"], p / "policy" / "mode")?.let { mode -> SessionPolicy(PolicyMode.entries.firstOrNull { it.wire == mode }) }
                    }
                }
            val visibility =
                obj(m["visibility"], p / "visibility") { v, from ->
                    val runs = oneOf(v["runs"], p / "visibility" / "runs", RunVisibility.entries) { it.wire }
                    val workflows = workflows(v["workflows"], p / "visibility" / "workflows")
                    if (size != from) null else runs!! to workflows!!
                }
            val advertised = array(m["capabilities"], p / "capabilities", WireLimits.MAX_CAPABILITIES) { item, at -> name(item, at) }
            val expires = instant(m["credentialExpiresAt"], p / "credentialExpiresAt")
            obj(m["limits"], p / "limits") { v, _ ->
                literal(v["pageSize"], p / "limits" / "pageSize", WireLimits.PAGE_SIZE.toLong())
                literal(v["maxPageSize"], p / "limits" / "maxPageSize", WireLimits.MAX_ROWS.toLong())
                literal(v["textBytes"], p / "limits" / "textBytes", WireLimits.MAX_TEXT_BYTES.toLong())
                literal(v["packetBytes"], p / "limits" / "packetBytes", WireLimits.MAX_PACKET_BYTES.toLong())
            }
            if (size != start) {
                null
            } else {
                SessionData(
                    protocol = protocol!!,
                    visibility = visibility!!.first,
                    workflows = visibility.second,
                    // Unknown capabilities are dropped here, so no later code can branch on one.
                    capabilities = Capability.entries.filterTo(LinkedHashSet()) { it.wire in advertised!! },
                    credentialExpiresAt = expires!!,
                    policy = policy,
                    commandsListed = CommandsCapability.WIRE in advertised!!,
                )
            }
        }

    private fun Issues.workflows(value: JsonValue?, p: Path): WorkflowScope? =
        union(
            p,
            { issues -> issues.literal(value, p, "*")?.let { WorkflowScope.All } },
            { issues -> issues.array(value, p, WireLimits.MAX_ROWS) { item, at -> issues.id(item, at) }?.let { WorkflowScope.Listed(it) } },
        )

    private fun Issues.runs(value: JsonValue?, p: Path): RunsPage? =
        obj(value, p) { m, start ->
            val items = array(m["items"], p / "items", WireLimits.MAX_ROWS) { item, at -> run(item, at) }
            val nextCursor = cursor(m["nextCursor"], p / "nextCursor")
            val truncated = bool(m["truncated"], p / "truncated")
            val restartRequired = bool(m["restartRequired"], p / "restartRequired")
            if (size != start) null else RunsPage(items!!, nextCursor, truncated!!, restartRequired!!)
        }

    /** `cursor.nullable()`: present, and null or a cursor. Absent is a missing field. */
    private fun Issues.cursor(value: JsonValue?, p: Path): String? =
        if (value == JsonValue.Null) null else string(value, p, min = 1, max = WireLimits.MAX_CURSOR_LENGTH)

    private fun Issues.run(value: JsonValue, p: Path): RunSummary? =
        obj(value, p) { m, start ->
            val runId = id(m["runId"], p / "runId")
            val workflowId = id(m["workflowId"], p / "workflowId")
            val status = oneOf(m["status"], p / "status", RunStatus.entries) { it.wire }
            val title = string(m["title"], p / "title", max = WireLimits.MAX_SUMMARY_LENGTH)
            val updatedAt = instant(m["updatedAt"], p / "updatedAt")
            val observedSeq = count(m["observedSeq"], p / "observedSeq")
            val steps =
                array(m["steps"], p / "steps", WireLimits.MAX_ROWS) { item, at ->
                    obj(item, at) { s, from ->
                        val stepRunId = id(s["stepRunId"], at / "stepRunId")
                        val nodeId = id(s["nodeId"], at / "nodeId")
                        val stepStatus = oneOf(s["status"], at / "status", RunStatus.entries) { it.wire }
                        val stepUpdatedAt = instant(s["updatedAt"], at / "updatedAt")
                        if (size != from) null else StepSummary(stepRunId!!, nodeId!!, stepStatus!!, stepUpdatedAt!!)
                    }
                }
            val artifacts =
                array(m["artifacts"], p / "artifacts", WireLimits.MAX_ROWS) { item, at ->
                    obj(item, at) { a, from ->
                        val artifactId = id(a["artifactId"], at / "artifactId")
                        val stepRunId = id(a["stepRunId"], at / "stepRunId")
                        val mediaType = string(a["mediaType"], at / "mediaType", min = 1, max = WireLimits.MAX_MEDIA_TYPE_LENGTH)
                        val revision = id(a["revision"], at / "revision")
                        if (size != from) null else ArtifactRef(artifactId!!, stepRunId!!, mediaType!!, revision!!)
                    }
                }
            val completeness =
                obj(m["detailCompleteness"], p / "detailCompleteness") { c, from ->
                    val ofSteps = oneOf(c["steps"], p / "detailCompleteness" / "steps", Completeness.entries) { it.wire }
                    val ofArtifacts = oneOf(c["artifacts"], p / "detailCompleteness" / "artifacts", Completeness.entries) { it.wire }
                    if (size != from) null else ofSteps!! to ofArtifacts!!
                }
            // "Omitted" with rows would let a screen show part of a list as if it were none of it.
            refine(start, p / "steps") { omittedIsEmpty(member(m["detailCompleteness"], "steps"), m["steps"]) }
            refine(start, p / "artifacts") { omittedIsEmpty(member(m["detailCompleteness"], "artifacts"), m["artifacts"]) }
            if (size != start) {
                null
            } else {
                RunSummary(
                    runId!!,
                    workflowId!!,
                    status!!,
                    title!!,
                    updatedAt!!,
                    observedSeq!!,
                    steps!!,
                    artifacts!!,
                    completeness!!.first,
                    completeness.second,
                )
            }
        }

    /** Read from the raw members: a rule runs only once its fields' types are known to be right. */
    private fun omittedIsEmpty(completeness: JsonValue?, rows: JsonValue?): Boolean =
        (completeness as? JsonValue.Str)?.value != Completeness.OMITTED.wire || (rows as? JsonValue.Arr)?.items.isNullOrEmpty()

    private fun Issues.attention(value: JsonValue?, p: Path): AttentionPage? =
        obj(value, p) { m, start ->
            val items =
                array(m["items"], p / "items", WireLimits.MAX_ROWS) { item, at ->
                    union<AttentionRow>(at, { issues -> issues.attentionItem(item, at) }, { issues -> issues.genericItem(item, at) })
                }
            val waiting = count(m["waiting"], p / "waiting")
            val nextCursor = cursor(m["nextCursor"], p / "nextCursor")
            val truncated = bool(m["truncated"], p / "truncated")
            if (size != start) null else AttentionPage(items!!, waiting!!, nextCursor, truncated!!)
        }

    private fun Issues.attentionItem(value: JsonValue, p: Path): AttentionItem? =
        obj(value, p) { m, start ->
            val source = oneOf(m["source"], p / "source", AttentionSource.entries) { it.wire }
            val runId = id(m["runId"], p / "runId")
            val stepRunId = m["stepRunId"]?.let { id(it, p / "stepRunId") }
            val requestId = m["requestId"]?.let { id(it, p / "requestId") }
            val lifetime = oneOf(m["lifetime"], p / "lifetime", AttentionLifetime.entries) { it.wire }
            val state = oneOf(m["state"], p / "state", AttentionState.entries) { it.wire }
            val summary = string(m["summary"], p / "summary", max = WireLimits.MAX_SUMMARY_LENGTH)
            val openedAt = instant(m["openedAt"], p / "openedAt")
            val owner = oneOf(m["owner"], p / "owner", OwnerAvailability.entries) { it.wire }
            val evidence =
                obj(m["evidence"], p / "evidence") { e, from ->
                    val completeness = oneOf(e["completeness"], p / "evidence" / "completeness", Completeness.entries) { it.wire }
                    val artifactIds = array(e["artifactIds"], p / "evidence" / "artifactIds", WireLimits.MAX_ROWS) { item, at -> id(item, at) }
                    if (size != from) null else completeness!! to artifactIds!!
                }
            refine(start, p / "evidence" / "artifactIds") { omittedIsEmpty(member(m["evidence"], "completeness"), member(m["evidence"], "artifactIds")) }
            if (size != start) {
                null
            } else {
                AttentionItem(source!!, runId!!, stepRunId, requestId, lifetime!!, state!!, summary!!, openedAt!!, owner!!, evidence!!.first, evidence.second)
            }
        }

    private fun Issues.genericItem(value: JsonValue, p: Path): GenericAttentionItem? =
        obj(value, p) { m, start ->
            // A known source is held to its full shape: it never passes as generic.
            val source = name(m["source"], p / "source")
            if (source != null && AttentionSource.entries.any { it.wire == source }) add(p / "source", abort = false)
            val runId = id(m["runId"], p / "runId")
            val lifetime = oneOf(m["lifetime"], p / "lifetime", AttentionLifetime.entries) { it.wire }
            val state = oneOf(m["state"], p / "state", AttentionState.entries) { it.wire }
            val openedAt = instant(m["openedAt"], p / "openedAt")
            if (size != start) null else GenericAttentionItem(source!!, runId!!, lifetime!!, state!!, openedAt!!)
        }

    private fun Issues.artifact(value: JsonValue?, p: Path): ArtifactData? =
        obj(value, p) { m, start ->
            val runId = id(m["runId"], p / "runId")
            val stepRunId = id(m["stepRunId"], p / "stepRunId")
            val artifactId = id(m["artifactId"], p / "artifactId")
            val revision = id(m["revision"], p / "revision")
            val mediaType = string(m["mediaType"], p / "mediaType", min = 1, max = WireLimits.MAX_MEDIA_TYPE_LENGTH)
            val state = oneOf(m["state"], p / "state", ArtifactState.entries) { it.wire }
            val text = m["text"]?.let { string(it, p / "text", max = WireLimits.MAX_TEXT_BYTES) }
            val truncated = bool(m["truncated"], p / "truncated")
            // Text exactly when available: an omission never arrives with content, and
            // "available" never arrives empty-handed.
            refine(start, p / "text") { ((m["state"] as? JsonValue.Str)?.value == ArtifactState.AVAILABLE.wire) == (m["text"] != null) }
            if (size != start) null else ArtifactData(runId!!, stepRunId!!, artifactId!!, revision!!, mediaType!!, state!!, text, truncated!!)
        }
}

/**
 * Decodes one `mobile.invalidated` notification frame: the strict reader, the notification
 * envelope, then `parseMobileInvalidated` on its `params`, whose paths are relative to `params`.
 * A refusal is not a reason to ignore the notification: a phone that cannot read one rereads
 * everything.
 */
public object InvalidationDecoder {
    public fun decode(bytes: ByteArray): Decoded<Invalidation> =
        try {
            Decoded.Accepted(notification(StrictJson.parse(bytes)))
        } catch (refused: WireRejected) {
            Decoded.Rejected(refused.reason, refused.path)
        }

    private fun notification(root: JsonValue): Invalidation {
        // The envelope (`NotificationMessageSchema`): this build reads one notification only.
        // A frame that is not one is refused as invalid at the envelope field that is wrong.
        if ((PacketDecoder.member(root, "kind") as? JsonValue.Str)?.value != "notification") PacketDecoder.reject(WireRejection.INVALID, "kind")
        if ((PacketDecoder.member(root, "method") as? JsonValue.Str)?.value != MobileMethod.INVALIDATED.wire) PacketDecoder.reject(WireRejection.INVALID, "method")
        val issues = Issues()
        return issues.params(PacketDecoder.member(root, "params")) ?: PacketDecoder.reject(WireRejection.INVALID, issues.first?.dotted())
    }

    private fun Issues.params(value: JsonValue?): Invalidation? =
        obj(value, emptyList()) { m, start ->
            val collection = oneOf(m["collection"], listOf("collection"), InvalidatedCollection.entries) { it.wire }
            val runId = m["runId"]?.let { id(it, listOf("runId")) }
            val seq = m["seq"]?.let { count(it, listOf("seq")) }
            val reason = name(m["reason"], listOf("reason"))
            // `seq` is one run's position, so it needs that run; only runs and attention narrow to one.
            refine(start, listOf("seq")) { m["seq"] == null || m["runId"] != null }
            refine(start, listOf("runId")) { m["runId"] == null || (m["collection"] as? JsonValue.Str)?.value != InvalidatedCollection.SESSION.wire }
            if (size != start) null else Invalidation(collection!!, runId, seq, reason!!)
        }
}
