// Test support: loads the shared fixtures from packages/protocol/fixtures/mobile-v1/ by
// relative path (never a copy), applies the cases' JSON Pointer patch dialect, and writes a
// JSONValue back to bytes so a test can feed a variant through the decoder.

import Foundation
@testable import OrreryWire

public enum Fixtures {
    /// packages/protocol/fixtures/mobile-v1/, found from this file's own location.
    public static let directory: URL = {
        var url = URL(fileURLWithPath: #filePath)
        // Fixtures.swift, Fixtures, Tests, OrreryKit, ios, apps: six levels up is the repo root.
        for _ in 0..<6 { url.deleteLastPathComponent() }
        return url.appendingPathComponent("packages/protocol/fixtures/mobile-v1", isDirectory: true)
    }()

    public static func load(_ name: String) throws -> JSONValue {
        let data = try Data(contentsOf: directory.appendingPathComponent("\(name).json"))
        // The fixture files are read strictly, but deeper than a packet: cases.json holds the depth
        // cases as values a few levels down.
        switch StrictJSONReader.read([UInt8](data), maxDepth: 64) {
        case .success(let value): return value
        case .failure(let refusal): throw FixtureError.unreadable(name, refusal.reason.rawValue)
        }
    }

    /// The members of an object fixture file, by id and in order.
    public static func entries(_ name: String) throws -> [(id: String, value: JSONValue)] {
        guard case .object(let members) = try load(name) else { throw FixtureError.shape(name) }
        return members.map { ($0.key, $0.value) }
    }

    public static let packets = try! entries("packets")
    public static let notifications = try! entries("notifications")
    public static let local = try! entries("local")
    public static let cases: [Case] = {
        guard case .array(let items) = try! load("cases") else { fatalError("cases.json is not an array") }
        return items.map(Case.init)
    }()
    public static let scenarios: [Scenario] = {
        guard case .array(let items) = try! load("scenarios") else { fatalError("scenarios.json is not an array") }
        return items.map(Scenario.init)
    }()

    public static func packet(_ id: String) -> JSONValue { packets.first { $0.id == id }!.value }

    /// commands.json (#476): command results, submit parameters and one command's signing bytes.
    public static let commands = try! entries("commands")
    public static func command(_ id: String) -> JSONValue { commands.first { $0.id == id }!.value }
    /// command-cases.json: variants of commands.json entries, each accepted or refused with zod's path.
    public static let commandCases: [CommandCase] = {
        guard case .array(let items) = try! load("command-cases") else { fatalError("command-cases.json is not an array") }
        return items.map { CommandCase($0) }
    }()

    /// phone-gates.json (protocol 2.172): a phone gate's attention packet, its two answers'
    /// presentations, Orrery's words, and cases each accepted or refused with zod's path.
    public static let phoneGates = try! entries("phone-gates")
    public static func phoneGate(_ id: String) -> JSONValue { phoneGates.first { $0.id == id }!.value }
    public static let phoneGateCases: [CommandCase] = {
        guard case .array(let items) = phoneGate("cases") else { fatalError("phone-gates.json cases") }
        return items.map { CommandCase($0, file: "phone-gates") }
    }()

    /// files.json (#2548): a run's files as they are listed, described and sent.
    public static let files = try! entries("files")
    public static func file(_ id: String) -> JSONValue { files.first { $0.id == id }!.value }
    /// file-cases.json: variants of files.json entries, in the shape of command-cases.json.
    public static let fileCases: [CommandCase] = {
        guard case .array(let items) = try! load("file-cases") else { fatalError("file-cases.json is not an array") }
        return items.map { CommandCase($0, file: "files") }
    }()

    /// A base fixture from packets, notifications or local, or a materialized case.
    public static func fixture(_ id: String) -> JSONValue? {
        if let base = (packets + notifications + local).first(where: { $0.id == id }) { return base.value }
        return cases.first { $0.id == id }?.materialize()
    }

    public static func isPacket(_ id: String) -> Bool { packets.contains { $0.id == id } }
    public static func isNotification(_ id: String) -> Bool { notifications.contains { $0.id == id } }
    public static func isLocal(_ id: String) -> Bool { local.contains { $0.id == id } }
}

public enum FixtureError: Error {
    case unreadable(String, String)
    case shape(String)
}

/// One entry of cases.json.
public struct Case: Sendable {
    public struct Change: Sendable {
        public let path: [String]
        public let value: JSONValue?
        public let remove: Bool
        /// JSON source spliced verbatim into the serialized body at `path`, for number forms and
        /// escapes a parsed value would lose.
        public let raw: String?
    }

    public let id: String
    public let base: String
    public let changes: [Change]
    public let accepts: Bool
    public let reason: MobileRejectReason?
    /// Bytes put in front of the serialized body.
    public let bytePrefix: [UInt8]

