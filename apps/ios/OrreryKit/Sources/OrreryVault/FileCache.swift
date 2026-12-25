// The files of runs this phone has fetched (#2548), in the app's caches folder: one folder for the
// one enrollment the cache is open for, one file per content hash. On the phone every file has
// complete protection, so none can be read or written while the phone is locked, and the folder is
// excluded from backup. The names on disk are hashes: a file's own name is untrusted text and never
// becomes part of a path.
//
// A file is written into `<hash>.part` in the same folder, and takes its name only once SHA-256 of
// the whole part is that hash. A part that a closed screen or a lost connection left behind is where
// the next fetch goes on. A finished file is hashed again each time it is opened.
//
// `close()` belongs to forgetting an enrollment. It removes everything, and a fetch still under way
// can store nothing afterwards: each write asks, under the same lock, whether the cache is still the
// one the fetch began with.

import Foundation

public enum FileCacheError: Error, Sendable, Hashable {
    /// The cache was emptied or closed, or is open for another enrollment.
    case closed
    /// More than the whole cache may hold.
    case tooLarge
    /// The bytes are not the ones the hash names. They have been thrown away.
    case wrongHash
    /// The disk said no: it is full, or the phone is locked.
    case storage
}

public final class FileCache: @unchecked Sendable {
    /// The most the phone keeps. The files opened longest ago go first.
    public static let standardLimit = 200 * 1024 * 1024

    let root: URL
    let limit: Int
    private let lock = NSLock()
    /// The folder of the enrollment the cache is open for.
    private var folder: URL?
    /// Moves on whenever files are removed as a whole, which ends every fetch begun before.
    private var generation = 0

    public init(root: URL, limit: Int = FileCache.standardLimit) {
        self.root = root
        self.limit = limit
    }

