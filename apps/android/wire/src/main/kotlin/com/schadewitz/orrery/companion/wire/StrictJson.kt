// A strict JSON reader for untrusted bytes: the first gate of the mobile read contract.
package com.schadewitz.orrery.companion.wire

import java.nio.ByteBuffer
import java.nio.charset.CharacterCodingException
import java.nio.charset.CodingErrorAction

/** A parsed JSON value. */
internal sealed interface JsonValue {
    data object Null : JsonValue

    data class Bool(val value: Boolean) : JsonValue

    /**
     * A number, kept as its raw token: grammar-checked and finite as a double, and nothing more.
     * No exact decimal is built here, because building one costs time quadratic in the token's
     * length and most numbers are never read.
     */
    data class Num(val token: String) : JsonValue {
        /**
         * Written in the integer lexical form, `-?(0|[1-9][0-9]*)`: no fraction and no exponent.
         * Only such a token can fill an integer field (README rule 7); `1.0`, `1e2` and `1e-400`
         * cannot, whatever double they round to. The decoder's `MobileJsonDecimal`, in effect.
         */
        val integral: Boolean get() = token.none { it == '.' || it == 'e' || it == 'E' }
    }

    data class Str(val value: String) : JsonValue

    data class Arr(val items: List<JsonValue>) : JsonValue

    data class Obj(val members: Map<String, JsonValue>) : JsonValue
}

/**
 * Parses JSON the way the contract requires and general-purpose parsers do not, in the order and
 * with the reasons of `decodeMobileJson` in @orrery/protocol: more than
 * [WireLimits.MAX_PACKET_BYTES] is `too-large` before anything is read; invalid UTF-8 is
 * `invalid-utf8`; a byte order mark, anything but exactly one JSON value, and a lone surrogate
 * escape (in a value or a member name) are `invalid-json`; a repeated member name is
 * `duplicate-key`; a number no double holds is `nonfinite-number`; a value deeper than
 * [WireLimits.MAX_DEPTH] (the root is depth 0) is `too-deep`. Each is refused wherever it sits,
 * in a field this build knows or not, before a model is built. It has no dependencies, so the
 * same code runs in the app and in a plain JVM test.
 *
 * A refusal from here carries no path: a key in untrusted input is itself untrusted text, and
 * a rejection must stay safe to log.
 */
internal object StrictJson {
    /**
     * [maxDepth] is raised for the fixture files, which hold packets inside cases, and by one for an
     * RPC envelope, which holds a packet one level down; [maxBytes] is raised by the envelope's own
     * allowance ([WireLimits.ENVELOPE_ALLOWANCE_BYTES]) for the same reason.
     */
    fun parse(bytes: ByteArray, maxDepth: Int = WireLimits.MAX_DEPTH, maxBytes: Int = WireLimits.MAX_PACKET_BYTES): JsonValue {
        if (bytes.size > maxBytes) throw WireRejected(WireRejection.TOO_LARGE)
        val text =
            try {
                Charsets.UTF_8
                    .newDecoder()
                    .onMalformedInput(CodingErrorAction.REPORT)
                    .onUnmappableCharacter(CodingErrorAction.REPORT)
                    .decode(ByteBuffer.wrap(bytes))
                    .toString()
            } catch (_: CharacterCodingException) {
                throw WireRejected(WireRejection.INVALID_UTF8)
            }
        // Java's decoder keeps a leading U+FEFF, which is not JSON whitespace: invalid-json below.
        val parser = Parser(text, maxDepth)
        parser.skipWhitespace()
        val value = parser.value(depth = 0)
        parser.skipWhitespace()
        if (!parser.atEnd()) parser.malformed()
        return value
    }

    private class Parser(private val text: String, private val maxDepth: Int) {
        private var at = 0

        fun atEnd(): Boolean = at >= text.length

        fun malformed(): Nothing = throw WireRejected(WireRejection.INVALID_JSON)

        fun skipWhitespace() {
            while (at < text.length) {
                when (text[at]) {
                    ' ', '\t', '\n', '\r' -> at++
                    else -> return
                }
            }
        }

        /**
         * Depth counts the way @orrery/protocol's reader does (README rule 6): the outermost value
         * is depth 0, a member or item is one deeper than its container, and any value, an empty
         * container or a scalar included, deeper than [WireLimits.MAX_DEPTH] is refused.
         */
        fun value(depth: Int): JsonValue {
            if (depth > maxDepth) throw WireRejected(WireRejection.TOO_DEEP)
            if (atEnd()) malformed()
            return when (val c = text[at]) {
                '{' -> obj(depth)
                '[' -> arr(depth)
                '"' -> JsonValue.Str(string())
                't' -> literal("true", JsonValue.Bool(true))
                'f' -> literal("false", JsonValue.Bool(false))
                'n' -> literal("null", JsonValue.Null)
                else -> if (c == '-' || c in '0'..'9') number() else malformed()
            }
        }