    init(_ value: JSONValue) {
        func text(_ key: String) -> String? {
            if case .string(let s)? = value[member: key] { return s }
            return nil
        }
        id = text("id")!
        base = text("base")!
        accepts = text("decode") == "accept"
        reason = text("reason").flatMap(MobileRejectReason.init(rawValue:))
        guard case .array(let raw)? = value[member: "changes"] else { fatalError("\(id): changes") }
        changes = raw.map(Change.init)
        let hex = Array((text("bytePrefix") ?? "").utf8)
        bytePrefix = stride(from: 0, to: hex.count, by: 2).map {
            UInt8(String(decoding: hex[$0..<($0 + 2)], as: UTF8.self), radix: 16)!
        }
    }

    /// The base fixture with `changes` applied in order (fixtures/mobile-v1/README.md). A `raw`
    /// change leaves a placeholder string that only ``bytes`` replaces.
    public func materialize() -> JSONValue {
        Fixtures.fixture(base)!.applying(changes)
    }

    /// The case as the bytes a consumer decodes: `raw` text spliced in verbatim, `bytePrefix` in front.
    public var bytes: [UInt8] {
        var text = materialize().jsonText
        for (index, change) in changes.enumerated() {
            guard let raw = change.raw else { continue }
            let marker = JSONValue.quoted(Case.Change.rawMarker(index))
            guard let range = text.range(of: marker) else { fatalError("\(id): raw marker") }
            text.replaceSubrange(range, with: raw)
        }
        return bytePrefix + Array(text.utf8)
    }
}

extension Case.Change {
    /// One `{ "path", "value" | "remove" }` entry, the path a JSON Pointer.
    init(_ change: JSONValue) {
        guard case .string(let pointer)? = change[member: "path"] else { fatalError("pointer") }
        path = pointer.dropFirst().split(separator: "/", omittingEmptySubsequences: false).map {
            $0.replacingOccurrences(of: "~1", with: "/").replacingOccurrences(of: "~0", with: "~")
        }
        value = change[member: "value"]
        remove = change[member: "remove"] == .bool(true)
        if case .string(let text)? = change[member: "raw"] { raw = text } else { raw = nil }
    }

    /// A string no fixture holds, standing in for a `raw` change until the case is serialized.
    static func rawMarker(_ index: Int) -> String { "@@mobile-v1-raw-\(index)@@" }
}

extension JSONValue {
    /// This value with `changes` applied in order.
    public func applying(_ changes: [Case.Change]) -> JSONValue {
        var result = self
        for (index, change) in changes.enumerated() {
            let value = change.raw != nil ? .string(Case.Change.rawMarker(index)) : change.value
            result = result.setting(change.path[...], to: change.remove ? nil : value)
        }
        return result
    }
}

/// One entry of command-cases.json: a commands.json entry with changes, and the schema that reads it.
public struct CommandCase: Sendable {
    public let id: String
    public let base: String
    /// `catalog`, `presentation` or `receipt`.
    public let schema: String
    public let changes: [Case.Change]
    public let accepts: Bool
    public let reason: MobileRejectReason?
    public let path: String?
    /// The fixture file the base is read from: `commands`, `phone-gates` or `files`.
    public let file: String

    init(_ value: JSONValue, file: String = "commands") {
        self.file = file
        func text(_ key: String) -> String? {
            if case .string(let s)? = value[member: key] { return s }
            return nil
        }
        id = text("id")!
        base = text("base")!
        schema = text("schema")!
        accepts = text("decode") == "accept"
        reason = text("reason").flatMap(MobileRejectReason.init(rawValue:))
        path = text("path")
        guard case .array(let raw)? = value[member: "changes"] else { fatalError("\(id): changes") }
        changes = raw.map(Case.Change.init)
    }

    public func materialize() -> JSONValue {
        let base =
            switch file {
            case "phone-gates": Fixtures.phoneGate(base)
            case "files": Fixtures.file(base)
            default: Fixtures.command(base)
            }
        return base.applying(changes)
    }
}

/// One entry of scenarios.json.
public struct Scenario: Sendable {
    public struct Step: Sendable {
        public let event: String
        public let fixture: String?
        public let ticket: String?
        public let generation: Int?
        public let seconds: Double?
        public let count: Int?
        public let route: String?
        /// What a `begin-read` reads: `session`, `runs`, `attention`. Absent, the resource of the
        /// scenario's first reply on that ticket.
        public let resource: String?
        /// Changes applied to a delivered fixture, in the shape cases.json uses.
        public let changes: [Case.Change]
    }

    public let id: String
    public let steps: [Step]
    public let expected: [String]

