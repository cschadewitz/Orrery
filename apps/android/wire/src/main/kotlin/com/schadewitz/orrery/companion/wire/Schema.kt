// The schema checks behind the decoders, written so a refusal names the path @orrery/protocol names.
package com.schadewitz.orrery.companion.wire

import java.time.Instant
import java.time.format.DateTimeParseException

/**
 * A field path, as member names and indices. Reported joined with dots (`data.items.0.status`),
 * as `MobileDecodeResult.path` is. Never a value.
 */
internal typealias Path = List<String>

internal operator fun Path.div(name: String): Path = this + name

internal fun Path.dotted(): String = joinToString(".")

/**
 * What the TypeScript contract's schemas report, kept to the two things a consumer must match: the
 * first problem's path, in schema order, and whether a problem stops the checks after it.
 *
 * The contract reports the first issue its schema library finds. That library reads an object's
 * fields in the schema's order and collects every issue; a container over its size bound is one
 * issue before its elements are read; an object's own rule (`omitted` with rows, `text` exactly
 * when available, `seq` only with `runId`) runs only after its fields, and only if none of their
 * issues was a wrong type or an unknown value. A union of two shapes takes the first that fits;
 * if neither fits and exactly one failed only on bounds or formats, its issues stand, otherwise
 * the union itself is the issue. [abort] marks the issues that stop later checks: a wrong type,
 * a value not in an enumeration or literal, a missing field, an oversized container, a union that
 * nothing fit. Bounds on a string or a number, a format and an object's own rule do not.
 */
internal class Issues {
    private val paths = ArrayList<Path>()
    private val aborts = ArrayList<Boolean>()

    val size: Int get() = paths.size

    val first: Path? get() = paths.firstOrNull()

    fun add(path: Path, abort: Boolean) {
        paths += path
        aborts += abort
    }

    fun addAll(other: Issues) {
        paths += other.paths
        aborts += other.aborts
    }

    /** True when an issue since [start] stops the checks that follow it. */
    fun abortedSince(start: Int = 0): Boolean = (start until size).any { aborts[it] }

    fun string(value: JsonValue?, path: Path, min: Int = 0, max: Int = Int.MAX_VALUE, format: ((String) -> Boolean)? = null): String? {
        if (value !is JsonValue.Str) return wrong(path)
        val text = value.value
        // Lengths count code points (README rule 8). The strict reader refused every lone
        // surrogate, so a pair is always one code point here.
        val length = text.codePointCount(0, text.length)
        val start = size
        if (length < min) add(path, abort = false)
        if (length > max) add(path, abort = false)
        if (format != null && !format(text)) add(path, abort = false)
        return text.takeIf { size == start }
    }

    fun id(value: JsonValue?, path: Path): String? = string(value, path, min = 1, max = WireLimits.MAX_ID_LENGTH)

    fun name(value: JsonValue?, path: Path): String? = string(value, path, min = 1, max = WireLimits.MAX_NAME_LENGTH)

    fun uuid(value: JsonValue?, path: Path): String? = string(value, path, format = UUID::matches)

    fun instant(value: JsonValue?, path: Path): Instant? = string(value, path, format = Timestamps::valid)?.let(Timestamps::parse)

    fun bool(value: JsonValue?, path: Path): Boolean? = (value as? JsonValue.Bool)?.value ?: wrong(path)

    fun <T> oneOf(value: JsonValue?, path: Path, values: List<T>, wire: (T) -> String): T? {
        val text = (value as? JsonValue.Str)?.value
        return values.firstOrNull { wire(it) == text } ?: wrong(path)
    }

    /** An exact literal string, such as `mode`'s `read-only`. */
    fun literal(value: JsonValue?, path: Path, expected: String): Unit? = if ((value as? JsonValue.Str)?.value == expected) Unit else wrong(path)

    /** An exact literal integer, such as a major version or a fixed limit. */
    fun literal(value: JsonValue?, path: Path, expected: Long): Long? = expected.takeIf { Integers.exact(value) == expected } ?: wrong(path)

    /**
     * A version component, a sequence or a count: a nonnegative integer every consumer holds
     * exactly. Only the integer lexical form gets here; a number written with a fraction or an
     * exponent is a wrong type, whatever it rounds to (README rule 7). The token is never built
     * into a number past sixteen digits, so its cost is bounded whatever its length.
     */
    fun count(value: JsonValue?, path: Path): Long? {
        if (value !is JsonValue.Num || !value.integral) return wrong(path)
        val exact = Integers.exact(value)
        if (exact == null || exact < 0) {
            add(path, abort = false)
            return null
        }
        return exact
    }

