// The byte-level rules no JSON fixture can hold, generated here as the TypeScript tests generate
// them: size, UTF-8, duplicate keys, nonfinite numbers, depth, row and text limits, integer
// rules and the version checks. Each expectation matches packages/protocol/test/mobile-contract.test.ts.

import Foundation
import OrreryFixtures
import OrreryWire
import XCTest

final class StrictDecoderTests: XCTestCase {
    private func bytes(_ text: String) -> [UInt8] { Array(text.utf8) }

    private var session: String { Fixtures.packet("session").jsonText }

    private func extended(_ literal: String) -> [UInt8] {
        bytes(String(session.dropLast()) + ",\"futureField\":" + literal + "}")
    }

    // MARK: - Size

    func testCapsTheBodyBeforeParsingIt() {
        func padded(_ size: Int) -> [UInt8] {
            var body = Fixtures.packet("session").bytes
            body += [UInt8](repeating: 0x20, count: size - body.count)
            return body
        }
        XCTAssertNil(refusal(MobileWire.decodePacket(padded(MobileContract.packetBytes))))
        XCTAssertEqual(refusal(MobileWire.decodePacket(padded(MobileContract.packetBytes + 1))), MobileRefusal(.tooLarge))
        XCTAssertEqual(
            refusal(MobileWire.decodeJSON([UInt8](repeating: 0xFF, count: MobileContract.packetBytes + 1))),
            MobileRefusal(.tooLarge))
    }

    // MARK: - UTF-8

    func testRefusesInvalidUTF8() {
        for input: [UInt8] in [[0xFF], [0x22, 0xC3, 0x28, 0x22], [0x22, 0xED, 0xA0, 0x80, 0x22], [0x22, 0xC0, 0xAF, 0x22],
            [0x22, 0xF4, 0x90, 0x80, 0x80, 0x22], [0x22, 0xE2, 0x82, 0x22]]
        {
            XCTAssertEqual(refusal(MobileWire.decodeJSON(input)), MobileRefusal(.invalidUTF8), "\(input)")
        }
        XCTAssertEqual(try MobileWire.decodeJSON(bytes("\"é😀\"")).get(), .string("é😀"))
    }

    // MARK: - Duplicate keys

