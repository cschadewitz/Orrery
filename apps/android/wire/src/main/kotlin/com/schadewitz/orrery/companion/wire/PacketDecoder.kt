// Turns untrusted bytes into an accepted Packet or a refusal, per the mobile read contract v1.
package com.schadewitz.orrery.companion.wire

import java.math.BigDecimal
import java.math.RoundingMode
import java.time.Instant
import java.time.format.DateTimeParseException

public sealed interface Decoded {
    public class Accepted(public val packet: Packet) : Decoded

    /**
     * [path] names the contract field that failed (a JSON Pointer over known field names, empty
     * for a refusal before the model). Neither it nor [reason] holds a value from the packet.
     */
    public data class Rejected(val reason: WireRejection, val path: String) : Decoded
}

/**
 * The decoder every screen and cache reads through. It fails closed: an unknown kind, status or
 * other enumerated value, a missing required field, an unexpected null, a schema major other
 * than 1, a session whose daemon protocol major is not 2 or whose mode is not read-only, and any
 * breach of [WireLimits] refuse the whole packet. Additive fields are accepted and dropped.
 *
 * The packet shapes are those of the read-only pilot's preparation draft (#471). The canonical
 * contract in @orrery/protocol (#472) renames some fields and binds the reads to JSON-RPC
 * methods; this decoder follows it when it lands, and the rules above do not change.
 *
 * Accepting a packet says only that it is well formed. Whether it may be shown is a separate
 * question, answered by [checkIdentity] against the enrollment the app trusts.
 */
public object PacketDecoder {
    public fun decode(bytes: ByteArray): Decoded =
        try {
            Decoded.Accepted(packet(StrictJson.parse(bytes)))
        } catch (refused: WireRejected) {
            Decoded.Rejected(refused.reason, refused.path)
        }

    /**
     * Decodes a fixture bundle: one JSON object whose members are packets, the shape of the
     * shared `packets.json`. Each member is accepted or refused on its own. This exists for
     * fixture playback, which every screen labels "Synthetic preview"; nothing on the network
     * path uses it.
     */
    public fun decodeBundle(bytes: ByteArray): Map<String, Decoded> {
        val members =
            try {
                (StrictJson.parse(bytes) as? JsonValue.Obj)?.members
            } catch (_: WireRejected) {
                null
            }
        return members.orEmpty().mapValues { (_, member) -> decodeValue(member) }
    }

    /** Decodes an already parsed packet: fixture playback, after the bundle's own byte bound. */
    internal fun decodeValue(value: JsonValue): Decoded =
        try {
            Decoded.Accepted(packet(value))
        } catch (refused: WireRejected) {
            Decoded.Rejected(refused.reason, refused.path)
        }

    private fun packet(root: JsonValue): Packet {
        val top = Fields(root as? JsonValue.Obj ?: reject(WireRejection.WRONG_TYPE, ""), "")
        val schemaFields = top.obj("schema")
        val schema = Version(schemaFields.integer("major"), schemaFields.integer("minor"))
        if (schema.major != WireLimits.SCHEMA_MAJOR) reject(WireRejection.INCOMPATIBLE_SCHEMA, "/schema/major")
        val kind = top.oneOf("kind", PacketKind.entries) { it.wire }
        val context = top.objOrNull("context")?.let(::context)
        if (context == null && kind != PacketKind.ERROR) reject(WireRejection.WRONG_TYPE, "/context")
        val asOf = top.instant("asOf")
        val revision = top.text("revision", min = 1, max = WireLimits.MAX_ID_LENGTH)
        val data = top.obj("data")
        return Packet(
            schema = schema,
            kind = kind,
            context = context,
            asOf = asOf,
            revision = revision,
            data =
                when (kind) {
                    PacketKind.SESSION -> session(data)
                    PacketKind.RUNS -> runs(data)
                    PacketKind.APPROVALS -> approvals(data)
                    PacketKind.ARTIFACT -> artifact(data)
                    PacketKind.CONNECTION -> connection(data)
                    PacketKind.INVALIDATION -> invalidation(data)
                    PacketKind.ERROR -> ErrorData(data.oneOf("code", ErrorCode.entries) { it.wire }, data.bool("retryable"))
                },
        )
    }

    private fun context(f: Fields) =
        PacketContext(
            workspaceId = f.uuid("workspaceId"),
            instanceId = f.uuid("instanceId"),
            principalId = f.id("principalId"),
            enrollmentId = f.id("enrollmentId"),
            policyRevision = f.id("policyRevision"),
        )

