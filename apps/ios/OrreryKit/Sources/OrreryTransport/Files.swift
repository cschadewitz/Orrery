// The files of a run, fetched for a screen that shows one (#2548, protocol 2.198): describe it with
// `mobile.fileStat`, then ask for `mobile.filePiece` after piece and write them to the protected
// cache. Nothing is handed to a viewer before SHA-256 of the whole file is the hash the daemon
// described, and what a viewer gets is a file on this phone, never an address with a credential.
//
// - **One at a time.** The daemon allows a phone 120 pieces a minute. A second fetch waits for the
//   first, which ends early when its screen goes away.
// - **Cancelling keeps the part.** The next fetch of the same content goes on from it.
// - **Too many pieces is a wait, not a failure.** The daemon's allowance fills again at two pieces a
//   second, so the fetch asks again after a second, for up to a minute of refusals in a row.
// - **Mobile data.** Whether the rest needs a tap is asked again before every piece, so a phone that
//   leaves its Wi-Fi in the middle of a large file stops there and asks.
// - **A file that changed** is refused by the daemon as if it did not exist. The fetch ends with
//   `missing` and the caller describes the file again.

import Foundation
import OrreryVault
import OrreryWire

/// Why a file cannot be shown. Fixed values, never a server's text.
public enum FileFailure: Error, Sendable, Hashable {
    /// This phone gets no bytes of it: the owner's policy, or its type.
    case withheld
    /// Nobody is sent it: too large to send, held back, or no longer there.
    case tooLarge, protected, gone
    /// The daemon has no such file for this phone, or not this version any more.
    case missing
    /// Orrery sends no files to phones now.
    case unsupported
    /// The daemon could not be reached or could not answer.
    case unavailable
    /// The daemon kept asking this phone to slow down.
    case busy
    /// The bytes that came are not the ones the daemon described.
    case damaged
    /// An answer the strict reader refused, or one that is not about this file or this phone.
    case unreadable
    /// The phone could not keep it: no room, or it is locked.
    case notStored
    /// The credential was refused: the phone pairs again.
    case revoked
    case cancelled

    init(_ failure: TransportFailure) {
        switch failure {
        case .cancelled: self = .cancelled
        case .server(DaemonErrorCode.artifactMissing, _), .server(DaemonErrorCode.runNotFound, _): self = .missing
        case .server(DaemonErrorCode.authForbidden, _): self = .withheld
        case .server(DaemonErrorCode.protocolMethod, _): self = .unsupported
        case _ where failure.isCredentialInvalid: self = .revoked
        case _ where failure.isRateLimited: self = .busy
        case _ where failure.readFailure.code == .unavailable && failure.readFailure.retryable: self = .unavailable
        default: self = .unreadable
        }
    }

    init(_ error: any Error) {
        switch error as? FileCacheError {
        case .tooLarge: self = .tooLarge
        case .wrongHash: self = .damaged
        // Emptied under a fetch: the owner took back the right to it, or the phone was signed out.
        case .closed: self = .withheld
        case .storage, nil: self = .notStored
        }
    }
}

/// What the daemon said about a file, and the lease on this phone's files from before it was asked.
/// Files removed since then, or a cache opened for another phone, end it: it fetches nothing.
public struct DescribedFile: Sendable, Hashable {
    public var stat: MobileFileStat
    public let lease: FileLease

    public init(stat: MobileFileStat, lease: FileLease) {
        self.stat = stat
        self.lease = lease
    }
}

/// A file on this phone whose bytes were checked.
public struct FetchedFile: Sendable, Hashable {
    public var url: URL
    public var type: FileType
    public var description: MobileFileDescription

    public init(url: URL, type: FileType, description: MobileFileDescription) {
        self.url = url
        self.type = type
        self.description = description
    }
}

public enum FileFetch: Sendable, Hashable {
    case fetched(FetchedFile)
    /// Nothing more is fetched until the person says yes to this many bytes.
    case waitsForTap(remaining: Int)
    case failed(FileFailure)
}

