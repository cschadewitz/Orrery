// The files of runs on disk (#2548): what gets a name, what a fetch goes on from, what is removed
// and when, and what an emptied cache refuses. File protection and backup exclusion exist only on
// Apple's systems and are not covered here.

import Foundation
@testable import OrreryVault
import XCTest

/// Something to do once, in the middle of something else.
private final class During: @unchecked Sendable {
    var next: (() -> Void)?

    func run() {
        let now = next
        next = nil
        now?()
    }
}

final class FileCacheTests: XCTestCase {
    private var root: URL!
    private let png = FileType(mediaType: "image/png")!

    override func setUpWithError() throws {
        root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: root)
    }

    private func opened(limit: Int = FileCache.standardLimit) throws -> FileCache {
        let cache = FileCache(root: root, limit: limit)
        try cache.open(enrollmentId: "phone-a")
        return cache
    }

    private func folder(_ enrollmentId: String = "phone-a") -> URL {
        root.appendingPathComponent(OrrerySHA256.hex(enrollmentId.utf8))
    }

    private func names() -> [String] {
        ((try? FileManager.default.contentsOfDirectory(atPath: folder().path)) ?? []).sorted()
    }

    /// A lease as a fetch that begins now would hold.
    private func lease(_ cache: FileCache, _ enrollmentId: String = "phone-a") throws -> FileLease {
        try XCTUnwrap(cache.lease(enrollmentId: enrollmentId))
    }

    private func held(_ bytes: [UInt8], in cache: FileCache) throws -> URL? {
        try cache.file(contentHash: OrrerySHA256.hex(bytes), type: png, lease: lease(cache))
    }

    private func disk(_ change: (inout FileDisk) -> Void) -> FileDisk {
        var disk = FileDisk.system
        change(&disk)
        return disk
    }

    @discardableResult
    private func store(_ bytes: [UInt8], in cache: FileCache) throws -> URL {
        let draft = try cache.draft(contentHash: OrrerySHA256.hex(bytes), size: bytes.count, lease: lease(cache))
        try draft.append(bytes)
        return try draft.finish(type: png)
    }

    private func thrown(_ body: () throws -> Void) -> FileCacheError? {
        do {
            try body()
            return nil
        } catch {
            return error as? FileCacheError
        }
    }

    func testADigestInPartsIsTheDigestOfTheWhole() {
        let bytes = (0..<1_000).map { UInt8(truncatingIfNeeded: $0) }
        for part in [1, 63, 64, 65, 999] {
            var state = OrrerySHA256.State()
            for start in stride(from: 0, to: bytes.count, by: part) { state.update(Array(bytes[start..<min(start + part, bytes.count)])) }
            XCTAssertEqual(state.finish(), OrrerySHA256.digest(bytes), "in parts of \(part)")
        }
        // FIPS 180-4's own example, so the two do not only agree with each other.
        XCTAssertEqual(OrrerySHA256.hex("abc".utf8), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
    }

    func testAFileGetsItsNameOnlyWhenItsHashIsRight() throws {
        let cache = try opened()
        let bytes = Array("a picture".utf8)
        let hash = OrrerySHA256.hex(bytes)
        let draft = try cache.draft(contentHash: hash, size: bytes.count, lease: lease(cache))
        try draft.append(Array(bytes[..<4]))
        XCTAssertNil(try cache.file(contentHash: hash, type: png, lease: lease(cache)), "a part is not a file")
        try draft.append(Array(bytes[4...]))
        let url = try draft.finish(type: png)
        XCTAssertEqual(url.lastPathComponent, "\(hash).png")
        XCTAssertEqual([UInt8](try Data(contentsOf: url)), bytes)
        XCTAssertEqual(try cache.file(contentHash: hash, type: png, lease: lease(cache)), url)
        XCTAssertEqual(names(), ["\(hash).png"])
        let mode = try FileManager.default.attributesOfItem(atPath: url.path)[.posixPermissions] as? NSNumber
        XCTAssertEqual(mode?.intValue, 0o600)
    }

    func testWrongBytesAreThrownAway() throws {
        let cache = try opened()
        let hash = OrrerySHA256.hex(Array("wanted".utf8))
        let draft = try cache.draft(contentHash: hash, size: 6, lease: lease(cache))
        try draft.append(Array("forged".utf8))
        XCTAssertEqual(thrown { _ = try draft.finish(type: png) }, .wrongHash)
        XCTAssertEqual(draft.received, 0)
        XCTAssertNil(try cache.file(contentHash: hash, type: png, lease: lease(cache)))
        try draft.append(Array("wanted".utf8))
        XCTAssertNoThrow(try draft.finish(type: png))
    }

    func testAShortFileIsNotFinished() throws {
        let cache = try opened()
        let draft = try cache.draft(contentHash: OrrerySHA256.hex(Array("abc".utf8)), size: 4, lease: lease(cache))
        try draft.append(Array("abc".utf8))
        XCTAssertEqual(thrown { _ = try draft.finish(type: png) }, .wrongHash)
        XCTAssertEqual(thrown { try draft.append([1, 2, 3, 4, 5]) }, .tooLarge)
    }

    func testAPartIsWhereTheNextFetchGoesOn() throws {
        let bytes = Array("a longer picture".utf8)
        let hash = OrrerySHA256.hex(bytes)
        do {
            let cache = try opened()
            let draft = try cache.draft(contentHash: hash, size: bytes.count, lease: lease(cache))
            try draft.append(Array(bytes[..<7]))
        }
        // As after a relaunch.
        let cache = try opened()
        let draft = try cache.draft(contentHash: hash, size: bytes.count, lease: lease(cache))
        XCTAssertEqual(draft.received, 7)
        try draft.append(Array(bytes[7...]))
        XCTAssertNoThrow(try draft.finish(type: png))
    }

    func testAPartThatIsNotPlainlyOursIsReplacedAndNeverFollowed() throws {
        let cache = try opened()
        let bytes = Array("content".utf8)
        let hash = OrrerySHA256.hex(bytes)
        let part = folder().appendingPathComponent("\(hash).part")
        let outside = root.deletingLastPathComponent().appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: outside) }

        // Longer than the file can be.
        try Data(repeating: 1, count: 100).write(to: part)
        XCTAssertEqual(try cache.draft(contentHash: hash, size: bytes.count, lease: lease(cache)).received, 0)

        // A link to something else.
        try Data("keep".utf8).write(to: outside)
        try FileManager.default.removeItem(at: part)
        try FileManager.default.createSymbolicLink(at: part, withDestinationURL: outside)
        var draft = try cache.draft(contentHash: hash, size: bytes.count, lease: lease(cache))
        XCTAssertEqual(draft.received, 0)
        try draft.append(bytes)
        _ = try draft.finish(type: png)

        // A second name for something else.
        try FileManager.default.linkItem(at: outside, to: part)
        draft = try cache.draft(contentHash: hash, size: bytes.count, lease: lease(cache))
        XCTAssertEqual(draft.received, 0)
        try draft.append(bytes)
        _ = try draft.finish(type: png)
        XCTAssertEqual(try String(contentsOf: outside, encoding: .utf8), "keep")
    }

    func testAnotherFilesPartIsLeftAlone() throws {
        let cache = try opened()
        let other = folder().appendingPathComponent("\(String(repeating: "0", count: 64)).part")
        try Data("inert".utf8).write(to: other)
        try store(Array("mine".utf8), in: cache)
        XCTAssertEqual(try String(contentsOf: other, encoding: .utf8), "inert")
    }

    func testAPartSwappedWhileItWasWrittenIsNotNamed() throws {
        let cache = try opened()
        let bytes = Array("content".utf8)
        let hash = OrrerySHA256.hex(bytes)
        let draft = try cache.draft(contentHash: hash, size: bytes.count, lease: lease(cache))
        try draft.append(bytes)
        let part = folder().appendingPathComponent("\(hash).part")
        try FileManager.default.removeItem(at: part)
        try Data("another".utf8).write(to: part)
        XCTAssertEqual(thrown { _ = try draft.finish(type: png) }, .storage)
        XCTAssertNil(try cache.file(contentHash: hash, type: png, lease: lease(cache)))
    }

    func testAFileThatChangedOnDiskIsNotOpened() throws {
        let cache = try opened()
        let bytes = Array("content".utf8)
        let url = try store(bytes, in: cache)
        try Data("changed".utf8).write(to: url)
        XCTAssertNil(try cache.file(contentHash: OrrerySHA256.hex(bytes), type: png, lease: lease(cache)))
        XCTAssertEqual(names(), [])
    }

    func testOnlyAHashBecomesAName() throws {
        let cache = try opened()
        XCTAssertEqual(thrown { _ = try cache.draft(contentHash: "../../escape", size: 1, lease: lease(cache)) }, .wrongHash)
        XCTAssertNil(try cache.file(contentHash: "../../escape", type: png, lease: lease(cache)))
    }

    func testClosingRemovesEverythingAndAFetchUnderWayStoresNothing() throws {
        let cache = try opened()
        try store(Array("shown".utf8), in: cache)
        let bytes = Array("arriving".utf8)
        let began = try lease(cache)
        let draft = try cache.draft(contentHash: OrrerySHA256.hex(bytes), size: bytes.count, lease: began)
        try draft.append(Array(bytes[..<4]))
        try cache.close()
        XCTAssertFalse(FileManager.default.fileExists(atPath: root.path))
        XCTAssertEqual(thrown { try draft.append(Array(bytes[4...])) }, .closed)
        XCTAssertEqual(thrown { _ = try cache.draft(contentHash: OrrerySHA256.hex(bytes), size: bytes.count, lease: began) }, .closed)
        XCTAssertNil(cache.lease(enrollmentId: "phone-a"))
        // Paired again, even as the same phone: the old fetch stays ended.
        try cache.open(enrollmentId: "phone-a")
        XCTAssertEqual(thrown { try draft.append(Array(bytes[4...])) }, .closed)
        XCTAssertEqual(names(), [])
        try cache.close()
        XCTAssertNoThrow(try cache.close(), "closing twice is fine")
    }

    /// A fetch that waited its turn, or was told about a file, before the files were removed.
    func testALeaseEndsWithTheFilesItWasTakenFor() throws {
        let bytes = Array("waited".utf8)
        let hash = OrrerySHA256.hex(bytes)
        let endings: [(String, (FileCache) throws -> Void)] = [
            ("cleared", { try $0.clear() }),
            ("closed and opened as the same phone", {
                try $0.close()
                try $0.open(enrollmentId: "phone-a")
            }),
            ("opened as another and as the first again", {
                try $0.open(enrollmentId: "phone-b")
                try $0.open(enrollmentId: "phone-a")
            }),
        ]
        for (ending, end) in endings {
            let cache = try opened()
            let old = try lease(cache)
            try end(cache)
            XCTAssertEqual(thrown { _ = try cache.draft(contentHash: hash, size: bytes.count, lease: old) }, .closed, ending)
            XCTAssertEqual(names(), [], ending)
            // What a later fetch stored is not the earlier one's either.
            try store(bytes, in: cache)
            XCTAssertEqual(thrown { _ = try cache.file(contentHash: hash, type: png, lease: old) }, .closed, ending)
            XCTAssertNotNil(try held(bytes, in: cache), ending)
            try cache.close()
        }
        let other = try opened()
        XCTAssertNil(other.lease(enrollmentId: "phone-b"), "open for another phone")
    }

    /// Hashing a large file takes long enough for the phone to be signed out in the middle of it.
    func testFilesRemovedWhileOneIsHashedGiveNone() throws {
        let bytes = Array("shown".utf8)
        let hash = OrrerySHA256.hex(bytes)
        let during = During()
        let cache = FileCache(root: root, limit: 100, disk: disk { disk in
            disk.digest = { descriptor in
                let digest = FileDigest.hex(of: descriptor)
                during.run()
                return digest
            }
        })
        try cache.open(enrollmentId: "phone-a")
        for end in [{ try cache.clear() }, { try cache.close(); try cache.open(enrollmentId: "phone-a") }] as [() throws -> Void] {
            try store(bytes, in: cache)
            let began = try lease(cache)
            during.next = { _ = try? end() }
            XCTAssertEqual(thrown { _ = try cache.file(contentHash: hash, type: png, lease: began) }, .closed)
            XCTAssertNil(try held(bytes, in: cache))
        }
        // Another file under the name that was hashed is not the one that was hashed.
        let url = try store(bytes, in: cache)
        during.next = {
            try? FileManager.default.removeItem(at: url)
            try? Data("other".utf8).write(to: url)
        }
        XCTAssertNil(try held(bytes, in: cache))
    }

    func testClearingRemovesTheFilesAndEndsAFetchButStaysOpen() throws {
        let cache = try opened()
        let bytes = Array("shown".utf8)
        try store(bytes, in: cache)
        let draft = try cache.draft(contentHash: OrrerySHA256.hex(Array("arriving".utf8)), size: 8, lease: lease(cache))
        try cache.clear()
        XCTAssertEqual(thrown { try draft.append([1]) }, .closed)
        XCTAssertNil(try cache.file(contentHash: OrrerySHA256.hex(bytes), type: png, lease: lease(cache)))
        XCTAssertNoThrow(try store(bytes, in: cache))
    }

    func testOpeningForAnotherEnrollmentRemovesTheFirstOnesFiles() throws {
        let cache = try opened()
        let bytes = Array("theirs".utf8)
        try store(bytes, in: cache)
        try cache.open(enrollmentId: "phone-b")
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: root.path), [folder("phone-b").lastPathComponent])
        XCTAssertNil(cache.lease(enrollmentId: "phone-a"))
        XCTAssertNil(try cache.file(contentHash: OrrerySHA256.hex(bytes), type: png, lease: lease(cache, "phone-b")))
    }

    func testOpeningAgainForTheSameEnrollmentKeepsItsFiles() throws {
        let bytes = Array("mine".utf8)
        try store(bytes, in: opened())
        XCTAssertNotNil(try held(bytes, in: opened()))
    }

    /// With nothing removed in between, opening for the phone it is open for changes nothing.
    func testOpeningAnOpenCacheForTheSameEnrollmentKeepsItsLeases() throws {
        let cache = try opened()
        let bytes = Array("arriving".utf8)
        let hash = OrrerySHA256.hex(bytes)
        let began = try lease(cache)
        let draft = try cache.draft(contentHash: hash, size: bytes.count, lease: began)
        try draft.append(Array(bytes[..<4]))
        try cache.open(enrollmentId: "phone-a")
        XCTAssertEqual(try lease(cache), began)
        try draft.append(Array(bytes[4...]))
        let url = try draft.finish(type: png)
        XCTAssertEqual(try cache.file(contentHash: hash, type: png, lease: began), url)
    }

    func testTheFilesOpenedLongestAgoMakeRoom() throws {
        let cache = try opened(limit: 25)
        let files = (0..<3).map { [UInt8](repeating: UInt8($0), count: 10) }
        let first = try store(files[0], in: cache)
        let second = try store(files[1], in: cache)
        for (url, age) in [(first, 200.0), (second, 100.0)] {
            try FileManager.default.setAttributes([.modificationDate: Date(timeIntervalSinceNow: -age)], ofItemAtPath: url.path)
        }
        // The first was stored first, and opened last.
        XCTAssertNotNil(try cache.file(contentHash: OrrerySHA256.hex(files[0]), type: png, lease: lease(cache)))
        try store(files[2], in: cache)
        XCTAssertNotNil(try cache.file(contentHash: OrrerySHA256.hex(files[0]), type: png, lease: lease(cache)))
        XCTAssertNil(try cache.file(contentHash: OrrerySHA256.hex(files[1]), type: png, lease: lease(cache)))
        XCTAssertEqual(thrown { _ = try cache.draft(contentHash: String(repeating: "a", count: 64), size: 26, lease: lease(cache)) }, .tooLarge)
    }

    func testNothingIsFetchedWhenNoRoomCanBeMade() throws {
        struct Refused: Error {}
        let files = (0..<3).map { [UInt8](repeating: UInt8($0), count: 10) }
        let cache = try opened(limit: 25)
        for bytes in files[..<2] { try store(bytes, in: cache) }
        let refusals: [(String, FileDisk)] = [
            ("removed", disk { $0.remove = { _ in throw Refused() } }),
            ("listed", disk { $0.files = { _ in throw Refused() } }),
        ]
        for (what, disk) in refusals {
            let stuck = FileCache(root: root, limit: 25, disk: disk)
            try stuck.open(enrollmentId: "phone-a")
            XCTAssertEqual(thrown { try store(files[2], in: stuck) }, .storage, "a file that cannot be \(what)")
            XCTAssertEqual(names().count, 2)
        }
        // One that cannot be removed does not stop another from making the room.
        let first = OrrerySHA256.hex(files[0])
        let picky = FileCache(root: root, limit: 25, disk: disk { disk in
            disk.remove = { url in
                if url.lastPathComponent.hasPrefix(first) { throw Refused() }
                try FileManager.default.removeItem(at: url)
            }
        })
        try picky.open(enrollmentId: "phone-a")
        try store(files[2], in: picky)
        XCTAssertNotNil(try held(files[0], in: picky))
        XCTAssertNil(try held(files[1], in: picky))
    }

    func testOnlyTypesWithASystemViewerHaveOne() {
        XCTAssertEqual(FileType(mediaType: "image/jpeg")?.viewer, .image)
        XCTAssertEqual(FileType(mediaType: "audio/mp4")?.viewer, .audio)
        XCTAssertEqual(FileType(mediaType: "video/mp4")?.viewer, .video)
        XCTAssertEqual(FileType(mediaType: "application/pdf")?.viewer, .pdf)
        for named in ["video/webm", "audio/ogg", "text/html", "image/svg+xml", "text/plain", "IMAGE/PNG", ""] {
            XCTAssertNil(FileType(mediaType: named), named)
        }
    }
}