    private fun session(f: Fields): SessionData {
        val protocolFields = f.obj("protocol")
        val protocol = Version(protocolFields.integer("major"), protocolFields.integer("minor"))
        if (protocol.major != WireLimits.PROTOCOL_MAJOR) {
            reject(WireRejection.INCOMPATIBLE_PROTOCOL, "${protocolFields.path}/major")
        }
        if (f.text("mode", min = 1, max = WireLimits.MAX_CAPABILITY_LENGTH) != "read-only") {
            reject(WireRejection.NOT_READ_ONLY, "${f.path}/mode")
        }
        val advertised =
            f.array("capabilities", WireLimits.MAX_CAPABILITIES) { item, path ->
                textOf(item, path, min = 1, max = WireLimits.MAX_CAPABILITY_LENGTH)
            }
        val visibility = f.obj("visibility")
        return SessionData(
            protocol = protocol,
            // Unknown capabilities are dropped here, so no later code can branch on one.
            capabilities = ReadCapability.entries.filterTo(LinkedHashSet()) { it.wire in advertised },
            visibility = visibility.oneOf("runs", RunVisibility.entries) { it.wire },
            workflowIds =
                visibility.array("workflowIds", WireLimits.MAX_ROWS) { item, path ->
                    textOf(item, path, min = 1, max = WireLimits.MAX_ID_LENGTH)
                },
        )
    }

    private fun runs(f: Fields) =
        RunsPage(
            items = f.array("items", WireLimits.MAX_ROWS) { item, path -> run(Fields(asObj(item, path), path)) },
            nextCursor = f.textOrNull("nextCursor", min = 1, max = WireLimits.MAX_CURSOR_LENGTH),
            truncated = f.bool("truncated"),
            restartRequired = f.bool("restartRequired"),
        )

    private fun run(f: Fields): RunSummary {
        val steps =
            f.array("steps", WireLimits.MAX_ROWS) { item, path ->
                val step = Fields(asObj(item, path), path)
                StepSummary(step.id("stepRunId"), step.id("nodeId"), step.oneOf("status", RunStatus.entries) { it.wire })
            }
        val artifacts = f.references("artifacts")
        val completeness = f.obj("detailCompleteness")
        val stepsCompleteness = completeness.oneOf("steps", Completeness.entries) { it.wire }
        val artifactsCompleteness = completeness.oneOf("artifacts", Completeness.entries) { it.wire }
        // "Omitted" with rows would let a screen show part of a list as if it were none of it.
        if (stepsCompleteness == Completeness.OMITTED && steps.isNotEmpty()) {
            reject(WireRejection.INCONSISTENT, "${f.path}/steps")
        }
        if (artifactsCompleteness == Completeness.OMITTED && artifacts.isNotEmpty()) {
            reject(WireRejection.INCONSISTENT, "${f.path}/artifacts")
        }
        return RunSummary(
            id = f.id("id"),
            workflowId = f.id("workflowId"),
            title = f.text("title", min = 0, max = WireLimits.MAX_SUMMARY_LENGTH),
            status = f.oneOf("status", RunStatus.entries) { it.wire },
            updatedAt = f.instant("updatedAt"),
            observedSeq = f.integer("observedSeq"),
            steps = steps,
            artifacts = artifacts,
            stepsCompleteness = stepsCompleteness,
            artifactsCompleteness = artifactsCompleteness,
        )
    }

    private fun approvals(f: Fields) =
        ApprovalsPage(
            items =
                f.array("items", WireLimits.MAX_ROWS) { item, path ->
                    val a = Fields(asObj(item, path), path)
                    ApprovalSummary(
                        runId = a.id("runId"),
                        stepRunId = a.id("stepRunId"),
                        requestId = a.id("requestId"),
                        lifetime = a.oneOf("lifetime", ApprovalLifetime.entries) { it.wire },
                        status = a.oneOf("status", ApprovalStatus.entries) { it.wire },
                        summary = a.text("summary", min = 0, max = WireLimits.MAX_SUMMARY_LENGTH),
                        ownerAvailability = a.oneOf("ownerAvailability", OwnerAvailability.entries) { it.wire },
                        evidence = a.oneOf("evidence", EvidenceCompleteness.entries) { it.wire },
                        artifacts = a.references("artifacts"),
                    )
                },
            nextCursor = f.textOrNull("nextCursor", min = 1, max = WireLimits.MAX_CURSOR_LENGTH),
            truncated = f.bool("truncated"),
            restartRequired = f.bool("restartRequired"),
        )