    /// `Library/Caches/OrreryCompanion/files` in the app's container.
    public static func standard() throws -> FileCache {
        let base = try FileManager.default.url(for: .cachesDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
        return FileCache(root: base.appendingPathComponent("OrreryCompanion", isDirectory: true).appendingPathComponent("files", isDirectory: true))
    }

    /// Open for one enrollment, and remove what any other left.
    public func open(enrollmentId: String) throws {
        try lock.withLock {
            let folder = root.appendingPathComponent(OrrerySHA256.hex(enrollmentId.utf8), isDirectory: true)
            if self.folder != folder { generation += 1 }
            self.folder = nil
            do {
                try Self.makeFolder(root)
                for other in try FileManager.default.contentsOfDirectory(atPath: root.path) where other != folder.lastPathComponent {
                    try FileManager.default.removeItem(at: root.appendingPathComponent(other))
                }
                try Self.makeFolder(folder)
            } catch {
                throw FileCacheError.storage
            }
            self.folder = folder
        }
    }

    /// Remove every file and stay open: the owner took back the right to have them.
    public func clear() throws {
        try lock.withLock { try removeAll() }
    }

    /// Remove every file and keep nothing more until `open`: revoked, signed out or replaced.
    /// What cannot be removed throws, and the next `open` or `close` tries again.
    public func close() throws {
        try lock.withLock {
            folder = nil
            try removeAll()
        }
    }

    private func removeAll() throws {
        generation += 1
        guard FileManager.default.fileExists(atPath: root.path) else { return }
        do { try FileManager.default.removeItem(at: root) } catch { throw FileCacheError.storage }
    }

    /// The finished file with this content, or nil. One whose bytes are not that content any more
    /// is removed.
    public func file(contentHash: String, type: FileType) -> URL? {
        guard Self.isHash(contentHash), let (folder, began) = try? current() else { return nil }
        let url = folder.appendingPathComponent("\(contentHash).\(type.fileExtension)")
        let descriptor = systemOpen(url.path, O_RDONLY | O_NOFOLLOW | O_CLOEXEC)
        guard descriptor >= 0 else { return nil }
        defer { systemClose(descriptor) }
        guard Self.regularSize(descriptor) != nil, FileDigest.hex(of: descriptor) == contentHash else {
            try? whileCurrent(began) { _ in _ = unlink(url.path) }
            return nil
        }
        // Opened now: the last to go when room is needed.
        try? FileManager.default.setAttributes([.modificationDate: Date()], ofItemAtPath: url.path)
        return url
    }

    /// Where the bytes of a file go while they arrive: new, or what an earlier fetch left.
    public func draft(contentHash: String, size: Int) throws -> FileDraft {
        guard Self.isHash(contentHash), size >= 0 else { throw FileCacheError.wrongHash }
        guard size <= limit else { throw FileCacheError.tooLarge }
        let (_, began) = try current()
        return try whileCurrent(began) { folder in
            let url = folder.appendingPathComponent("\(contentHash).part")
            Self.makeRoom(for: size, limit: limit, in: folder, keeping: url.lastPathComponent)
            let descriptor = try Self.openPart(url, size: size)
            guard let received = Self.regularSize(descriptor) else {
                systemClose(descriptor)
                throw FileCacheError.storage
            }
            return FileDraft(
                cache: self, generation: began, url: url, descriptor: descriptor, contentHash: contentHash, size: size, received: received)
        }
    }

    private func current() throws -> (URL, Int) {
        try lock.withLock {
            guard let folder else { throw FileCacheError.closed }
            return (folder, generation)
        }
    }

    /// Do something to the folder while nothing can empty or close the cache.
    fileprivate func whileCurrent<T>(_ began: Int, _ body: (URL) throws -> T) throws -> T {
        try lock.withLock {
            guard let folder, generation == began else { throw FileCacheError.closed }
            // `clear` removed the folder with the files.
            if !FileManager.default.fileExists(atPath: folder.path) {
                do {
                    try Self.makeFolder(root)
                    try Self.makeFolder(folder)
                } catch {
                    throw FileCacheError.storage
                }
            }
            return try body(folder)
        }
    }

    // MARK: - The disk

    /// A part from before is taken only when it is a plain file with no other name and not longer
    /// than the file; anything else at that name is removed, never written into or followed.
    private static func openPart(_ url: URL, size: Int) throws -> Int32 {
        let existing = systemOpen(url.path, O_RDWR | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK)
        if existing >= 0 {
            if let length = regularSize(existing), length <= size { return existing }
            systemClose(existing)
        }
        try? FileManager.default.removeItem(at: url)
        let descriptor = systemOpen(url.path, O_RDWR | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0o600)
        guard descriptor >= 0 else { throw FileCacheError.storage }
        do {
            try protect(url)
        } catch {
            systemClose(descriptor)
            unlink(url.path)
            throw FileCacheError.storage
        }
        return descriptor
    }

    /// The length of a plain file with a single name, else nil.
    fileprivate static func regularSize(_ descriptor: Int32) -> Int? {
        var info = stat()
        guard fstat(descriptor, &info) == 0, info.st_mode & S_IFMT == S_IFREG, info.st_nlink == 1 else { return nil }
        return Int(info.st_size)
    }

    /// Remove the files opened longest ago until `size` more fit beside the rest.
    private static func makeRoom(for size: Int, limit: Int, in folder: URL, keeping name: String) {
        let keys: Set<URLResourceKey> = [.fileSizeKey, .contentModificationDateKey]
        let urls = (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: Array(keys))) ?? []
        var files = urls.filter { $0.lastPathComponent != name }.map { url in
            let values = try? url.resourceValues(forKeys: keys)
            return (url: url, size: values?.fileSize ?? 0, opened: values?.contentModificationDate ?? .distantPast)
        }
        files.sort { $0.opened < $1.opened }
        var total = files.reduce(0) { $0 + $1.size }
        for file in files where total + size > limit {
            guard (try? FileManager.default.removeItem(at: file.url)) != nil else { continue }
            total -= file.size
        }
    }

