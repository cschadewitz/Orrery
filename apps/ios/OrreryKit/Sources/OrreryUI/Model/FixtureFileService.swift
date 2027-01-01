// The file screens' synthetic source for previews and simulator tests: the shared `files.json`,
// read through the same strict decoder a live answer goes through. It names the fixture's files in
// a snapshot, shows the fixture's picture from its two pieces, and answers for the other files as the
// fixture's daemon refuses them. Nothing is fetched from anywhere.

import Foundation
import OrreryTransport
import OrreryVault
import OrreryWire

/// What `-orrery-files` plays: a phone that may have files, or one that only gets their names.
public enum FixtureFiles: String, Sendable, CaseIterable {
    case on
    case namesOnly = "names-only"
}

public struct FixtureFileService: FileService {
    private let run: MobileRun
    private let attention: [MobileAttentionRow]
    private let stat: MobileFileStat
    private let protected: MobileFileStat
    private let bytes: [UInt8]
    private let cache: FileCache

    public enum Failure: Error { case shape(String) }

    /// Decodes the bytes of `files.json`. `folder` is where the checked picture is written.
    public init(files: Data, folder: URL) throws {
        guard case .success(let value) = MobileWire.decodeJSON(files) else { throw Failure.shape("files") }
        func entry(_ id: String) throws -> JSONValue {
            guard let found = value[member: id] else { throw Failure.shape(id) }
            return found
        }
        func described(_ id: String) throws -> MobileFileStat {
            guard case .success(let stat) = MobileWire.parseFileStat(try entry(id)) else { throw Failure.shape(id) }
            return stat
        }
        func piece(_ id: String) throws -> [UInt8] {
            guard case .success(let piece) = MobileWire.parseFilePiece(try entry(id)) else { throw Failure.shape(id) }
            return piece.bytes
        }
        guard case .success(.runs(let runs)) = MobileWire.parsePacket(try entry("run")), let run = runs.data.items.first
        else { throw Failure.shape("run") }
        guard case .success(.attention(let attention)) = MobileWire.parsePacket(try entry("attention"))
        else { throw Failure.shape("attention") }
        self.run = run
        self.attention = attention.data.items
        stat = try described("stat")
        protected = try described("stat-omitted")
        bytes = try piece("piece") + piece("piece-last")
        cache = FileCache(root: folder)
        try cache.open(enrollmentId: stat.context.enrollmentId)
    }

    /// `snapshot` as a daemon that names files would have made it. A run and an attention item get
    /// their lists by id; anything the fixture does not know stays as it is.
    public func naming(in snapshot: CompanionSnapshot, _ files: FixtureFiles) -> CompanionSnapshot {
        var snapshot = snapshot
        guard snapshot.session != nil else { return snapshot }
        snapshot.session?.data.capabilities.append(MobileFileContract.filesCapability)
        if files == .on { snapshot.session?.data.capabilities.append(MobileFileContract.bodiesCapability) }
        if let index = snapshot.runs?.data.items.firstIndex(where: { $0.runId == run.runId }) {
            snapshot.runs?.data.items[index].files = run.files
        }
        let items = snapshot.attention?.data.items ?? []
        snapshot.attention?.data.items = items.map { row in
            guard case .known(var item) = row,
                let named = attention.lazy.compactMap(\.known).first(where: { $0.runId == item.runId && $0.requestId == item.requestId })
            else { return row }
            item.files = named.files
            return .known(item)
        }
        return snapshot
    }

    public func describe(_ ref: MobileFileRef) async -> Result<DescribedFile, FileFailure> {
        guard let stat = [stat, protected].first(where: { $0.ref == ref }), let lease = cache.lease(enrollmentId: stat.context.enrollmentId)
        else { return .failure(.withheld) }
        return .success(DescribedFile(stat: stat, lease: lease))
    }

    public func fetch(_ described: DescribedFile, allowed: Int, progress: @Sendable (Int, Int) async -> Void) async -> FileFetch {
        let stat = described.stat
        guard stat == self.stat, let file = stat.file, let hash = stat.contentHash, let type = FileType(mediaType: file.mediaType)
        else { return .failed(.missing) }
        do {
            let draft = try cache.draft(contentHash: hash, size: file.size, lease: described.lease)
            try draft.restart()
            try draft.append(bytes)
            return .fetched(FetchedFile(url: try draft.finish(type: type), type: type, description: file))
        } catch {
            return .failed(.notStored)
        }
    }
}
