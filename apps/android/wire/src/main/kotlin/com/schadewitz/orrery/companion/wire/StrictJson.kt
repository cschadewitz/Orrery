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
     * length and most numbers are never read. A declared integer field builds its own, from a
     * token of bounded length (PacketDecoder.integerOf).
     */
    data class Num(val token: String) : JsonValue

    data class Str(val value: String) : JsonValue

    data class Arr(val items: List<JsonValue>) : JsonValue

    data class Obj(val members: Map<String, JsonValue>) : JsonValue
}

/**
 * Parses JSON the way the contract requires and general-purpose parsers do not: oversized input,
 * invalid UTF-8, duplicate keys, a value nested deeper than [WireLimits.MAX_DEPTH] (the root
 * is depth 0) and numbers that do not fit a finite double are all refused, anywhere in the document, before a model is built.
 * It has no dependencies, so the same code runs in the app and in a plain JVM test.
 *
 * A refusal from here carries no path: a key in untrusted input is itself untrusted text, and
 * a rejection must stay safe to log.
 */
internal object StrictJson {
    fun parse(bytes: ByteArray): JsonValue {
        if (bytes.size > WireLimits.MAX_PACKET_BYTES) throw WireRejected(WireRejection.TOO_LARGE, "")
        val text =
            try {
                Charsets.UTF_8
                    .newDecoder()
                    .onMalformedInput(CodingErrorAction.REPORT)
                    .onUnmappableCharacter(CodingErrorAction.REPORT)
                    .decode(ByteBuffer.wrap(bytes))
                    .toString()
            } catch (_: CharacterCodingException) {
                throw WireRejected(WireRejection.INVALID_UTF8, "")
            }
        val parser = Parser(text)
        parser.skipWhitespace()
        val value = parser.value(depth = 0, path = "")
        parser.skipWhitespace()
        if (!parser.atEnd()) parser.malformed("")
        return value
    }

    private class Parser(private val text: String) {
        private var at = 0

        fun atEnd(): Boolean = at >= text.length

        fun malformed(path: String): Nothing = throw WireRejected(WireRejection.MALFORMED_JSON, path)

        fun skipWhitespace() {
            while (at < text.length) {
                when (text[at]) {
                    ' ', '\t', '\n', '\r' -> at++
                    else -> return
                }
            }
        }

        /**
         * Depth counts the way validate.py's `bounds` and @orrery/protocol's reader do: the
         * outermost value is depth 0, a member or item is one deeper than its container, and any
         * value, container or scalar, deeper than [WireLimits.MAX_DEPTH] is refused.
         */
        fun value(depth: Int, path: String): JsonValue {
            if (depth > WireLimits.MAX_DEPTH) throw WireRejected(WireRejection.TOO_DEEP, path)
            if (atEnd()) malformed(path)
            return when (val c = text[at]) {
                '{' -> obj(depth, path)
                '[' -> arr(depth, path)
                '"' -> JsonValue.Str(string(path))
                't' -> literal("true", JsonValue.Bool(true), path)
                'f' -> literal("false", JsonValue.Bool(false), path)
                'n' -> literal("null", JsonValue.Null, path)
                else -> if (c == '-' || c in '0'..'9') number(path) else malformed(path)
            }
        }

        private fun literal(word: String, value: JsonValue, path: String): JsonValue {
            if (!text.startsWith(word, at)) malformed(path)
            at += word.length
            return value
        }

        private fun obj(depth: Int, path: String): JsonValue {
            at++ // {
            val members = LinkedHashMap<String, JsonValue>()
            skipWhitespace()
            if (!atEnd() && text[at] == '}') {
                at++
                return JsonValue.Obj(members)
            }
            while (true) {
                skipWhitespace()
                if (atEnd() || text[at] != '"') malformed(path)
                val key = string(path)
                if (members.containsKey(key)) throw WireRejected(WireRejection.DUPLICATE_KEY, path)
                skipWhitespace()
                if (atEnd() || text[at] != ':') malformed(path)
                at++
                skipWhitespace()
                members[key] = value(depth + 1, path)
                skipWhitespace()
                if (atEnd()) malformed(path)
                when (text[at++]) {
                    ',' -> continue
                    '}' -> return JsonValue.Obj(members)
                    else -> malformed(path)
                }
            }
        }

        private fun arr(depth: Int, path: String): JsonValue {
            at++ // [
            val items = ArrayList<JsonValue>()
            skipWhitespace()
            if (!atEnd() && text[at] == ']') {
                at++
                return JsonValue.Arr(items)
            }
            while (true) {
                skipWhitespace()
                items.add(value(depth + 1, path))
                skipWhitespace()
                if (atEnd()) malformed(path)
                when (text[at++]) {
                    ',' -> continue
                    ']' -> return JsonValue.Arr(items)
                    else -> malformed(path)
                }
            }
        }

        private fun string(path: String): String {
            at++ // opening quote
            val out = StringBuilder()
            while (true) {
                if (atEnd()) malformed(path)
                val c = text[at++]
                when {
                    c == '"' -> break
                    c == '\\' -> out.append(escape(path))
                    c < ' ' -> malformed(path)
                    else -> out.append(c)
                }
            }
            // An escaped lone surrogate (\ud800) is valid JSON grammar and invalid text.
            var i = 0
            while (i < out.length) {
                val c = out[i]
                if (c.isHighSurrogate()) {
                    if (i + 1 >= out.length || !out[i + 1].isLowSurrogate()) {
                        throw WireRejected(WireRejection.INVALID_UTF8, path)
                    }
                    i += 2
                } else if (c.isLowSurrogate()) {
                    throw WireRejected(WireRejection.INVALID_UTF8, path)
                } else {
                    i++
                }
            }
            return out.toString()
        }

        private fun escape(path: String): Char {
            if (atEnd()) malformed(path)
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
                    if (at + 4 > text.length) malformed(path)
                    var code = 0
                    repeat(4) {
                        // ASCII hex only. Character.digit would also take other scripts' digits
                        // (fullwidth, Arabic-Indic), which JSON does not allow in an escape.
                        val digit =
                            when (val hex = text[at++]) {
                                in '0'..'9' -> hex - '0'
                                in 'a'..'f' -> hex - 'a' + 10
                                in 'A'..'F' -> hex - 'A' + 10
                                else -> malformed(path)
                            }
                        code = code * 16 + digit
                    }
                    code.toChar()
                }
                else -> malformed(path)
            }
        }

        private fun number(path: String): JsonValue {
            val start = at
            if (text[at] == '-') at++
            if (atEnd()) malformed(path)
            if (text[at] == '0') {
                at++
            } else if (text[at] in '1'..'9') {
                digits()
            } else {
                malformed(path)
            }
            if (!atEnd() && text[at] == '.') {
                at++
                if (digits() == 0) malformed(path)
            }
            if (!atEnd() && (text[at] == 'e' || text[at] == 'E')) {
                at++
                if (!atEnd() && (text[at] == '+' || text[at] == '-')) at++
                if (digits() == 0) malformed(path)
            }
            val token = text.substring(start, at)
            // 1e400 is JSON grammar, and infinity in every consumer that reads doubles. The token
            // has passed the grammar above, so parseDouble reads it exactly as JSON does, in
            // time linear in its length, with the JS and Python consumers' rounding.
            if (token.toDouble().isInfinite()) throw WireRejected(WireRejection.NONFINITE_NUMBER, path)
            return JsonValue.Num(token)
        }

        private fun digits(): Int {
            val start = at
            while (at < text.length && text[at] in '0'..'9') at++
            return at - start
        }
    }
}