    func testRefusesARepeatedMemberName() {
        XCTAssertEqual(refusal(MobileWire.decodeJSON(bytes(#"{"kind":"runs","kind":"session"}"#))), MobileRefusal(.duplicateKey))
        XCTAssertEqual(refusal(MobileWire.decodePacket(extended(#"{"a":1,"a":2}"#))), MobileRefusal(.duplicateKey))
    }

    func testCanonicallyEquivalentKeysAreDistinctAsInJavaScript() throws {
        // "é" precomposed and decomposed: equal Swift Strings, different JSON member names.
        let value = try MobileWire.decodeJSON(bytes(#"{"é":1,"é":2}"#)).get()
        guard case .object(let members) = value else { return XCTFail("object") }
        XCTAssertEqual(members.count, 2)
        XCTAssertEqual(value[member: "e\u{301}"], .number(2))
        XCTAssertEqual(value[member: "\u{e9}"], .number(1))
    }

    func testAnEnumWordMatchesScalarForScalar() {
        // U+212A KELVIN SIGN is canonically equivalent to "K", but no contract word may match it.
        let value = Fixtures.packet("runs").setting("data", "items", "0", "status", to: .string("running\u{212A}"))
        XCTAssertEqual(refusal(MobileWire.parsePacket(value))?.reason, .invalid)
    }

    // MARK: - Numbers

    func testRefusesANumberNoDoubleHoldsWhereverItSits() {
        for literal in ["1e400", "-1e400", #"{"nested":[1e400]}"#] {
            XCTAssertEqual(refusal(MobileWire.decodePacket(extended(literal))), MobileRefusal(.nonfiniteNumber), literal)
        }
        for literal in ["NaN", "Infinity", "-Infinity"] {
            XCTAssertEqual(refusal(MobileWire.decodePacket(extended(literal))), MobileRefusal(.invalidJSON), literal)
        }
        let built = Fixtures.packet("session").setting("futureField", to: .array([.number(.infinity)]))
        XCTAssertEqual(refusal(MobileWire.parsePacket(built)), MobileRefusal(.nonfiniteNumber))
        // A finite fraction in a field nobody declared stays compatible.
        XCTAssertEqual(
            try MobileWire.decodePacket(extended(#"{"nested":[1e300,-1.5,true,null]}"#)).get(),
            try MobileWire.parsePacket(Fixtures.packet("session")).get())
    }

    func testHoldsVersionComponentsToExactNonnegativeIntegers() {
        for path in [["schema", "minor"], ["data", "protocol", "minor"]] {
            for (literal, ok) in [
                ("0", true), ("9007199254740991", true), ("9007199254740992", false), ("1" + String(repeating: "0", count: 100), false),
                ("-1", false), ("0.5", false), ("true", false),
            ] {
                let marked = Fixtures.packet("session").setting(path[...], to: .string("@"))
                let text = marked.jsonText.replacingOccurrences(of: "\"@\"", with: literal)
                XCTAssertEqual(refusal(MobileWire.decodePacket(bytes(text))) == nil, ok, "\(path) \(literal)")
            }
        }
    }

    func testTellsAVersionItDoesNotSpeakFromAMalformedOne() {
        func schema(_ major: JSONValue) -> JSONValue {
            Fixtures.packet("session").setting("schema", to: .object([JSONMember("major", major), JSONMember("minor", .number(0))]))
        }
        XCTAssertEqual(refusal(MobileWire.parsePacket(schema(.number(2)))), MobileRefusal(.schemaMajor))
        XCTAssertEqual(refusal(MobileWire.parsePacket(schema(.number(0)))), MobileRefusal(.schemaMajor))
        XCTAssertEqual(refusal(MobileWire.parsePacket(schema(.string("1"))))?.reason, .invalid)
        XCTAssertEqual(refusal(MobileWire.parsePacket(schema(.number(1.5))))?.reason, .invalid)
        for value: JSONValue in [.null, .array([]), .string("runs"), .number(7), .object([])] {
            XCTAssertEqual(refusal(MobileWire.parsePacket(value)), MobileRefusal(.invalid, path: "kind"))
        }
        XCTAssertEqual(refusal(MobileWire.parseInvalidated(.null)), MobileRefusal(.invalid, path: ""))
    }

    // MARK: - Grammar

    func testRefusesAnythingThatIsNotExactlyOneJSONValue() {
        for text in [
            "", " ", "{", #"{"a":1,}"#, "[1,]", "{'a':1}", #"{"a":01}"#, "1 2", "\"\n\"", #""\x""#, "tru",
            "\u{FEFF}{}", "{} x", #""\ud800""#, #""\udc00x""#, "-", "1.", ".5", "+1", #""\u12""#,
        ] {
            XCTAssertEqual(refusal(MobileWire.decodeJSON(bytes(text))), MobileRefusal(.invalidJSON), text.debugDescription)
        }
    }

    func testReadsWhatJSONParseReadsWhenTheTextIsWellFormed() throws {
        let text = #" {"a":[1,-2.5e3,"é\n\"",true,false,null,{}],"__proto__":{"b":[]},"":0,"s":"😀\/"} "#
        let expected = JSONValue.object([
            JSONMember(
                "a",
                .array([.number(1), .decimal("-2.5e3"), .string("é\n\""), .bool(true), .bool(false), .null, .object([])])),
            JSONMember("__proto__", .object([JSONMember("b", .array([]))])),
            JSONMember("", .number(0)),
            JSONMember("s", .string("😀/")),
        ])
        XCTAssertEqual(try MobileWire.decodeJSON(bytes(text)).get(), expected)
    }

    // MARK: - Depth

    func testBoundsNestingInAnUnknownFieldToo() {
        func nested(_ levels: Int) -> JSONValue {
            var leaf = JSONValue.string("leaf")
            for _ in 0..<levels { leaf = .object([JSONMember("next", leaf)]) }
            return Fixtures.packet("session").setting("futureField", to: leaf)
        }
        XCTAssertNil(refusal(MobileWire.decodePacket(nested(MobileContract.maxDepth - 1).bytes)))
        XCTAssertEqual(refusal(MobileWire.decodePacket(nested(MobileContract.maxDepth).bytes)), MobileRefusal(.tooDeep))
        XCTAssertEqual(refusal(MobileWire.parsePacket(nested(MobileContract.maxDepth))), MobileRefusal(.tooDeep))
        XCTAssertEqual(refusal(MobileWire.decodeJSON(bytes(String(repeating: "[", count: 100_000)))), MobileRefusal(.tooDeep))
    }

    // MARK: - Rows, text and lengths

    private func rows(_ count: Int, _ make: (Int) -> JSONValue) -> JSONValue { .array((0..<count).map(make)) }

    func testTakesAPageOf100RunsAndRefuses101() {
        let first = Fixtures.packet("runs")[member: "data"]![member: "items"]!
        guard case .array(let items) = first else { return XCTFail("items") }
        for (size, ok) in [(MobileContract.maxPageSize, true), (MobileContract.maxPageSize + 1, false)] {
            let page = rows(size) { index in items[0].setting("runId", to: .string("synthetic-row-\(index)")) }
            let value = Fixtures.packet("runs").setting("data", "items", to: page)
            XCTAssertEqual(refusal(MobileWire.decodePacket(value.bytes)) == nil, ok, "\(size)")
        }
    }

    func testBoundsARunsStepsAndArtifactReferencesApartFromThePage() {
        let run = Fixtures.packet("runs")[member: "data"]![member: "items"]!
        guard case .array(let items) = run else { return XCTFail("items") }
        for (field, key) in [("steps", "stepRunId"), ("artifacts", "artifactId")] {
            guard case .array(let children)? = items[1][member: field] else { return XCTFail(field) }
            for completeness in ["complete", "truncated"] {
                for (size, ok) in [(MobileContract.maxPageSize, true), (MobileContract.maxPageSize + 1, false)] {
                    let list = rows(size) { index in children[0].setting(key, to: .string("synthetic-child-\(index)")) }
                    let value = Fixtures.packet("runs")
                        .setting("data", "items", "1", field, to: list)
                        .setting("data", "items", "1", "detailCompleteness", field, to: .string(completeness))
                    XCTAssertEqual(refusal(MobileWire.decodePacket(value.bytes)) == nil, ok, "\(field) \(completeness) \(size)")
                }
            }
        }
    }

    func testBoundsAnAttentionPageAndItsEvidenceReferences() {
        let item = Fixtures.packet("attention")[member: "data"]![member: "items"]!
        guard case .array(let items) = item else { return XCTFail("items") }
        let page = Fixtures.packet("attention").setting("data", "items", to: rows(MobileContract.maxPageSize + 1) { _ in items[0] })
        XCTAssertEqual(refusal(MobileWire.parsePacket(page))?.reason, .invalid)
        let evidence = Fixtures.packet("attention").setting(
            "data", "items", "0", "evidence", "artifactIds",
            to: rows(MobileContract.maxPageSize + 1) { .string("synthetic-\($0)") })
        XCTAssertEqual(refusal(MobileWire.parsePacket(evidence))?.reason, .invalid)
    }

    func testMeasuresArtifactTextInUTF8Bytes() {
        func text(_ value: String) -> JSONValue { Fixtures.packet("artifact").setting("data", "text", to: .string(value)) }
        let half = MobileContract.textBytes / 2
        XCTAssertNil(refusal(MobileWire.decodePacket(text(String(repeating: "é", count: half)).bytes)))
        XCTAssertEqual(
            refusal(MobileWire.decodePacket(text(String(repeating: "é", count: half + 1)).bytes)), MobileRefusal(.textTooLarge))
        XCTAssertEqual(
            refusal(MobileWire.parsePacket(text(String(repeating: "x", count: MobileContract.textBytes + 1)))),
            MobileRefusal(.textTooLarge))
    }

    func testBoundsIdsTitlesSummariesCursorsAndCapabilities() {
        func long(_ count: Int) -> JSONValue { .string(String(repeating: "x", count: count)) }
        let edits: [(String, [String], JSONValue)] = [
            ("runs", ["data", "items", "0", "runId"], long(513)),
            ("runs", ["data", "items", "0", "title"], long(501)),
            ("runs", ["data", "nextCursor"], long(2049)),
            ("runs", ["revision"], long(513)),
            ("attention", ["data", "items", "0", "summary"], long(501)),
            ("session", ["data", "capabilities"], rows(33) { .string("capability-\($0)") }),
            ("session", ["data", "capabilities"], .array([long(81)])),
            ("runs", ["context", "workspaceId"], .string("not-a-uuid")),
            ("runs", ["asOf"], .string("2026-10-04T10:00:00+01:00")),
            ("runs", ["asOf"], .string("2026-02-29T10:00:00Z")),
            ("runs", ["asOf"], .string("2026-10-04T10:00Z")),
            ("runs", ["asOf"], .string("2026-10-04T10:00:00.1Z")),
            ("runs", ["asOf"], .string("2026-10-04T10:00:00.123456Z")),
        ]
        for (name, path, replacement) in edits {
            let value = Fixtures.packet(name).setting(path[...], to: replacement)
            XCTAssertEqual(refusal(MobileWire.parsePacket(value))?.reason, .invalid, path.joined(separator: "."))
        }
        let fits = Fixtures.packet("runs")
            .setting("data", "items", "0", "runId", to: long(512))
            .setting("data", "items", "0", "title", to: long(500))
            .setting("asOf", to: .string("2028-02-29T23:59:59.123Z"))
        XCTAssertNil(refusal(MobileWire.parsePacket(fits)))
        // Lengths count Unicode code points: 512 astral characters fit an id, 513 do not, and a
        // grapheme of several code points counts each one.
        let astral = { (count: Int) in
            Fixtures.packet("runs").setting("data", "items", "0", "runId", to: .string(String(repeating: "😀", count: count)))
        }
        XCTAssertNil(refusal(MobileWire.parsePacket(astral(512))))
        XCTAssertEqual(refusal(MobileWire.parsePacket(astral(513)))?.reason, .invalid)
        let graphemes = Fixtures.packet("runs").setting("data", "items", "0", "title", to: .string(String(repeating: "e\u{301}", count: 251)))
        XCTAssertEqual(refusal(MobileWire.parsePacket(graphemes))?.reason, .invalid)
    }
}
