// The schema checker behind `MobileWire`: reads a JSONValue into the contract's models and
// collects issues in the order the TypeScript side's zod schemas do, so a refusal names the
// same first path. An issue either stops its value (a wrong type, a missing member, a bad
// integer, an unknown enum word) or lets checks continue (a length, a format, a refinement);
// unions and refinements depend on that difference exactly as zod's do.

struct SchemaIssue: Sendable {
    let path: [String]
    let aborts: Bool
}

struct SchemaChecker {
    private(set) var issues: [SchemaIssue] = []

    mutating func fail(_ path: [String], aborts: Bool) {
        issues.append(SchemaIssue(path: path, aborts: aborts))
    }

    func aborted(since start: Int) -> Bool {
        issues[start...].contains { $0.aborts }
    }

    var first: SchemaIssue? { issues.first }

    // MARK: - Leaves

    mutating func string(_ value: JSONValue?, _ path: [String], min: Int = 0, max: Int) -> String? {
        guard case .string(let text)? = value else {
            fail(path, aborts: true)
            return nil
        }
        // Unicode code points, as the contract counts every string limit: not UTF-16 units and
        // not grapheme clusters (`String.count`).
        let length = text.unicodeScalars.count
        var ok = true
        if length < min { fail(path, aborts: false); ok = false }
        if length > max { fail(path, aborts: false); ok = false }
        return ok ? text : nil
    }

    mutating func id(_ value: JSONValue?, _ path: [String]) -> String? {
        string(value, path, min: 1, max: MobileContract.idLength)
    }

    mutating func name(_ value: JSONValue?, _ path: [String]) -> String? {
        string(value, path, min: 1, max: MobileContract.nameLength)
    }

    mutating func cursor(_ value: JSONValue?, _ path: [String]) -> String? {
        string(value, path, min: 1, max: MobileContract.cursorLength)
    }

    mutating func formatted(_ value: JSONValue?, _ path: [String], _ matches: (String) -> Bool) -> String? {
        guard case .string(let text)? = value else {
            fail(path, aborts: true)
            return nil
        }
        guard matches(text) else {
            fail(path, aborts: false)
            return nil
        }
        return text
    }

    mutating func uuid(_ value: JSONValue?, _ path: [String]) -> String? {
        formatted(value, path, Formats.isUUID)
    }

    mutating func instant(_ value: JSONValue?, _ path: [String]) -> String? {
        formatted(value, path, Formats.isUTCDateTime)
    }

    /// A nonnegative integer no larger than 2^53 - 1, written in the integer lexical form: a
    /// ``JSONValue/decimal(_:)`` is refused here whatever its value.
    mutating func count(_ value: JSONValue?, _ path: [String]) -> Int? {
        guard case .number(let number)? = value, number.isFinite else {
            fail(path, aborts: true)
            return nil
        }
        guard number.rounded(.towardZero) == number else {
            fail(path, aborts: true)
            return nil
        }
        var ok = true
        if abs(number) > Double(MobileContract.maxSafeInteger) { fail(path, aborts: false); ok = false }
        if number < 0 { fail(path, aborts: false); ok = false }
        if number > Double(MobileContract.maxSafeInteger) { fail(path, aborts: false); ok = false }
        return ok ? Int(number) : nil
    }

    mutating func literal(_ value: JSONValue?, _ path: [String], _ expected: Int) -> Int? {
        guard case .number(let number)? = value, number == Double(expected) else {
            fail(path, aborts: true)
            return nil
        }
        return expected
    }

    mutating func bool(_ value: JSONValue?, _ path: [String]) -> Bool? {
        guard case .bool(let flag)? = value else {
            fail(path, aborts: true)
            return nil
        }
        return flag
    }

    mutating func word<E: RawRepresentable & CaseIterable>(_ value: JSONValue?, _ path: [String], _: E.Type) -> E?
    where E.RawValue == String {
        if case .string(let text)? = value,
            let match = E.allCases.first(where: { sameScalars($0.rawValue, text) })
        {
            return match
        }
        fail(path, aborts: true)
        return nil
    }

    /// Absent is fine; present must read (so `null` is refused).
    mutating func optional<T>(_ value: JSONValue?, _ read: (inout SchemaChecker, JSONValue?) -> T?) -> T?? {
        guard let value else { return .some(nil) }
        guard let result = read(&self, value) else { return nil }
        return .some(result)
    }

    /// `null`, or a value the reader accepts.
    mutating func nullable<T>(_ value: JSONValue?, _ read: (inout SchemaChecker, JSONValue?) -> T?) -> T?? {
        if case .null? = value { return .some(nil) }
        guard let result = read(&self, value) else { return nil }
        return .some(result)
    }

    // MARK: - Containers