    private static func makeFolder(_ url: URL) throws {
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        try protect(url)
        try FileSummaryCache.excludeFromBackup(url)
    }

    private static func protect(_ url: URL) throws {
        #if os(iOS) || os(watchOS) || os(tvOS) || os(visionOS)
        try FileManager.default.setAttributes([.protectionKey: FileProtectionType.complete], ofItemAtPath: url.path)
        #endif
    }

    /// 64 lower-case hex digits: the only text that becomes a name on disk.
    private static func isHash(_ text: String) -> Bool {
        text.utf8.count == 64
            && text.utf8.allSatisfy { (UInt8(ascii: "0")...UInt8(ascii: "9")).contains($0) || (UInt8(ascii: "a")...UInt8(ascii: "f")).contains($0) }
    }
}

/// One file while its bytes arrive. Used by one fetch at a time.
public final class FileDraft: @unchecked Sendable {
    private let cache: FileCache
    private let generation: Int
    private let url: URL
    private let descriptor: Int32
    private let contentHash: String
    public let size: Int
    /// How many bytes from the start are on disk.
    public private(set) var received: Int

    fileprivate init(cache: FileCache, generation: Int, url: URL, descriptor: Int32, contentHash: String, size: Int, received: Int) {
        self.cache = cache
        self.generation = generation
        self.url = url
        self.descriptor = descriptor
        self.contentHash = contentHash
        self.size = size
        self.received = received
    }

    deinit { systemClose(descriptor) }

    /// Add the bytes that follow the ones already here.
    public func append(_ bytes: [UInt8]) throws {
        guard received + bytes.count <= size else { throw FileCacheError.tooLarge }
        try cache.whileCurrent(generation) { _ in
            var written = 0
            while written < bytes.count {
                let count = bytes[written...].withUnsafeBytes { pwrite(descriptor, $0.baseAddress, $0.count, off_t(received + written)) }
                if count < 0, errno == EINTR { continue }
                guard count > 0 else {
                    // Forget a half-written piece, so what is kept is exactly what was counted.
                    _ = ftruncate(descriptor, off_t(received))
                    throw FileCacheError.storage
                }
                written += count
            }
            received += written
        }
    }

    /// Throw the bytes away and begin again.
    public func restart() throws {
        try cache.whileCurrent(generation) { _ in
            guard ftruncate(descriptor, 0) == 0 else { throw FileCacheError.storage }
            received = 0
        }
    }

    /// Give up this file: remove the part.
    public func discard() {
        try? cache.whileCurrent(generation) { _ in
            if isStillTheNamedFile() { unlink(url.path) }
        }
    }

    /// Check the whole file against its hash, and only then give it its name. Bytes that are not
    /// the ones asked for are thrown away.
    public func finish(type: FileType) throws -> URL {
        guard fsync(descriptor) == 0, let digest = FileDigest.hex(of: descriptor) else { throw FileCacheError.storage }
        guard received == size, digest == contentHash else {
            try restart()
            throw FileCacheError.wrongHash
        }
        return try cache.whileCurrent(generation) { folder in
            let finished = folder.appendingPathComponent("\(contentHash).\(type.fileExtension)")
            guard isStillTheNamedFile(), rename(url.path, finished.path) == 0 else { throw FileCacheError.storage }
            return finished
        }
    }

    /// Whether the part's name still leads to the file that was written and hashed.
    private func isStillTheNamedFile() -> Bool {
        var named = stat()
        var held = stat()
        return lstat(url.path, &named) == 0 && fstat(descriptor, &held) == 0
            && named.st_ino == held.st_ino && named.st_dev == held.st_dev
    }
}

// `open` and `close` are also names of the cache's own methods.
private func systemOpen(_ path: String, _ flags: Int32, _ mode: mode_t = 0) -> Int32 { open(path, flags, mode) }
private func systemClose(_ descriptor: Int32) { _ = close(descriptor) }