    private fun artifact(f: Fields): ArtifactData {
        val availability = f.oneOf("availability", ArtifactAvailability.entries) { it.wire }
        val text = if (f.has("text")) f.text("text", min = 0, max = WireLimits.MAX_TEXT_BYTES) else null
        // Text is required when available and forbidden otherwise: an omission class must never
        // arrive with content, and "available" must never arrive empty-handed.
        if ((availability == ArtifactAvailability.AVAILABLE) != (text != null)) {
            reject(WireRejection.INCONSISTENT, "${f.path}/text")
        }
        if (text != null && text.toByteArray(Charsets.UTF_8).size > WireLimits.MAX_TEXT_BYTES) {
            reject(WireRejection.OUT_OF_RANGE, "${f.path}/text")
        }
        return ArtifactData(
            runId = f.id("runId"),
            stepRunId = f.id("stepRunId"),
            artifactId = f.id("artifactId"),
            contentRevision = f.id("contentRevision"),
            mediaType = f.oneOf("mediaType", MediaType.entries) { it.wire },
            availability = availability,
            text = text,
            truncated = f.bool("truncated"),
        )
    }

    private fun connection(f: Fields) =
        ConnectionData(
            state = f.oneOf("state", ConnectionState.entries) { it.wire },
            freshness = f.oneOf("freshness", Freshness.entries) { it.wire },
            lastSuccessAt = f.instantOrNull("lastSuccessAt"),
            reason = f.oneOf("reason", ConnectionReason.entries) { it.wire },
        )

    private fun invalidation(f: Fields) =
        InvalidationData(
            collection = f.oneOf("collection", InvalidatedCollection.entries) { it.wire },
            runId = f.textOrNull("runId", min = 1, max = WireLimits.MAX_ID_LENGTH),
            seq = f.integerOrNull("seq"),
            reason = f.oneOf("reason", InvalidationReason.entries) { it.wire },
        )

    private fun reject(reason: WireRejection, path: String): Nothing = throw WireRejected(reason, path)

    private fun asObj(value: JsonValue, path: String): JsonValue.Obj =
        value as? JsonValue.Obj ?: reject(WireRejection.WRONG_TYPE, path)

    private fun textOf(value: JsonValue, path: String, min: Int, max: Int): String {
        val text = (value as? JsonValue.Str ?: reject(WireRejection.WRONG_TYPE, path)).value
        // Lengths count code points, as JSON Schema does, so every platform agrees on the bound.
        val length = text.codePointCount(0, text.length)
        if (length < min || length > max) reject(WireRejection.OUT_OF_RANGE, path)
        return text
    }

    /**
     * A non-negative integer no larger than [WireLimits.MAX_SAFE_INTEGER], however it is written
     * (`10`, `1.0e1`, `10.000`). Every step here costs time bounded by [MAX_INTEGER_TOKEN] alone:
     * the token is bounded before a BigDecimal is built, a value below one is refused before it
     * is rescaled (rescaling `1e-999999999` would compute ten to that power), and no step
     * normalizes digit by digit (`stripTrailingZeros` divides once per trailing zero).
     */
    private fun integerOf(value: JsonValue, path: String): Long {
        val token = (value as? JsonValue.Num ?: reject(WireRejection.WRONG_TYPE, path)).token
        // No integer this contract carries needs more characters than this to be written.
        if (token.length > MAX_INTEGER_TOKEN) reject(WireRejection.OUT_OF_RANGE, path)
        // Grammar-valid tokens such as 1e9999999999 overflow BigDecimal's int scale and throw.
        val number =
            try {
                BigDecimal(token)
            } catch (_: NumberFormatException) {
                reject(WireRejection.OUT_OF_RANGE, path)
            }
        if (number.signum() < 0 || number > MAX_SAFE) reject(WireRejection.OUT_OF_RANGE, path)
        if (number.signum() == 0) return 0L
        // Between 0 and 1 exclusive: a fraction. Checked by magnitude, without rescaling.
        if (number.precision() - number.scale() <= 0) reject(WireRejection.WRONG_TYPE, path)
        // Now 1 <= value <= 2^53 - 1, so the scale lies within the token's length either way.
        val integral =
            try {
                number.setScale(0, RoundingMode.UNNECESSARY)
            } catch (_: ArithmeticException) {
                reject(WireRejection.WRONG_TYPE, path)
            }
        return integral.longValueExact()
    }

