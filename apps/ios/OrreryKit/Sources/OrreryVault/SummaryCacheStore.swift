// The protected summary cache on disk (design section 5): at most what `CachePolicy` allows
// (100 runs, 100 attention rows, 1 MiB), expiring 15 minutes after it was read, excluded from
// backup, and written with complete file protection on the phone. What goes in is
// `SessionState.cacheSnapshot()`, already bounded and keyed by enrollment and policy revision;
// `SessionState.restore(_:ageSeconds:)` refuses anything under another key or past its age.
// `SessionDriver` restores it only after a live session read verified the enrollment and policy:
// a quarantine whose marker and purge both failed leaves nothing here to tell it apart.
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

    /// The quarantine marker, kept apart from the summaries so it survives a purge that failed.
    /// A marker that exists but cannot be read is returned as `.unreadable`: fail closed.
    func quarantineMarker() -> CacheQuarantine?
    /// Record that nothing cached may be shown again until a live read verifies the enrollment
    /// and policy. Written before the purge it fences. Throws only if it could not be kept.
    func writeQuarantine(_ marker: CacheQuarantine) throws
    /// Lift the marker, once the purge is confirmed and a live read verified the session.
    func clearQuarantine() throws
}

/// Why the cache was quarantined: a revocation, an identity or policy failure, or a forget. While
/// a marker exists the cache is never restored, whatever the summaries file still holds.
public struct CacheQuarantine: Sendable, Hashable, Codable {
    public enum Reason: String, Sendable, Hashable, Codable {
        case revoked
        case identityMismatch
        case policyChanged
        case denied
        case forgotten
        /// A marker exists but could not be read.
        case unreadable
    }

    public var reason: Reason
    /// Seconds since 1970 when written.
    public var at: Double

    public init(reason: Reason, at: Double) {
        self.reason = reason
        self.at = at
    }
}

extension SummaryCacheStore {
    /// Fence, then purge: the marker goes down first, so a purge that fails (or a crash between
    /// the two) cannot leave a cache a later launch would restore. Returns whether the purge was
    /// confirmed. The marker stays until `clearQuarantine()`.
    @discardableResult
    public func quarantine(_ reason: CacheQuarantine.Reason, at: Double) -> Bool {
        try? writeQuarantine(CacheQuarantine(reason: reason, at: at))
        return (try? purge()) != nil
    }
}

/// One place a quarantine marker is kept. `FileSummaryCache` keeps it in more than one (a small
/// file beside the cache, and the Keychain on the phone), so one failing store cannot lose it.
public protocol QuarantineMarkerStore: Sendable {
    /// The marker, nil when there is none. Throws when it cannot tell.
    func read() throws -> CacheQuarantine?
    func write(_ marker: CacheQuarantine) throws
    func clear() throws
}

/// The marker as a small file of its own, next to the summaries file.
public struct FileQuarantineMarker: QuarantineMarkerStore {
    public let url: URL

    public init(url: URL) {
        self.url = url
    }

    public func read() throws -> CacheQuarantine? {
        guard FileManager.default.fileExists(atPath: url.path) else { return nil }
        let data = try Data(contentsOf: url)
        return (try? JSONDecoder().decode(CacheQuarantine.self, from: data)) ?? CacheQuarantine(reason: .unreadable, at: 0)
    }

    public func write(_ marker: CacheQuarantine) throws {
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        // No file protection class: the marker holds no summary, and it must be readable at
        // launch before the first unlock so it can fence the cache.
        try JSONEncoder().encode(marker).write(to: url, options: [.atomic])
    }

    public func clear() throws {
        guard FileManager.default.fileExists(atPath: url.path) else { return }
        try FileManager.default.removeItem(at: url)
    }
}

/// A cache in memory: for tests and previews.
/// It outlives a driver, so two drivers over one instance stand for two launches over one disk.
public final class InMemorySummaryCache: SummaryCacheStore, @unchecked Sendable {
    private let lock = NSLock()
    private var stored: StoredSummaries?
    private var marker: CacheQuarantine?
    private var failing: Set<Operation> = []
    /// Every write and purge, in order: what the tests read.
    public private(set) var log: [String] = []

    /// A storage operation the tests can make fail.
    public enum Operation: Sendable, Hashable {
        case purge
        case writeQuarantine
        case clearQuarantine
    }

    public struct SyntheticFailure: Error, Hashable {}

    public init() {}

    /// Make an operation throw until `heal`, leaving what is stored as it was.
    public func fail(_ operation: Operation) {
        lock.withLock { _ = failing.insert(operation) }
    }

    public func heal(_ operation: Operation) {
        lock.withLock { _ = failing.remove(operation) }
    }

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
        try lock.withLock {
            guard !failing.contains(.purge) else {
                log.append("purge failed")
                throw SyntheticFailure()
            }
            stored = nil
            log.append("purge")
        }
    }

    public func quarantineMarker() -> CacheQuarantine? {
        lock.withLock { marker }
    }

    public func writeQuarantine(_ marker: CacheQuarantine) throws {
        try lock.withLock {
            guard !failing.contains(.writeQuarantine) else {
                log.append("quarantine failed")
                throw SyntheticFailure()
            }
            self.marker = marker
            log.append("quarantine")
        }
    }

    public func clearQuarantine() throws {
        try lock.withLock {
            guard !failing.contains(.clearQuarantine) else {
                log.append("unquarantine failed")
                throw SyntheticFailure()
            }
            marker = nil
            log.append("unquarantine")
        }
    }
}

/// The cache as one file in the app's own container, and its quarantine marker kept apart.
public struct FileSummaryCache: SummaryCacheStore {
    public let url: URL
    /// Where the quarantine marker is kept. Written to every one; any one holding a marker, or
    /// unable to say, fences the cache.
    public let markers: [any QuarantineMarkerStore]

    /// By default the marker is `<name>.quarantine` beside the cache file.
    public init(url: URL, markers: [any QuarantineMarkerStore]? = nil) {
        self.url = url
        self.markers = markers ?? [FileQuarantineMarker(url: url.appendingPathExtension("quarantine"))]
    }

    /// `Library/Application Support/OrreryCompanion/summaries.json` in the app's container, with
    /// the marker beside it and, on the phone, in the Keychain too.
    public static func standard() throws -> FileSummaryCache {
        let base = try FileManager.default.url(
            for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
        let url = base.appendingPathComponent("OrreryCompanion", isDirectory: true).appendingPathComponent("summaries.json")
        var markers: [any QuarantineMarkerStore] = [FileQuarantineMarker(url: url.appendingPathExtension("quarantine"))]
        #if canImport(Security)
        markers.append(KeychainQuarantineMarker())
        #endif
        return FileSummaryCache(url: url, markers: markers)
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

    public func quarantineMarker() -> CacheQuarantine? {
        for store in markers {
            do {
                if let marker = try store.read() { return marker }
            } catch {
                return CacheQuarantine(reason: .unreadable, at: 0)
            }
        }
        return nil
    }

    /// Kept if any store keeps it; throws only when none could.
    public func writeQuarantine(_ marker: CacheQuarantine) throws {
        var kept = false
        var lastError: (any Error)?
        for store in markers {
            do {
                try store.write(marker)
                kept = true
            } catch {
                lastError = error
            }
        }
        if !kept, let lastError { throw lastError }
    }

    /// Cleared from every store; throws if any still may hold it, which keeps the fence up.
    public func clearQuarantine() throws {
        var lastError: (any Error)?
        for store in markers {
            do { try store.clear() } catch { lastError = error }
        }
        if let lastError { throw lastError }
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
