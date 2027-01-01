// Fetching a run's files (#2548) against a stand-in daemon that serves the fixtures' picture or
// made-up bytes: what is asked for, what is checked before a file is handed over, what a closed
// screen leaves, and when the phone waits, asks or gives up.

import Foundation
import OrreryFixtures
@testable import OrreryTransport
import OrreryVault
@testable import OrreryWire
import XCTest

/// `mobile.fileStat` and `mobile.filePiece` for one file.
private final class FileDaemon: @unchecked Sendable {
    typealias Override = @Sendable (RecordedCall, Int) throws -> HTTPReply?
    let bytes: [UInt8]
    let hash: String
    let stat: MobileFileStat
    private let lock = NSLock()
    private var override: Override = { _, _ in nil }
    private var pieces = 0
    private(set) var http: StubHTTP!

    /// `bytes` as the fixtures' screenshot, or those of `stat`'s own size when `size` is given.
    init(_ bytes: [UInt8], size: Int? = nil) {
        self.bytes = bytes
        hash = OrrerySHA256.hex(bytes)
        guard case .success(var stat) = MobileWire.parseFileStat(Fixtures.file("stat")) else { fatalError() }
        stat.contentHash = hash
        stat.file?.size = size ?? bytes.count
        self.stat = stat
        http = StubHTTP { [unowned self] call in try answer(call) }
    }

    /// Answer the nth piece call (from 0) otherwise, or throw as a failing network does.
    func instead(_ override: @escaping Override) {
        lock.withLock { self.override = override }
    }

    var offsets: [Int] {
        http.calls.filter { $0.method == "mobile.filePiece" }.map { Self.number($0, "offset") }
    }

    private func answer(_ call: RecordedCall) throws -> HTTPReply {
        XCTAssertEqual(call.method, "mobile.filePiece")
        let (override, count) = lock.withLock {
            pieces += 1
            return (self.override, pieces - 1)
        }
        return try override(call, count) ?? piece(call)
    }

    func piece(_ call: RecordedCall, bytes other: [UInt8]? = nil) -> HTTPReply {
        let bytes = other ?? self.bytes
        let offset = Self.number(call, "offset")
        let end = min(offset + Self.number(call, "length"), bytes.count)
        return StubHTTP.ok(
            call,
            Fixtures.file("piece").setting("contentHash", to: .string(hash)).setting("offset", to: .number(Double(offset)))
                .setting("data", to: .string(Data(bytes[offset..<end]).base64EncodedString()))
                .setting("size", to: .number(Double(stat.file!.size))))
    }

    private static func number(_ call: RecordedCall, _ name: String) -> Int {
        guard case .number(let value)? = call.params?[member: name] else { return -1 }
        return Int(value)
    }
}

private final class StubCost: NetworkCostSource, @unchecked Sendable {
    private let lock = NSLock()
    private var cost: NetworkCost
    init(_ cost: NetworkCost) { self.cost = cost }
    func current() -> NetworkCost { lock.withLock { cost } }
    func become(_ cost: NetworkCost) { lock.withLock { self.cost = cost } }
}

/// Records each wait and returns at once.
private final class Waits: @unchecked Sendable {
    private let lock = NSLock()
    private var waited: [Double] = []
    var seconds: [Double] { lock.withLock { waited } }
    var clock: TransportClock {
        TransportClock(wall: { Packets.wallStart }, monotonic: { 0 }, sleep: { [self] seconds in lock.withLock { waited.append(seconds) } })
    }
}

private actor Seen {
    private(set) var progress: [Int] = []
    func add(_ received: Int) { progress.append(received) }
}

final class FileFetcherTests: XCTestCase {
    private static let picture: [UInt8] = ["piece", "piece-last"].flatMap { id in
        [UInt8](Data(base64Encoded: Fixtures.file(id)[member: "data"]!.stringValue!)!)
    }
    private static let piece = MobileFileContract.pieceBytes
    private var root: URL!
    private var cache: FileCache!
    private let waits = Waits()