    /**
     * RFC 3339 in UTC only: `Z`, seconds required, a fraction optional. The contract's times are
     * UTC, and @orrery/protocol's `z.iso.datetime()` accepts no other offset, no hour 24 and no
     * leap second. Digits past the nanosecond are accepted and dropped.
     */
    private fun instantOf(value: JsonValue, path: String): Instant {
        val text = textOf(value, path, min = 1, max = 64)
        val match = RFC3339_UTC.matchEntire(text) ?: reject(WireRejection.WRONG_TYPE, path)
        val fraction = match.groupValues[2].take(9)
        return try {
            Instant.parse(match.groupValues[1] + (if (fraction.isEmpty()) "" else ".$fraction") + "Z")
        } catch (_: DateTimeParseException) {
            // Well formed, and not a date: 2026-02-30, month 13.
            reject(WireRejection.WRONG_TYPE, path)
        }
    }

    private const val MAX_INTEGER_TOKEN = 64

    /**
     * The time fields are checked here, not by Instant.parse, which also takes hour 24 and second
     * 60; the date is left to Instant.parse, which refuses a day the month does not have.
     */
    private val RFC3339_UTC =
        Regex("([0-9]{4}-[0-9]{2}-[0-9]{2}T(?:[01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9])(?:\\.([0-9]+))?Z")

    private val MAX_SAFE = BigDecimal.valueOf(WireLimits.MAX_SAFE_INTEGER)
    private val UUID = Regex("[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}")

    /** The required-field reader for one JSON object. Every miss is a refusal, never a default. */
    private class Fields(private val obj: JsonValue.Obj, val path: String) {
        fun has(name: String): Boolean = obj.members.containsKey(name)

        private fun at(name: String) = "$path/$name"

        private fun required(name: String): JsonValue = obj.members[name] ?: reject(WireRejection.MISSING_FIELD, at(name))

        /** Present and not null. */
        private fun value(name: String): JsonValue =
            required(name).also { if (it is JsonValue.Null) reject(WireRejection.WRONG_TYPE, at(name)) }

        /** Present, and null allowed: the key itself may never be absent. */
        private fun nullable(name: String): JsonValue? = required(name).takeUnless { it is JsonValue.Null }

        fun obj(name: String) = Fields(asObj(value(name), at(name)), at(name))

        fun objOrNull(name: String) = nullable(name)?.let { Fields(asObj(it, at(name)), at(name)) }

        fun text(name: String, min: Int, max: Int) = textOf(value(name), at(name), min, max)

        fun textOrNull(name: String, min: Int, max: Int) = nullable(name)?.let { textOf(it, at(name), min, max) }

        fun id(name: String) = text(name, min = 1, max = WireLimits.MAX_ID_LENGTH)

        fun uuid(name: String) = id(name).also { if (!UUID.matches(it)) reject(WireRejection.WRONG_TYPE, at(name)) }

        fun integer(name: String) = integerOf(value(name), at(name))

        fun integerOrNull(name: String) = nullable(name)?.let { integerOf(it, at(name)) }

        fun instant(name: String) = instantOf(value(name), at(name))

        fun instantOrNull(name: String) = nullable(name)?.let { instantOf(it, at(name)) }

        fun bool(name: String) = (value(name) as? JsonValue.Bool ?: reject(WireRejection.WRONG_TYPE, at(name))).value

        fun <T> oneOf(name: String, values: List<T>, wire: (T) -> String): T {
            val text = (value(name) as? JsonValue.Str ?: reject(WireRejection.WRONG_TYPE, at(name))).value
            return values.firstOrNull { wire(it) == text } ?: reject(WireRejection.UNKNOWN_VALUE, at(name))
        }

        fun <T> array(name: String, max: Int, item: (JsonValue, String) -> T): List<T> {
            val items = (value(name) as? JsonValue.Arr ?: reject(WireRejection.WRONG_TYPE, at(name))).items
            if (items.size > max) reject(WireRejection.OUT_OF_RANGE, at(name))
            return items.mapIndexed { index, element -> item(element, "${at(name)}/$index") }
        }

        fun references(name: String): List<ArtifactRef> =
            array(name, WireLimits.MAX_ROWS) { item, itemPath ->
                val ref = Fields(asObj(item, itemPath), itemPath)
                ArtifactRef(ref.id("runId"), ref.id("stepRunId"), ref.id("artifactId"))
            }
    }
}
