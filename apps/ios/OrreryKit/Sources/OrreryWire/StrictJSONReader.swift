// The strict pre-decoder: bytes to a JSONValue under the same rules as `decodeMobileJson` in
// packages/protocol/src/mobile.ts. It refuses an oversized body, invalid UTF-8, a byte order mark,
// duplicate member names, a lone surrogate escape, numbers no double holds and nesting past the
// limit before any model is built, and it reports the same reason the TypeScript reader reports
// for the same bytes. A number written with a fraction or an exponent comes back as
// `JSONValue.decimal`, which no integer field accepts.

/// Reads one JSON value from bytes, refusing what Foundation's JSON parsers let through.
struct StrictJSONReader {
    private struct Refused: Error {
        let reason: MobileRejectReason
    }

    private let bytes: [UInt8]
    private let maxDepth: Int
    private var at = 0

    private init(_ bytes: [UInt8], maxDepth: Int) {
        self.bytes = bytes
        self.maxDepth = maxDepth
    }

    /// `maxDepth` is the contract's own outside tests: the shared fixture files hold the depth
    /// cases one level inside a list, so the test support reads them with a deeper limit.
    static func read(
        _ bytes: [UInt8], maxDepth: Int = MobileContract.maxDepth, maxBytes: Int = MobileContract.packetBytes
    ) -> Result<JSONValue, MobileRefusal> {
        if bytes.count > maxBytes { return .failure(MobileRefusal(.tooLarge)) }
        if !isWellFormedUTF8(bytes) { return .failure(MobileRefusal(.invalidUTF8)) }
        var reader = StrictJSONReader(bytes, maxDepth: maxDepth)
        do {
            let value = try reader.value(depth: 0)
            reader.skip()
            if reader.at != bytes.count { throw Refused(reason: .invalidJSON) }
            return .success(value)
        } catch let refused as Refused {
            return .failure(MobileRefusal(refused.reason))
        } catch {
            return .failure(MobileRefusal(.invalidJSON))
        }
    }

    /// The WHATWG decoder's notion of valid UTF-8: no overlongs, no surrogates, nothing past U+10FFFF.
    static func isWellFormedUTF8(_ bytes: [UInt8]) -> Bool {
        var index = 0
        let count = bytes.count
        while index < count {
            let lead = bytes[index]
            if lead < 0x80 {
                index += 1
                continue
            }
            var trailing = 0
            var lower: UInt8 = 0x80
            var upper: UInt8 = 0xBF
            switch lead {
            case 0xC2...0xDF: trailing = 1
            case 0xE0: trailing = 2; lower = 0xA0
            case 0xE1...0xEC, 0xEE...0xEF: trailing = 2
            case 0xED: trailing = 2; upper = 0x9F
            case 0xF0: trailing = 3; lower = 0x90
            case 0xF1...0xF3: trailing = 3
            case 0xF4: trailing = 3; upper = 0x8F
            default: return false
            }
            guard index + trailing < count else { return false }
            let second = bytes[index + 1]
            guard second >= lower && second <= upper else { return false }
            if trailing >= 2 {
                for offset in 2...trailing where bytes[index + offset] & 0xC0 != 0x80 {
                    return false
                }
            }
            index += trailing + 1
        }
        return true
    }

    // MARK: - Grammar

    private static let quote = UInt8(ascii: "\"")
    private static let backslash = UInt8(ascii: "\\")

    private var current: UInt8? { at < bytes.count ? bytes[at] : nil }

    private func bad() -> Refused { Refused(reason: .invalidJSON) }

    mutating func skip() {
        while at < bytes.count {
            switch bytes[at] {
            case 0x20, 0x09, 0x0A, 0x0D: at += 1
            default: return
            }
        }
    }

    private mutating func value(depth: Int) throws -> JSONValue {
        if depth > maxDepth { throw Refused(reason: .tooDeep) }
        skip()
        switch current {
        case UInt8(ascii: "{"): return try object(depth: depth)
        case UInt8(ascii: "["): return try array(depth: depth)
        case Self.quote: return .string(try string())
        default: break
        }
        for (word, literal) in [("true", JSONValue.bool(true)), ("false", .bool(false)), ("null", .null)]
        where startsWith(word) {
            at += word.utf8.count
            return literal
        }
        return try number()
    }

    private mutating func object(depth: Int) throws -> JSONValue {
        var members: [JSONMember] = []
        var seen = Set<[UInt16]>()
        at += 1
        skip()
        if current == UInt8(ascii: "}") {
            at += 1
            return .object(members)
        }
        while true {
            skip()
            guard current == Self.quote else { throw bad() }
            let key = try string()
            // UTF-16 units, as JavaScript compares keys; never Swift's canonical equivalence.
            if !seen.insert(Array(key.utf16)).inserted { throw Refused(reason: .duplicateKey) }
            skip()
            guard current == UInt8(ascii: ":") else { throw bad() }
            at += 1
            members.append(JSONMember(key, try value(depth: depth + 1)))
            skip()
            if current == UInt8(ascii: "}") {
                at += 1
                return .object(members)
            }
            guard current == UInt8(ascii: ",") else { throw bad() }
            at += 1
        }
    }

    private mutating func array(depth: Int) throws -> JSONValue {
        var items: [JSONValue] = []
        at += 1
        skip()
        if current == UInt8(ascii: "]") {
            at += 1
            return .array(items)
        }
        while true {
            items.append(try value(depth: depth + 1))
            skip()
            if current == UInt8(ascii: "]") {
                at += 1
                return .array(items)
            }
            guard current == UInt8(ascii: ",") else { throw bad() }
            at += 1
        }
    }