    override func setUpWithError() throws {
        root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        cache = FileCache(root: root)
        try cache.open(enrollmentId: Packets.enrollment.enrollmentId)
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: root)
    }

    private func fetcher(_ http: StubHTTP, cost: any NetworkCostSource = StubCost(.free)) throws -> FileFetcher {
        try FileFetcher(enrollment: Packets.enrollment, http: http, cache: cache, cost: cost, clock: waits.clock)
    }

    /// A description as `describe` gives it now.
    private func described(_ stat: MobileFileStat) throws -> DescribedFile {
        try DescribedFile(stat: stat, lease: XCTUnwrap(cache.lease(enrollmentId: Packets.enrollment.enrollmentId)))
    }

    /// Bytes that differ from piece to piece.
    private func made(_ count: Int) -> [UInt8] {
        (0..<count).map { UInt8(truncatingIfNeeded: $0 &* 31 &+ $0 >> 12) }
    }

    private func storedNames() -> [String] {
        let files = FileManager.default.enumerator(atPath: root.path)?.compactMap { $0 as? String } ?? []
        return files.map { ($0 as NSString).lastPathComponent }.filter { $0.contains(".") }.sorted()
    }

    private func url(_ fetch: FileFetch, file: StaticString = #filePath, line: UInt = #line) throws -> URL {
        guard case .fetched(let fetched) = fetch else {
            XCTFail("not fetched: \(fetch)", file: file, line: line)
            throw TransportFailure.cancelled
        }
        return fetched.url
    }

    func testDescribesAFile() async throws {
        let http = StubHTTP { StubHTTP.ok($0, Fixtures.file("stat")) }
        let ref = MobileFileRef.media(runId: "synthetic-run-waiting", mediaId: "synthetic-media-screenshot")
        let stat = try await fetcher(http).describe(ref).get().stat
        XCTAssertEqual(stat.state, .available)
        XCTAssertEqual(http.calls.first?.method, "mobile.fileStat")
        XCTAssertEqual(http.calls.first?.params, Fixtures.file("stat-request"))

        // The same words about another file are not an answer.
        let other = await (try fetcher(http)).describe(.artifact(artifactId: "another"))
        XCTAssertEqual(other, .failure(.unreadable))
        // Nor are words for another phone.
        http.answer { StubHTTP.ok($0, Fixtures.file("stat").setting("context", "enrollmentId", to: .string("another-phone"))) }
        let foreign = await (try fetcher(http)).describe(ref)
        XCTAssertEqual(foreign, .failure(.unreadable))
    }

    func testFetchesTheFixturesPictureAndHandsOverALocalFile() async throws {
        let daemon = FileDaemon(Self.picture)
        XCTAssertEqual(daemon.hash, Fixtures.file("stat")[member: "contentHash"]?.stringValue)
        let fetcher = try fetcher(daemon.http)
        let file = try url(await fetcher.fetch(described(daemon.stat)))
        XCTAssertTrue(file.isFileURL)
        XCTAssertFalse(file.absoluteString.contains(Packets.enrollment.token))
        XCTAssertFalse(file.path.contains("checkout"), "a file's own name is never a path")
        XCTAssertEqual([UInt8](try Data(contentsOf: file)), Self.picture)
        let call = try XCTUnwrap(daemon.http.calls.first)
        XCTAssertEqual(call.params?[member: "ref"], Fixtures.file("piece-request")[member: "ref"])
        XCTAssertEqual(call.params?[member: "contentHash"], Fixtures.file("piece-request")[member: "contentHash"])
        // Opened again: from the phone.
        _ = try url(await fetcher.fetch(described(daemon.stat)))
        XCTAssertEqual(daemon.http.calls.count, 1)
    }

    func testAsksForPieceAfterPiece() async throws {
        let bytes = made(2 * Self.piece + 10)
        let daemon = FileDaemon(bytes)
        let seen = Seen()
        let file = try url(await fetcher(daemon.http).fetch(described(daemon.stat)) { received, _ in await seen.add(received) })
        XCTAssertEqual([UInt8](try Data(contentsOf: file)), bytes)
        XCTAssertEqual(daemon.offsets, [0, Self.piece, 2 * Self.piece])
        let progress = await seen.progress
        XCTAssertEqual(progress, [0, Self.piece, 2 * Self.piece, bytes.count])
        XCTAssertEqual(storedNames(), ["\(daemon.hash).png"])
    }

    func testAClosedScreenStopsTheFetchAndTheNextOneGoesOn() async throws {
        let bytes = made(2 * Self.piece)
        let daemon = FileDaemon(bytes)
        let fetcher = try fetcher(daemon.http)
        let shown = try described(daemon.stat)
        let screen = Task {
            await fetcher.fetch(shown) { received, _ in
                if received > 0 { withUnsafeCurrentTask { $0?.cancel() } }
            }
        }
        let stopped = await screen.value
        XCTAssertEqual(stopped, .failed(.cancelled))
        XCTAssertEqual(daemon.offsets, [0])
        XCTAssertEqual(storedNames(), ["\(daemon.hash).part"])
        let file = try url(await fetcher.fetch(described(daemon.stat)))
        XCTAssertEqual(daemon.offsets, [0, Self.piece])
        XCTAssertEqual([UInt8](try Data(contentsOf: file)), bytes)
    }

    func testBytesThatAreNotTheDescribedOnesAreNeverHandedOver() async throws {
        let daemon = FileDaemon(Self.picture)
        let forged = [UInt8](repeating: 7, count: Self.picture.count)
        daemon.instead { [unowned daemon] call, _ in daemon.piece(call, bytes: forged) }
        let result = try await fetcher(daemon.http).fetch(described(daemon.stat))
        XCTAssertEqual(result, .failed(.damaged))
        XCTAssertEqual(daemon.offsets, [0], "bytes that all came from this fetch are not asked for twice")
        XCTAssertEqual(storedNames(), [])
    }

    func testAPartWithWrongBytesIsFetchedOnceMoreFromTheStart() async throws {
        let bytes = made(Self.piece + 5)
        let daemon = FileDaemon(bytes)
        let part = try cache.draft(contentHash: daemon.hash, size: bytes.count, lease: described(daemon.stat).lease)
        try part.append([UInt8](repeating: 7, count: Self.piece))
        let file = try url(await fetcher(daemon.http).fetch(described(daemon.stat)))
        XCTAssertEqual(daemon.offsets, [Self.piece, 0, Self.piece])
        XCTAssertEqual([UInt8](try Data(contentsOf: file)), bytes)
    }

    func testAFileThatChangedOrARefusedPhoneEndsTheFetchAndDropsThePart() async throws {
        for (fixture, failure) in [("piece-changed", FileFailure.missing), ("piece-refused-device", .withheld)] {
            let daemon = FileDaemon(made(Self.piece + 5))
            let code = Fixtures.file(fixture)[member: "code"]!.stringValue!
            daemon.instead { call, count in count == 0 ? nil : StubHTTP.error(call, code) }
            let result = try await fetcher(daemon.http).fetch(described(daemon.stat))
            XCTAssertEqual(result, .failed(failure))
            XCTAssertEqual(storedNames(), [], fixture)
            XCTAssertEqual(waits.seconds, [], "neither is tried again")
        }
    }

    func testAPieceThatIsNotTheOneAskedForIsRefused() async throws {
        let wrong: [(String, @Sendable (JSONValue) -> JSONValue)] = [
            ("another phone's", { $0.setting("context", "enrollmentId", to: .string("another-phone")) }),
            ("another workspace's", { $0.setting("context", "workspaceId", to: .string("33333333-3333-4333-8333-333333333333")) }),
            ("another version", { $0.setting("contentHash", to: .string(String(repeating: "a", count: 64))) }),
            ("another place", { $0.setting("offset", to: .number(1)) }),
            ("another size", { $0.setting("size", to: .number(74)) }),
            ("a short piece", { $0.setting("data", to: .string("aGk=")) }),
            ("an empty piece", { $0.setting("data", to: .string("")) }),
            ("not base64", { $0.setting("data", to: .string("!!!!")) }),
        ]
        for (name, change) in wrong {
            let daemon = FileDaemon(Self.picture)
            daemon.instead { [unowned daemon] call, _ in
                let reply = daemon.piece(call)
                guard case .success(let envelope) = MobileWire.decodeJSON(reply.body), let result = envelope[member: "result"] else { return nil }
                return StubHTTP.ok(call, change(result))
            }
            let result = try await fetcher(daemon.http).fetch(described(daemon.stat))
            XCTAssertEqual(result, .failed(.unreadable), name)
            XCTAssertEqual(daemon.offsets.count, 1, name)
        }
    }

    func testTooManyPiecesIsWaitedOut() async throws {
        let daemon = FileDaemon(Self.picture)
        daemon.instead { call, count in count < 3 ? StubHTTP.error(call, "MOBILE_RATE_LIMITED", retryable: true) : nil }
        _ = try url(await fetcher(daemon.http).fetch(described(daemon.stat)))
        XCTAssertEqual(waits.seconds, [1, 1, 1])

        let stuck = FileDaemon(made(80))
        stuck.instead { call, _ in StubHTTP.error(call, "MOBILE_RATE_LIMITED", retryable: true) }
        let result = try await fetcher(stuck.http).fetch(described(stuck.stat))
        XCTAssertEqual(result, .failed(.busy))
        XCTAssertEqual(stuck.offsets.count, FileFetcher.patience + 1)
    }

    func testALostConnectionIsTriedAgainAndThenReported() async throws {
        let daemon = FileDaemon(Self.picture)
        daemon.instead { _, count in if count < 2 { throw TransportFailure.offline } else { nil } }
        _ = try url(await fetcher(daemon.http).fetch(described(daemon.stat)))
        XCTAssertEqual(waits.seconds, [1, 2])

        let away = FileDaemon(made(80))
        away.instead { _, _ in throw TransportFailure.offline }
        let result = try await fetcher(away.http).fetch(described(away.stat))
        XCTAssertEqual(result, .failed(.unavailable))
        XCTAssertEqual(away.offsets.count, 4)
    }

    func testARefusedCredentialIsNotTriedAgain() async throws {
        let daemon = FileDaemon(Self.picture)
        daemon.instead { call, _ in StubHTTP.error(call, "AUTH_INVALID", status: 401) }
        let result = try await fetcher(daemon.http).fetch(described(daemon.stat))
        XCTAssertEqual(result, .failed(.revoked))
        XCTAssertEqual(daemon.offsets.count, 1)
    }

    func testALargeFileOnMobileDataWaitsForATap() async throws {
        let size = FileCostRule.freeBytes + 1
        for cost in [NetworkCost(expensive: true, constrained: false), NetworkCost(expensive: false, constrained: true), .unknown] {
            let daemon = FileDaemon(Self.picture, size: size)
            let result = try await fetcher(daemon.http, cost: StubCost(cost)).fetch(described(daemon.stat))
            XCTAssertEqual(result, .waitsForTap(remaining: size))
            XCTAssertEqual(daemon.offsets, [], "nothing is fetched before the tap")
        }
        let small = FileDaemon(Self.picture)
        _ = try url(await fetcher(small.http, cost: StubCost(.unknown)).fetch(described(small.stat)))
    }

    func testLeavingWiFiInTheMiddleStopsAndAsksForTheRest() async throws {
        let size = FileCostRule.freeBytes + Self.piece + 1
        let daemon = FileDaemon([UInt8](repeating: 0, count: size))
        let cost = StubCost(.free)
        let fetcher = try fetcher(daemon.http, cost: cost)
        daemon.instead { call, count in
            if count == 0 { cost.become(NetworkCost(expensive: true, constrained: false)) }
            return count < 2 ? nil : StubHTTP.error(call, "ARTIFACT_MISSING")
        }
        let file = try described(daemon.stat)
        let asked = await fetcher.fetch(file)
        XCTAssertEqual(asked, .waitsForTap(remaining: size - Self.piece))
        // A yes to that many bytes goes on from there; a yes to fewer does not.
        let fewer = await fetcher.fetch(file, allowed: size - Self.piece - 1)
        XCTAssertEqual(fewer, asked)
        _ = await fetcher.fetch(file, allowed: size - Self.piece)
        XCTAssertEqual(daemon.offsets, [0, Self.piece, 2 * Self.piece])
    }

    func testSigningOutDuringAFetchKeepsNothing() async throws {
        let daemon = FileDaemon(made(2 * Self.piece))
        let cache = self.cache!
        daemon.instead { _, count in
            if count == 1 { try cache.close() }
            return nil
        }
        let fetcher = try fetcher(daemon.http)
        let file = try described(daemon.stat)
        let result = await fetcher.fetch(file)
        XCTAssertEqual(result, .failed(.withheld))
        XCTAssertFalse(FileManager.default.fileExists(atPath: root.path))
        let after = await fetcher.fetch(file)
        XCTAssertEqual(after, .failed(.withheld), "and nothing is fetched into a closed cache")
        XCTAssertEqual(daemon.offsets.count, 2)
        let asked = await fetcher.describe(daemon.stat.ref)
        XCTAssertEqual(asked, .failure(.withheld), "nor is the daemon asked about one")
        XCTAssertEqual(daemon.offsets.count, daemon.http.calls.count)
    }

    /// The phone is paired anew between what was said about a file and its fetch.
    func testWhatWasDescribedBeforeTheFilesWereRemovedIsNotFetchedAfter() async throws {
        let cache = self.cache!
        let id = Packets.enrollment.enrollmentId
        let daemon = FileDaemon(made(Self.piece + 5))
        let fetcher = try fetcher(daemon.http)
        let before = try described(daemon.stat)
        try cache.close()
        try cache.open(enrollmentId: id)
        let late = await fetcher.fetch(before)
        XCTAssertEqual(late, .failed(.withheld))
        XCTAssertEqual(daemon.offsets, [])
        XCTAssertEqual(storedNames(), [])

        // Removed while the daemon was answering about the file.
        let http = StubHTTP { call in
            try cache.clear()
            return StubHTTP.ok(call, Fixtures.file("stat"))
        }
        let slow = try self.fetcher(http)
        let answered = try await slow.describe(daemon.stat.ref).get()
        let after = await slow.fetch(answered)
        XCTAssertEqual(after, .failed(.withheld))
        XCTAssertEqual(http.calls.count, 1)
    }

    /// One fetch waits for another, and the files are removed meanwhile.
    func testAFetchThatWaitedItsTurnIsEndedByWhatHappenedMeanwhile() async throws {
        let cache = self.cache!
        let id = Packets.enrollment.enrollmentId
        let daemon = FileDaemon(made(Self.piece + 5))
        daemon.instead { _, count in
            if count == 0 {
                try cache.close()
                try cache.open(enrollmentId: id)
            }
            return nil
        }
        let fetcher = try fetcher(daemon.http)
        let file = try described(daemon.stat)
        async let first = fetcher.fetch(file)
        async let second = fetcher.fetch(file)
        let results = await [first, second]
        XCTAssertEqual(results, [.failed(.withheld), .failed(.withheld)])
        XCTAssertEqual(daemon.offsets, [0], "the one that waited asks for nothing")
        XCTAssertEqual(storedNames(), [])
    }

    func testTwoScreensFetchOneAfterTheOther() async throws {
        let bytes = made(Self.piece + 5)
        let daemon = FileDaemon(bytes)
        let fetcher = try fetcher(daemon.http)
        let file = try described(daemon.stat)
        async let first = fetcher.fetch(file)
        async let second = fetcher.fetch(file)
        let files = try [url(await first), url(await second)]
        XCTAssertEqual(files[0], files[1])
        XCTAssertEqual(daemon.offsets, [0, Self.piece], "the second finds what the first fetched")
    }

    func testWhatThePhoneHasNoViewerForIsNotFetched() async throws {
        var stat = FileDaemon(Self.picture).stat
        stat.file?.mediaType = "video/webm"
        let http = StubHTTP { _ in throw TransportFailure.offline }
        let result = try await fetcher(http).fetch(described(stat))
        XCTAssertEqual(result, .failed(.withheld))
        XCTAssertEqual(http.calls.count, 0)
    }

    func testCancellingEndsARequestThatHangs() async throws {
        let (listener, port) = try XCTUnwrap(silentListener())
        defer { close(listener) }
        let request = HTTPRequest(url: URL(string: "https://127.0.0.1:\(port)/rpc")!, headers: [:], body: [])
        let http = URLSessionHTTP(timeout: 30, stopsWhenCancelled: true)
        let started = Date()
        let task = Task { try await http.exchange(request) }
        try await Task.sleep(nanoseconds: 200_000_000)
        task.cancel()
        do {
            _ = try await task.value
            XCTFail("nothing answered")
        } catch {
            XCTAssertEqual(error as? TransportFailure, .cancelled)
        }
        XCTAssertLessThan(Date().timeIntervalSince(started), 10)
    }
}

/// A listener on this machine that never answers, and its port.
private func silentListener() -> (descriptor: Int32, port: UInt16)? {
    #if canImport(Darwin)
    let listener = socket(AF_INET, SOCK_STREAM, 0)
    #else
    let listener = socket(AF_INET, Int32(SOCK_STREAM.rawValue), 0)
    #endif
    var address = sockaddr_in()
    address.sin_family = sa_family_t(AF_INET)
    address.sin_addr.s_addr = UInt32(0x7f00_0001).bigEndian
    var length = socklen_t(MemoryLayout<sockaddr_in>.size)
    let port = withUnsafeMutablePointer(to: &address) { pointer in
        pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { address -> UInt16? in
            guard bind(listener, address, length) == 0, listen(listener, 1) == 0, getsockname(listener, address, &length) == 0 else { return nil }
            return address.withMemoryRebound(to: sockaddr_in.self, capacity: 1) { UInt16(bigEndian: $0.pointee.sin_port) }
        }
    }
    guard let port else {
        close(listener)
        return nil
    }
    return (listener, port)
}
