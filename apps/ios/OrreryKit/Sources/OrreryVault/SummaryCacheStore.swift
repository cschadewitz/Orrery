// The protected summary cache on disk (design section 5): at most what `CachePolicy` allows
// (100 runs, 100 attention rows, 1 MiB), expiring 15 minutes after it was read, excluded from
// backup, and written with complete file protection on the phone. What goes in is
// `SessionState.cacheSnapshot()`, already bounded and keyed by enrollment and policy revision;
// `SessionState.restore(_:ageSeconds:)` refuses anything under another key or past its age.
// Never an artifact body, never a credential.

import Foundation
import OrrerySession

/// One cached snapshot and when it was written, by the phone's wall clock.
public struct StoredSummaries: Sendable, Hashable, Codable {
    public var summaries: CachedSummaries
    /// Seconds since 1970 when written.
    public var savedAt: Double

    public init(summaries: CachedSummaries, savedAt: Double) {
        self.summaries = summaries
        self.savedAt = savedAt
    }

    /// Seconds since it was written, or nil when that cannot be known: the clock now reads
    /// earlier than the write (a rollback), which `restore` treats as expired.
    public func age(now: Double) -> Double? {
        let age = now - savedAt
        return age >= 0 ? age : nil
    }
}

public protocol SummaryCacheStore: Sendable {
    func load() -> StoredSummaries?
    /// Write the snapshot, replacing any before it. Refuses one larger than `maxBytes`.
    func save(_ summaries: CachedSummaries, savedAt: Double, maxBytes: Int) throws
    /// Remove everything. Never fails silently into keeping data: errors are thrown.
    func purge() throws
}

/// A cache in memory: for tests and previews.
public final class InMemorySummaryCache: SummaryCacheStore, @unchecked Sendable {
    private let lock = NSLock()
    private var stored: StoredSummaries?
    /// Every write and purge, in order: what the tests read.
    public private(set) var log: [String] = []

    public init() {}

    public func load() -> StoredSummaries? {
        lock.withLock { stored }
    }

    public func save(_ summaries: CachedSummaries, savedAt: Double, maxBytes: Int) throws {
        let size = try JSONEncoder().encode(StoredSummaries(summaries: summaries, savedAt: savedAt)).count
        guard size <= maxBytes else { throw VaultError.tooLarge }
        lock.withLock {
            stored = StoredSummaries(summaries: summaries, savedAt: savedAt)
            log.append("save")
        }
    }

    public func purge() throws {
        lock.withLock {
            stored = nil
            log.append("purge")
        }
    }
}

/// The cache as one file in the app's own container.
public struct FileSummaryCache: SummaryCacheStore {
    public let url: URL

    public init(url: URL) {
        self.url = url
    }

    /// `Library/Application Support/OrreryCompanion/summaries.json` in the app's container.
    public static func standard() throws -> FileSummaryCache {
        let base = try FileManager.default.url(
            for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
        return FileSummaryCache(url: base.appendingPathComponent("OrreryCompanion", isDirectory: true)
            .appendingPathComponent("summaries.json"))
    }

    public func load() -> StoredSummaries? {
        guard let data = try? Data(contentsOf: url) else { return nil }
        guard let stored = try? JSONDecoder().decode(StoredSummaries.self, from: data) else {
            // Unreadable is not kept.
            try? purge()
            return nil
        }
        return stored
    }

    public func save(_ summaries: CachedSummaries, savedAt: Double, maxBytes: Int) throws {
        let data = try JSONEncoder().encode(StoredSummaries(summaries: summaries, savedAt: savedAt))
        guard data.count <= maxBytes else { throw VaultError.tooLarge }
        let directory = url.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        #if os(iOS) || os(watchOS) || os(tvOS) || os(visionOS)
        try data.write(to: url, options: [.atomic, .completeFileProtection])
        #else
        try data.write(to: url, options: [.atomic])
        #endif
        try Self.excludeFromBackup(directory)
        try Self.excludeFromBackup(url)
    }

    public func purge() throws {
        guard FileManager.default.fileExists(atPath: url.path) else { return }
        try FileManager.default.removeItem(at: url)
    }

    private static func excludeFromBackup(_ url: URL) throws {
        #if canImport(Darwin)
        var target = url
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try target.setResourceValues(values)
        #endif
    }
}