    /// The members of an object, or nil (with an issue) when the value is not one.
    mutating func object(_ value: JSONValue?, _ path: [String]) -> JSONValue? {
        guard case .object? = value else {
            fail(path, aborts: true)
            return nil
        }
        return value
    }

    mutating func array<T>(
        _ value: JSONValue?, _ path: [String], max: Int,
        _ element: (inout SchemaChecker, JSONValue, [String]) -> T?
    ) -> [T]? {
        guard case .array(let items)? = value else {
            fail(path, aborts: true)
            return nil
        }
        let start = issues.count
        var result: [T] = []
        var ok = true
        for (index, item) in items.enumerated() {
            if let read = element(&self, item, path + [String(index)]) { result.append(read) } else { ok = false }
        }
        if aborted(since: start) { return nil }
        if items.count > max { fail(path, aborts: false); ok = false }
        return ok ? result : nil
    }

    /// zod's union: the first option that reads cleanly wins; otherwise, if exactly one option
    /// failed without aborting, its issues stand; otherwise one aborting issue at the union.
    mutating func union<T>(_ path: [String], _ options: [(inout SchemaChecker) -> T?]) -> T? {
        var results: [(T?, SchemaChecker)] = []
        for option in options {
            var checker = SchemaChecker()
            let value = option(&checker)
            if checker.issues.isEmpty, let value { return value }
            results.append((value, checker))
        }
        let standing = results.filter { !$0.1.aborted(since: 0) }
        if standing.count == 1 {
            issues.append(contentsOf: standing[0].1.issues)
        } else {
            fail(path, aborts: true)
        }
        return nil
    }

    /// An object-level refinement: runs only when nothing inside the object aborted.
    mutating func refine(since start: Int, _ path: [String], _ holds: () -> Bool) {
        if aborted(since: start) { return }
        if !holds() { fail(path, aborts: false) }
    }
}

/// The string formats zod applies: `z.uuid()`, and `z.iso.datetime()` narrowed to UTC with whole
/// seconds or exactly three fraction digits (what `toISOString` writes).
enum Formats {
    static func isUUID(_ text: String) -> Bool {
        let bytes = Array(text.utf8)
        guard bytes.count == 36 else { return false }
        if text == "00000000-0000-0000-0000-000000000000" || text == "ffffffff-ffff-ffff-ffff-ffffffffffff" {
            return true
        }
        for (index, byte) in bytes.enumerated() {
            switch index {
            case 8, 13, 18, 23:
                if byte != UInt8(ascii: "-") { return false }
            case 14:
                if !(UInt8(ascii: "1")...UInt8(ascii: "8")).contains(byte) { return false }
            case 19:
                if !"89abAB".utf8.contains(byte) { return false }
            default:
                if !isHex(byte) { return false }
            }
        }
        return true
    }

    static func isUTCDateTime(_ text: String) -> Bool {
        let b = Array(text.utf8)
        func digits(_ from: Int, _ count: Int) -> Int? {
            guard from + count <= b.count else { return nil }
            var value = 0
            for byte in b[from..<(from + count)] {
                guard isDigit(byte) else { return nil }
                value = value * 10 + Int(byte - UInt8(ascii: "0"))
            }
            return value
        }
        func at(_ index: Int, _ char: Character) -> Bool { index < b.count && b[index] == char.asciiValue! }
        guard let year = digits(0, 4), at(4, "-"), let month = digits(5, 2), at(7, "-"), let day = digits(8, 2),
            at(10, "T"), let hour = digits(11, 2), at(13, ":"), let minute = digits(14, 2), at(16, ":"),
            let second = digits(17, 2)
        else { return false }
        let leap = year % 100 == 0 ? (year / 100) % 4 == 0 : year % 4 == 0
        let days: Int
        switch month {
        case 1, 3, 5, 7, 8, 10, 12: days = 31
        case 4, 6, 9, 11: days = 30
        case 2: days = leap ? 29 : 28
        default: return false
        }
        guard (1...days).contains(day), hour <= 23, minute <= 59, second <= 59 else { return false }
        var index = 19
        if at(index, ".") {
            index += 1
            let digitsStart = index
            while index < b.count && isDigit(b[index]) { index += 1 }
            if index - digitsStart != 3 { return false }
        }
        return at(index, "Z") && index + 1 == b.count
    }

    private static func isDigit(_ byte: UInt8) -> Bool { byte >= UInt8(ascii: "0") && byte <= UInt8(ascii: "9") }

    private static func isHex(_ byte: UInt8) -> Bool {
        isDigit(byte) || (UInt8(ascii: "a")...UInt8(ascii: "f")).contains(byte)
            || (UInt8(ascii: "A")...UInt8(ascii: "F")).contains(byte)
    }
}