/// One enrollment's files.
public actor FileFetcher {
    /// The waits between tries when the daemon does not answer.
    static let outageWaits: [Double] = [1, 2, 5]
    /// How many refusals for speed in a row are waited out, a second each.
    static let patience = 60

    private var enrollment: StoredEnrollment
    private let rpc: RPCClient
    private let cache: FileCache
    private let cost: any NetworkCostSource
    private let clock: TransportClock
    private var fetching = false
    private var waiting: [CheckedContinuation<Void, Never>] = []

    /// `http` must take a reply of ``replyBytes``.
    public init(
        enrollment: StoredEnrollment, http: any HTTPExchanging, cache: FileCache, cost: any NetworkCostSource,
        clock: TransportClock = .system, makeId: @escaping @Sendable () -> String = { UUID().uuidString.lowercased() }
    ) throws {
        guard let origin = PinnedOrigin(enrollment.origin) else { throw TransportFailure.originMismatch }
        self.enrollment = enrollment
        self.cache = cache
        self.cost = cost
        self.clock = clock
        rpc = RPCClient(origin: origin, http: http, maxBodyBytes: Self.replyBytes, makeId: makeId)
    }

    /// The largest reply there is: one piece in base64 and its envelope.
    public static let replyBytes = MobileFileContract.pieceReplyBytes + MobileWire.envelopeAllowance

    /// A renewed credential: the same enrollment, a new bearer.
    public func replaceCredential(_ renewed: StoredEnrollment) {
        guard renewed.enrollmentId == enrollment.enrollmentId else { return }
        enrollment = renewed
    }

    /// What the daemon says about a file now, and what this phone may do with it.
    public func describe(_ ref: MobileFileRef) async -> Result<DescribedFile, FileFailure> {
        // Before the question, so that files removed while the answer is on its way end it.
        guard let lease = cache.lease(enrollmentId: enrollment.enrollmentId) else { return .failure(.withheld) }
        let params = JSONValue.object([JSONMember("ref", ref.json)])
        return await ask(MobileFileContract.statMethod, params, MobileWire.parseFileStat).flatMap { stat in
            guard isOurs(stat.context), stat.ref == ref else { return .failure(.unreadable) }
            return .success(DescribedFile(stat: stat, lease: lease))
        }
    }

    /// The described file, from the cache or from the daemon. `allowed` is the number of
    /// bytes the person said yes to, and `progress` gets the bytes there are and the whole size.
    public func fetch(
        _ described: DescribedFile, allowed: Int = 0, progress: @Sendable (Int, Int) async -> Void = { _, _ in }
    ) async -> FileFetch {
        let (stat, lease) = (described.stat, described.lease)
        guard stat.state == .available, isOurs(stat.context), let file = stat.file, let contentHash = stat.contentHash,
            let type = FileType(mediaType: file.mediaType)
        else { return .failed(.withheld) }
        await takeTurn()
        defer { endTurn() }
        if Task.isCancelled { return .failed(.cancelled) }
        do {
            if let url = try cache.file(contentHash: contentHash, type: type, lease: lease) {
                return .fetched(FetchedFile(url: url, type: type, description: file))
            }
            let draft = try cache.draft(contentHash: contentHash, size: file.size, lease: lease)
            // Bytes from an earlier fetch may be the wrong ones: that is worth one more try.
            var mayRestart = draft.received > 0
            while true {
                if let stop = await receive(stat.ref, contentHash, into: draft, allowed: allowed, progress: progress) { return stop }
                do {
                    let url = try draft.finish(type: type)
                    return .fetched(FetchedFile(url: url, type: type, description: file))
                } catch FileCacheError.wrongHash {
                    guard mayRestart else {
                        draft.discard()
                        return .failed(.damaged)
                    }
                    mayRestart = false
                }
            }
        } catch {
            return .failed(FileFailure(error))
        }
    }

    /// Fetch what is missing. Nil when every byte is there.
    private func receive(
        _ ref: MobileFileRef, _ contentHash: String, into draft: FileDraft, allowed: Int, progress: @Sendable (Int, Int) async -> Void
    ) async -> FileFetch? {
        await progress(draft.received, draft.size)
        while draft.received < draft.size {
            let remaining = draft.size - draft.received
            if FileCostRule.waits(remaining: remaining, cost: cost.current(), allowed: allowed) {
                return .waitsForTap(remaining: remaining)
            }
            let length = min(MobileFileContract.pieceBytes, remaining)
            let params = JSONValue.object([
                JSONMember("ref", ref.json), JSONMember("contentHash", .string(contentHash)),
                JSONMember("offset", .number(Double(draft.received))), JSONMember("length", .number(Double(length))),
            ])
            switch await ask(MobileFileContract.pieceMethod, params, MobileWire.parseFilePiece) {
            case .failure(let failure):
                // This content cannot be had any more, so its part is of no use.
                if failure == .missing || failure == .withheld { draft.discard() }
                return .failed(failure)
            case .success(let piece):
                guard isOurs(piece.context), piece.contentHash == contentHash, piece.offset == draft.received,
                    piece.size == draft.size, piece.bytes.count == length
                else { return .failed(.unreadable) }
                do { try draft.append(piece.bytes) } catch { return .failed(FileFailure(error)) }
                await progress(draft.received, draft.size)
            }
        }
        return nil
    }

    private func isOurs(_ context: MobileContext) -> Bool {
        context.workspaceId == enrollment.workspaceId && context.principalId == enrollment.principalId
            && context.enrollmentId == enrollment.enrollmentId
    }

    /// One call, asked again while waiting can help.
    private func ask<T>(
        _ method: String, _ params: JSONValue, _ parse: (JSONValue) -> Result<T, MobileRefusal>
    ) async -> Result<T, FileFailure> {
        var outages = Self.outageWaits[...]
        var patience = Self.patience
        while true {
            if Task.isCancelled { return .failure(.cancelled) }
            switch await rpc.call(method, params: params, bearer: enrollment.token) {
            case .success(let value): return parse(value).mapError { _ in .unreadable }
            case .failure(let failure):
                let reason = FileFailure(failure)
                if reason == .busy, patience > 0 {
                    patience -= 1
                    await clock.sleep(1)
                } else if reason == .unavailable, let wait = outages.popFirst() {
                    await clock.sleep(wait)
                } else {
                    return .failure(Task.isCancelled ? .cancelled : reason)
                }
            }
        }
    }

    private func takeTurn() async {
        if !fetching {
            fetching = true
        } else {
            await withCheckedContinuation { waiting.append($0) }
        }
    }

    /// Hand the turn to the one that waited longest. One whose screen went away gives it back.
    private func endTurn() {
        if waiting.isEmpty { fetching = false } else { waiting.removeFirst().resume() }
    }
}
