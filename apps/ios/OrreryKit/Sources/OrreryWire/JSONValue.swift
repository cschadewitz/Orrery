// The JSON value tree the strict reader produces, before any packet schema reads it. Object
// members keep their order and their exact Unicode scalars: Swift's `String ==` treats
// canonically equivalent text as equal, which JSON (and the TypeScript decoder) does not.

/// One decoded JSON value. A number written in the integer lexical form is a double, as in
/// JavaScript, and always finite when the value came from ``MobileWire/decodeJSON(_:)``; `-0`
/// reads as 0. A number written with a fraction or an exponent is ``decimal(_:)``.
public enum JSONValue: Sendable, Hashable {
    case null
    case bool(Bool)
    case number(Double)
    /// A number written with a fraction or an exponent (`1.5`, `1.0`, `1e2`, `1e-400`), exactly as
    /// written. Every number the contract names is an integer, so no field of it takes one; a field
    /// this build does not know may carry one and is dropped.
    case decimal(String)
    case string(String)
    case array([JSONValue])
    case object([JSONMember])
}

/// One member of a JSON object, in the order it arrived.
public struct JSONMember: Sendable, Hashable {
    public let key: String
    public let value: JSONValue

    public init(_ key: String, _ value: JSONValue) {
        self.key = key
        self.value = value
    }
}

extension JSONValue {
    /// The member named exactly `key` (scalar by scalar), when this is an object that has one.
    public subscript(member key: String) -> JSONValue? {
        guard case .object(let members) = self else { return nil }
        return members.first { sameScalars($0.key, key) }?.value
    }
}

/// Exact equality of Unicode scalars, which is what JSON and JavaScript compare.
@inline(__always)
func sameScalars(_ left: String, _ right: String) -> Bool {
    left.unicodeScalars.elementsEqual(right.unicodeScalars)
}
