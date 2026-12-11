// The in-memory vault, the summary cache stores and what a stored credential may print.

import Foundation
import OrreryFixtures
import OrrerySession
import OrreryVault
import OrreryWire
import XCTest

final class VaultStoreTests: XCTestCase {
    static let enrollment = StoredEnrollment(
        origin: "https://host.example", workspaceId: "ws", principalId: "p", enrollmentId: "enr_0123456789",
        credentialId: "cred", token: "secret-token-value", policyRevision: "r1", expiresAt: "2027-01-10T00:00:00.000Z",
        receivedAt: 100)

    func testCredentialNeverPrintsItsToken() {
        let text = "\(Self.enrollment) \(String(reflecting: Self.enrollment))"
        XCTAssertFalse(text.contains("secret-token-value"))
        XCTAssertTrue(text.contains("<redacted>"))
    }

    func testInMemoryVault() throws {
        let vault = InMemoryCredentialVault()
        XCTAssertNil(try vault.load())
        try vault.save(Self.enrollment)
        XCTAssertEqual(try vault.load(), Self.enrollment)
        try vault.clear()
        XCTAssertNil(try vault.load())
    }

    func summaries() -> CachedSummaries {
        CachedSummaries(
            key: CacheKey(workspaceId: "ws", principalId: "p", enrollmentId: "enr_0123456789", policyRevision: "r1"),
            runs: [], runsAsOf: "2026-12-11T10:00:00.000Z", runsTruncated: false, attention: [],
            attentionAsOf: nil, attentionTruncated: false, waiting: nil)
    }

    func testFileCacheRoundTripsAndPurges() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let cache = FileSummaryCache(url: directory.appendingPathComponent("summaries.json"))
        XCTAssertNil(cache.load())
        try cache.save(summaries(), savedAt: 1_000, maxBytes: CachePolicy.standard.maxBytes)
        let loaded = try XCTUnwrap(cache.load())
        XCTAssertEqual(loaded.summaries, summaries())
        XCTAssertEqual(loaded.age(now: 1_060), 60)
        XCTAssertNil(loaded.age(now: 999), "a clock that went back gives no age, so the cache is not restored")
        try cache.purge()
        XCTAssertNil(cache.load())
        try cache.purge()
    }

    func testFileCacheRefusesMoreThanTheLimitAndDropsGarbage() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let cache = FileSummaryCache(url: directory.appendingPathComponent("summaries.json"))
        XCTAssertThrowsError(try cache.save(summaries(), savedAt: 0, maxBytes: 10)) {
            XCTAssertEqual($0 as? VaultError, .tooLarge)
        }
        XCTAssertNil(cache.load())
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try Data("not json".utf8).write(to: cache.url)
        XCTAssertNil(cache.load())
        XCTAssertFalse(FileManager.default.fileExists(atPath: cache.url.path), "unreadable cache files are removed")
    }

    func testInMemoryCache() throws {
        let cache = InMemorySummaryCache()
        try cache.save(summaries(), savedAt: 5, maxBytes: 1 << 20)
        XCTAssertEqual(cache.load()?.savedAt, 5)
        XCTAssertThrowsError(try cache.save(summaries(), savedAt: 5, maxBytes: 8))
        try cache.purge()
        XCTAssertNil(cache.load())
        XCTAssertEqual(cache.log, ["save", "purge"])
    }
}
