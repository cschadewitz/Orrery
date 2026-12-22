// The phone's cache and recovery limits, and the bounded summary snapshot it may keep on disk:
// at most 100 runs and 100 attention rows in 1 MiB, expiring 15 minutes after receipt, keyed by
// enrollment and policy, never holding an artifact body.

import Foundation
import OrreryWire

/// The numbers the recovery algorithm and the cache follow (archived pilot contract, "Recovery").
public struct CachePolicy: Sendable, Hashable {
    public var maxRuns: Int
    public var maxAttentionRows: Int
    public var maxBytes: Int
    /// Seconds after local receipt that a held summary is dropped. Failed reads never extend it.
    public var ttlSeconds: Double
    /// Foreground seconds without a successful read after which data is labelled stale.
    public var staleAfterSeconds: Double
    /// Invalidation hints held at once; more forces a full snapshot recovery.
    public var hintBufferLimit: Int
    /// Foreground retry delays; the last one repeats.
    public var retryBackoffSeconds: [Double]

    public init(
        maxRuns: Int, maxAttentionRows: Int, maxBytes: Int, ttlSeconds: Double, staleAfterSeconds: Double,
        hintBufferLimit: Int, retryBackoffSeconds: [Double]
    ) {
        self.maxRuns = maxRuns
        self.maxAttentionRows = maxAttentionRows
        self.maxBytes = maxBytes
        self.ttlSeconds = ttlSeconds
        self.staleAfterSeconds = staleAfterSeconds
        self.hintBufferLimit = hintBufferLimit
        self.retryBackoffSeconds = retryBackoffSeconds.isEmpty ? [1] : retryBackoffSeconds
    }

    public static let standard = CachePolicy(
        maxRuns: 100, maxAttentionRows: 100, maxBytes: 1024 * 1024, ttlSeconds: 15 * 60, staleAfterSeconds: 60,
        hintBufferLimit: 100, retryBackoffSeconds: [1, 2, 5])

    /// The delay before retry number `attempt` (0 based).
    public func retryDelay(attempt: Int) -> Double {
        retryBackoffSeconds[min(max(attempt, 0), retryBackoffSeconds.count - 1)]
    }
}

/// Whose summaries a cache holds. A cache under any other key is never shown.
public struct CacheKey: Sendable, Hashable, Codable {
    public var workspaceId: String
    public var principalId: String
    public var enrollmentId: String
    public var policyRevision: String

    public init(workspaceId: String, principalId: String, enrollmentId: String, policyRevision: String) {
        self.workspaceId = workspaceId
        self.principalId = principalId
        self.enrollmentId = enrollmentId
        self.policyRevision = policyRevision
    }
}

/// The summaries the phone may write to protected storage. No artifact text, ever.
public struct CachedSummaries: Sendable, Hashable, Codable {
    public var key: CacheKey
    public var runs: [MobileRun]
    public var runsAsOf: String?
    /// The page was partial when read, or the snapshot cut rows to fit.
    public var runsTruncated: Bool
    public var attention: [MobileAttentionRow]
    public var attentionAsOf: String?
    public var attentionTruncated: Bool
    public var waiting: Int?

    public init(
        key: CacheKey, runs: [MobileRun], runsAsOf: String?, runsTruncated: Bool, attention: [MobileAttentionRow],
        attentionAsOf: String?, attentionTruncated: Bool, waiting: Int?
    ) {
        self.key = key
        self.runs = runs
        self.runsAsOf = runsAsOf
        self.runsTruncated = runsTruncated
        self.attention = attention
        self.attentionAsOf = attentionAsOf
        self.attentionTruncated = attentionTruncated
        self.waiting = waiting
    }
}

extension SessionState {
    /// What may be cached now, bounded by `policy`, or nil when nothing may be (blocked, no
    /// policy revision is known yet, or a new revision awaits rediscovery).
    public func cacheSnapshot() -> CachedSummaries? {
        guard block == nil, pendingPolicyRevision == nil, let policyRevision else { return nil }
        let key = CacheKey(
            workspaceId: enrollment.workspaceId, principalId: enrollment.principalId,
            enrollmentId: enrollment.enrollmentId, policyRevision: policyRevision)
        let allRuns = runs?.value.items ?? []
        let allRows = attention?.value.items ?? []
        var snapshot = CachedSummaries(
            key: key, runs: Array(allRuns.prefix(policy.maxRuns)), runsAsOf: runs?.asOf,
            runsTruncated: runs?.value.truncated ?? false,
            attention: Array(allRows.prefix(policy.maxAttentionRows)), attentionAsOf: attention?.asOf,
            attentionTruncated: attention?.value.truncated ?? false, waiting: attention?.value.waiting)
        let encoder = JSONEncoder()
        while let size = try? encoder.encode(snapshot).count, size > policy.maxBytes {
            if snapshot.runs.count >= snapshot.attention.count, !snapshot.runs.isEmpty {
                snapshot.runs.removeLast()
            } else if !snapshot.attention.isEmpty {
                snapshot.attention.removeLast()
            } else {
                break
            }
        }
        snapshot.runsTruncated = snapshot.runsTruncated || snapshot.runs.count < allRuns.count
        snapshot.attentionTruncated = snapshot.attentionTruncated || snapshot.attention.count < allRows.count
        return snapshot
    }

    /// Show cached summaries as last observed. Refused when the key is not this enrollment and
    /// policy, when the age is unknown (clock rollback, reboot) or past the TTL, or when blocked.
    /// Restored data is never fresh: both collections stay marked for a reread.
    public mutating func restore(_ cached: CachedSummaries, ageSeconds: Double?) -> Bool {
        guard block == nil, pendingPolicyRevision == nil, let ageSeconds, ageSeconds >= 0, ageSeconds <= policy.ttlSeconds,
            cached.key.workspaceId == enrollment.workspaceId, cached.key.principalId == enrollment.principalId,
            cached.key.enrollmentId == enrollment.enrollmentId,
            policyRevision == nil || policyRevision == cached.key.policyRevision
        else { return false }
        policyRevision = cached.key.policyRevision
        let receivedAt = now - ageSeconds
        if let asOf = cached.runsAsOf {
            runs = Held(
                value: MobileRunsData(items: cached.runs, nextCursor: nil, truncated: cached.runsTruncated, restartRequired: false),
                asOf: asOf, receivedAt: receivedAt)
        }
        if let asOf = cached.attentionAsOf, let waiting = cached.waiting {
            attention = Held(
                value: MobileAttentionData(items: cached.attention, waiting: waiting, nextCursor: nil, truncated: cached.attentionTruncated),
                asOf: asOf, receivedAt: receivedAt)
        }
        needsRead.formUnion([.runs, .attention])
        return true
    }
}