    init(_ value: JSONValue) {
        func text(_ v: JSONValue?) -> String? {
            if case .string(let s)? = v { return s }
            return nil
        }
        func number(_ v: JSONValue?) -> Double? {
            if case .number(let n)? = v { return n }
            return nil
        }
        id = text(value[member: "id"])!
        guard case .array(let rawSteps)? = value[member: "steps"], case .array(let rawExpected)? = value[member: "expected"]
        else { fatalError("scenario shape") }
        steps = rawSteps.map { step in
            Step(
                event: text(step[member: "event"])!, fixture: text(step[member: "fixture"]),
                ticket: text(step[member: "ticket"]), generation: number(step[member: "generation"]).map { Int($0) },
                seconds: number(step[member: "seconds"]), count: number(step[member: "count"]).map { Int($0) },
                route: text(step[member: "route"]), resource: text(step[member: "resource"]),
                changes: {
                    guard case .array(let raw)? = step[member: "changes"] else { return [] }
                    return raw.map(Case.Change.init)
                }())
        }
        expected = rawExpected.compactMap(text)
    }
}

extension JSONValue {
    /// This value with the member or index at `path` set to `value`, or removed when nil.
    public func setting(_ path: ArraySlice<String>, to value: JSONValue?) -> JSONValue {
        guard let head = path.first else { return value ?? .null }
        let rest = path.dropFirst()
        switch self {
        case .object(var members):
            if let index = members.firstIndex(where: { $0.key == head }) {
                if rest.isEmpty && value == nil {
                    members.remove(at: index)
                } else {
                    members[index] = JSONMember(head, members[index].value.setting(rest, to: value))
                }
            } else if let value {
                members.append(JSONMember(head, JSONValue.null.setting(rest, to: value)))
            }
            return .object(members)
        case .array(var items):
            let index = Int(head)!
            if rest.isEmpty && value == nil {
                items.remove(at: index)
            } else {
                items[index] = items[index].setting(rest, to: value)
            }
            return .array(items)
        default:
            fatalError("cannot set \(head) inside a scalar")
        }
    }

    public func setting(_ path: String..., to value: JSONValue?) -> JSONValue {
        setting(path[...], to: value)
    }

    /// Serialized as compact JSON text, members in order.
    public var jsonText: String {
        switch self {
        case .null: return "null"
        case .bool(let flag): return flag ? "true" : "false"
        case .number(let number):
            if number.rounded(.towardZero) == number, abs(number) < 1e18 { return String(Int64(number)) }
            return "\(number)"
        case .decimal(let text): return text
        case .string(let text): return Self.quoted(text)
        case .array(let items): return "[" + items.map(\.jsonText).joined(separator: ",") + "]"
        case .object(let members):
            return "{" + members.map { Self.quoted($0.key) + ":" + $0.value.jsonText }.joined(separator: ",") + "}"
        }
    }

    public var bytes: [UInt8] { Array(jsonText.utf8) }

    public static func quoted(_ text: String) -> String {
        var out = "\""
        for scalar in text.unicodeScalars {
            switch scalar {
            case "\"": out += "\\\""
            case "\\": out += "\\\\"
            case "\n": out += "\\n"
            case "\r": out += "\\r"
            case "\t": out += "\\t"
            default:
                if scalar.value < 0x20 {
                    out += "\\u" + String(format: "%04x", scalar.value)
                } else {
                    out.unicodeScalars.append(scalar)
                }
            }
        }
        return out + "\""
    }

    /// Equality that ignores member order, for comparing a re-encoded model with its fixture.
    public func sameContent(as other: JSONValue) -> Bool {
        switch (self, other) {
        case (.object(let a), .object(let b)):
            guard a.count == b.count else { return false }
            return a.allSatisfy { member in
                guard let match = other[member: member.key] else { return false }
                return member.value.sameContent(as: match)
            }
        case (.array(let a), .array(let b)):
            return a.count == b.count && zip(a, b).allSatisfy { $0.sameContent(as: $1) }
        default:
            return self == other
        }
    }
}

/// Tests/Vectors/pairing-vectors.json: bytes computed by the daemon's own TypeScript
/// (generate-pairing-vectors.ts), read with the strict reader.
public enum PairingVectors {
    public static let value: JSONValue = {
        var url = URL(fileURLWithPath: #filePath)
        url.deleteLastPathComponent()
        url.deleteLastPathComponent()
        let data = try! Data(contentsOf: url.appendingPathComponent("Vectors/pairing-vectors.json"))
        guard case .success(let value) = StrictJSONReader.read([UInt8](data), maxDepth: 64, maxBytes: 1 << 22) else {
            fatalError("pairing-vectors.json does not read")
        }
        return value
    }()

    public static func string(_ value: JSONValue?) -> String {
        guard case .string(let text)? = value else { fatalError("not a string") }
        return text
    }

    public static func list(_ name: String) -> [JSONValue] {
        guard case .array(let items)? = value[member: name] else { fatalError("no \(name)") }
        return items
    }

    public static func hex(_ text: String) -> [UInt8] {
        var out: [UInt8] = []
        var index = text.startIndex
        while index < text.endIndex {
            let next = text.index(index, offsetBy: 2)
            out.append(UInt8(text[index..<next], radix: 16)!)
            index = next
        }
        return out
    }
}