        private fun literal(word: String, value: JsonValue): JsonValue {
            if (!text.startsWith(word, at)) malformed()
            at += word.length
            return value
        }

        private fun obj(depth: Int): JsonValue {
            at++ // {
            val members = LinkedHashMap<String, JsonValue>()
            skipWhitespace()
            if (!atEnd() && text[at] == '}') {
                at++
                return JsonValue.Obj(members)
            }
            while (true) {
                skipWhitespace()
                if (atEnd() || text[at] != '"') malformed()
                val key = string()
                if (members.containsKey(key)) throw WireRejected(WireRejection.DUPLICATE_KEY)
                skipWhitespace()
                if (atEnd() || text[at] != ':') malformed()
                at++
                skipWhitespace()
                members[key] = value(depth + 1)
                skipWhitespace()
                if (atEnd()) malformed()
                when (text[at++]) {
                    ',' -> continue
                    '}' -> return JsonValue.Obj(members)
                    else -> malformed()
                }
            }
        }

        private fun arr(depth: Int): JsonValue {
            at++ // [
            val items = ArrayList<JsonValue>()
            skipWhitespace()
            if (!atEnd() && text[at] == ']') {
                at++
                return JsonValue.Arr(items)
            }
            while (true) {
                skipWhitespace()
                items.add(value(depth + 1))
                skipWhitespace()
                if (atEnd()) malformed()
                when (text[at++]) {
                    ',' -> continue
                    ']' -> return JsonValue.Arr(items)
                    else -> malformed()
                }
            }
        }

        private fun string(): String {
            at++ // opening quote
            val out = StringBuilder()
            while (true) {
                if (atEnd()) malformed()
                val c = text[at++]
                when {
                    c == '"' -> break
                    c == '\\' -> out.append(escape())
                    c < ' ' -> malformed()
                    else -> out.append(c)
                }
            }
            // An escaped lone surrogate (\ud800) is valid JSON grammar and not Unicode text: the
            // contract refuses it as invalid-json, in a value or a member name (README rule 5).
            var i = 0
            while (i < out.length) {
                val c = out[i]
                if (c.isHighSurrogate()) {
                    if (i + 1 >= out.length || !out[i + 1].isLowSurrogate()) {
                        malformed()
                    }
                    i += 2
                } else if (c.isLowSurrogate()) {
                    malformed()
                } else {
                    i++
                }
            }
            return out.toString()
        }

        private fun escape(): Char {
            if (atEnd()) malformed()
            return when (text[at++]) {
                '"' -> '"'
                '\\' -> '\\'
                '/' -> '/'
                'b' -> '\b'
                'f' -> '\u000C'
                'n' -> '\n'
                'r' -> '\r'
                't' -> '\t'
                'u' -> {
                    if (at + 4 > text.length) malformed()
                    var code = 0
                    repeat(4) {
                        // ASCII hex only. Character.digit would also take other scripts' digits
                        // (fullwidth, Arabic-Indic), which JSON does not allow in an escape.
                        val digit =
                            when (val hex = text[at++]) {
                                in '0'..'9' -> hex - '0'
                                in 'a'..'f' -> hex - 'a' + 10
                                in 'A'..'F' -> hex - 'A' + 10
                                else -> malformed()
                            }
                        code = code * 16 + digit
                    }
                    code.toChar()
                }
                else -> malformed()
            }
        }

        private fun number(): JsonValue {
            val start = at
            if (text[at] == '-') at++
            if (atEnd()) malformed()
            if (text[at] == '0') {
                at++
            } else if (text[at] in '1'..'9') {
                digits()
            } else {
                malformed()
            }
            if (!atEnd() && text[at] == '.') {
                at++
                if (digits() == 0) malformed()
            }
            if (!atEnd() && (text[at] == 'e' || text[at] == 'E')) {
                at++
                if (!atEnd() && (text[at] == '+' || text[at] == '-')) at++
                if (digits() == 0) malformed()
            }
            val token = text.substring(start, at)
            // 1e400 is JSON grammar, and infinity in every consumer that reads doubles. The token
            // has passed the grammar above, so parseDouble reads it exactly as JSON does, in
            // time linear in its length, with the JS and Python consumers' rounding.
            if (token.toDouble().isInfinite()) throw WireRejected(WireRejection.NONFINITE_NUMBER)
            return JsonValue.Num(token)
        }

        private fun digits(): Int {
            val start = at
            while (at < text.length && text[at] in '0'..'9') at++
            return at - start
        }
    }
}