    fun <T> obj(value: JsonValue?, path: Path, read: (Map<String, JsonValue>, Int) -> T?): T? {
        val members = membersOf(value) ?: return wrong(path)
        return read(members, size)
    }

    /** An object's own rule: checked only when none of its fields' issues stops it. */
    fun refine(start: Int, path: Path, holds: () -> Boolean) {
        if (!abortedSince(start) && !holds()) add(path, abort = false)
    }

    fun <T : Any> array(value: JsonValue?, path: Path, max: Int, item: (JsonValue, Path) -> T?): List<T>? {
        if (value !is JsonValue.Arr) return wrong(path)
        // An oversized container is refused before any element is read.
        if (value.items.size > max) return wrong(path)
        val start = size
        val items = value.items.mapIndexed { index, element -> item(element, path / index.toString()) }
        return if (size == start) items.map { checkNotNull(it) } else null
    }

    /** Two shapes, tried in order; see the class comment for which issues a miss reports. */
    fun <T : Any> union(path: Path, vararg options: (Issues) -> T?): T? {
        val misses = ArrayList<Issues>()
        for (option in options) {
            val issues = Issues()
            val result = option(issues)
            if (issues.size == 0) return checkNotNull(result)
            misses += issues
        }
        val standing = misses.filter { !it.abortedSince() }
        if (standing.size == 1) addAll(standing.single()) else add(path, abort = true)
        return null
    }

    private fun <T> wrong(path: Path): T? {
        add(path, abort = true)
        return null
    }

    private companion object {
        /** Versions 1 to 8 with the RFC 9562 variant, or the nil and max UUIDs, as `z.uuid()` reads them. */
        val UUID =
            Regex(
                "[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}" +
                    "|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff",
            )
    }
}

/**
 * The members of [value] as the contract's schemas see them, or null when it is not an object.
 *
 * One quirk is kept on purpose: @orrery/protocol reads a number written with a fraction or an
 * exponent as a `MobileJsonDecimal`, an object whose one member is `text`, the number as written.
 * Its schemas therefore take such a number where an object is expected and report the object's
 * first missing field (`schema: 1.0` is refused at `schema.major`, not at `schema`). Reading it
 * the same way here keeps every path equal to the TypeScript one. Nothing is accepted that would
 * otherwise be refused: no object in this contract is complete with a `text` member alone.
 */
internal fun membersOf(value: JsonValue?): Map<String, JsonValue>? =
    when {
        value is JsonValue.Obj -> value.members
        value is JsonValue.Num && !value.integral -> mapOf("text" to JsonValue.Str(value.token))
        else -> null
    }

internal object Integers {
    private const val SAFE_DIGITS = 16

    /**
     * The exact value of an integer-form token whose magnitude is at most 2^53 - 1, or null for
     * anything else: another type, a fraction or exponent, or a larger magnitude. `-0` is 0.
     */
    fun exact(value: JsonValue?): Long? {
        if (value !is JsonValue.Num || !value.integral) return null
        val digits = value.token.removePrefix("-")
        if (digits.length > SAFE_DIGITS) return null
        val magnitude = digits.toLong()
        if (magnitude > WireLimits.MAX_SAFE_INTEGER) return null
        return if (value.token.startsWith("-")) -magnitude else magnitude
    }
}

/**
 * RFC 3339 in UTC, with `Z`, and whole seconds or exactly three fraction digits: what
 * `Date.prototype.toISOString` writes, and what the contract's `instant` accepts (README rule 9).
 * The date part is the one `z.iso.datetime()` checks, leap years included, so no day the month
 * does not have, no hour 24 and no leap second gets through.
 */
internal object Timestamps {
    private val PATTERN =
        Regex(
            "(?:(?:[0-9]{2}[2468][048]|[0-9]{2}[13579][26]|[0-9]{2}0[48]|[02468][048]00|[13579][26]00)-02-29" +
                "|[0-9]{4}-(?:(?:0[13578]|1[02])-(?:0[1-9]|[12][0-9]|3[01])|(?:0[469]|11)-(?:0[1-9]|[12][0-9]|30)|02-(?:0[1-9]|1[0-9]|2[0-8])))" +
                "T(?:[01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9](?:\\.[0-9]{3})?Z",
        )

    fun valid(text: String): Boolean = PATTERN.matches(text) && parse(text) != null

    fun parse(text: String): Instant? =
        if (!PATTERN.matches(text)) {
            null
        } else {
            try {
                Instant.parse(text)
            } catch (_: DateTimeParseException) {
                null
            }
        }
}