    private func startsWith(_ word: String) -> Bool {
        let utf8 = Array(word.utf8)
        guard at + utf8.count <= bytes.count else { return false }
        return bytes[at..<(at + utf8.count)].elementsEqual(utf8)
    }

    /// One string token: find its end the way the TypeScript reader does, then apply JSON's
    /// escape and control-character rules to it.
    private mutating func string() throws -> String {
        let open = at
        at += 1
        while at < bytes.count && bytes[at] != Self.quote {
            at += bytes[at] == Self.backslash ? 2 : 1
        }
        if at >= bytes.count { throw bad() }
        let close = at
        at += 1
        return try Self.unescape(bytes, from: open + 1, to: close)
    }

    private static func unescape(_ bytes: [UInt8], from start: Int, to end: Int) throws -> String {
        var out: [UInt8] = []
        out.reserveCapacity(end - start)
        var index = start
        func hex4(_ at: Int) throws -> UInt32 {
            guard at + 4 <= end else { throw Refused(reason: .invalidJSON) }
            var result: UInt32 = 0
            for byte in bytes[at..<(at + 4)] {
                let digit: UInt32
                switch byte {
                case UInt8(ascii: "0")...UInt8(ascii: "9"): digit = UInt32(byte - UInt8(ascii: "0"))
                case UInt8(ascii: "a")...UInt8(ascii: "f"): digit = UInt32(byte - UInt8(ascii: "a") + 10)
                case UInt8(ascii: "A")...UInt8(ascii: "F"): digit = UInt32(byte - UInt8(ascii: "A") + 10)
                default: throw Refused(reason: .invalidJSON)
                }
                result = result << 4 | digit
            }
            return result
        }
        while index < end {
            let byte = bytes[index]
            if byte < 0x20 { throw Refused(reason: .invalidJSON) }
            if byte != backslash {
                out.append(byte)
                index += 1
                continue
            }
            guard index + 1 < end else { throw Refused(reason: .invalidJSON) }
            switch bytes[index + 1] {
            case quote: out.append(quote)
            case backslash: out.append(backslash)
            case UInt8(ascii: "/"): out.append(UInt8(ascii: "/"))
            case UInt8(ascii: "b"): out.append(0x08)
            case UInt8(ascii: "f"): out.append(0x0C)
            case UInt8(ascii: "n"): out.append(0x0A)
            case UInt8(ascii: "r"): out.append(0x0D)
            case UInt8(ascii: "t"): out.append(0x09)
            case UInt8(ascii: "u"):
                var code = try hex4(index + 2)
                index += 6
                if (0xD800...0xDBFF).contains(code) {
                    // A high surrogate needs its low half. A lone one is not Unicode text, and
                    // every consumer refuses it as invalid JSON, in a value or a member name.
                    guard index + 1 < end, bytes[index] == backslash, bytes[index + 1] == UInt8(ascii: "u")
                    else { throw Refused(reason: .invalidJSON) }
                    let low = try hex4(index + 2)
                    guard (0xDC00...0xDFFF).contains(low) else { throw Refused(reason: .invalidJSON) }
                    code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00)
                    index += 6
                } else if (0xDC00...0xDFFF).contains(code) {
                    throw Refused(reason: .invalidJSON)
                }
                guard let scalar = Unicode.Scalar(code) else { throw Refused(reason: .invalidJSON) }
                out.append(contentsOf: Array(String(Character(scalar)).utf8))
                continue
            default:
                throw Refused(reason: .invalidJSON)
            }
            index += 2
        }
        return String(decoding: out, as: UTF8.self)
    }

    /// `-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?`: an integer read as a double like `Number()`
    /// does, anything with a fraction or an exponent kept as its text.
    private mutating func number() throws -> JSONValue {
        func isDigit(_ index: Int) -> Bool {
            index < bytes.count && bytes[index] >= UInt8(ascii: "0") && bytes[index] <= UInt8(ascii: "9")
        }
        let start = at
        var index = at
        if index < bytes.count && bytes[index] == UInt8(ascii: "-") { index += 1 }
        if index < bytes.count && bytes[index] == UInt8(ascii: "0") {
            index += 1
        } else if isDigit(index) {
            while isDigit(index) { index += 1 }
        } else {
            throw bad()
        }
        if index < bytes.count && bytes[index] == UInt8(ascii: ".") && isDigit(index + 1) {
            index += 1
            while isDigit(index) { index += 1 }
        }
        if index < bytes.count && (bytes[index] == UInt8(ascii: "e") || bytes[index] == UInt8(ascii: "E")) {
            var exponent = index + 1
            if exponent < bytes.count && (bytes[exponent] == UInt8(ascii: "+") || bytes[exponent] == UInt8(ascii: "-")) {
                exponent += 1
            }
            if isDigit(exponent) {
                while isDigit(exponent) { exponent += 1 }
                index = exponent
            }
        }
        at = index
        let text = String(decoding: bytes[start..<index], as: UTF8.self)
        // `1e400` is valid JSON and reads as infinity. Refused wherever it sits, known field or not.
        guard let number = Double(text), number.isFinite else { throw Refused(reason: .nonfiniteNumber) }
        // A fraction or an exponent keeps its text: an integer field refuses it whatever the double
        // rounds to (`1.0`, `1e-400`), while a field this build does not know may still carry one.
        if text.utf8.contains(where: { $0 == UInt8(ascii: ".") || $0 == UInt8(ascii: "e") || $0 == UInt8(ascii: "E") }) {
            return .decimal(text)
        }
        // `-0` is an integer written as one; it reads as 0.
        return .number(number == 0 ? 0 : number)
    }
}
