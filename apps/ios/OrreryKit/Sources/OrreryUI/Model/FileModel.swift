// A run's files on the phone (#2548): which files belong to what is on screen, what each is called
// by the screen and by VoiceOver, and the steps from a tap to a preview. The views only draw this.
// A file's name is untrusted text: it is shown and spoken as written, and never used as a path.

import Foundation
import OrreryTransport
import OrreryVault
import OrreryWire

/// What this phone may have of the files it is told about, by the session's capabilities.
public enum FileRights: Sendable, Hashable {
    /// The daemon names no files to phones.
    case none
    /// Names, types and sizes: the owner has not allowed this phone their contents.
    case names
    case contents

    public static func of(_ session: MobileSessionData?) -> FileRights {
        guard let session, session.capabilities.contains(MobileFileContract.filesCapability) else { return .none }
        return session.capabilities.contains(MobileFileContract.bodiesCapability) ? .contents : .names
    }
}

/// One file as it is listed and as its preview is named.
public struct FileRowModel: Sendable, Hashable, Identifiable {
    public var id: MobileFileRef { ref }
    public let ref: MobileFileRef
    public let stepRunId: String
    public let name: String
    public let kind: String
    public let size: String

    public init(_ item: MobileFileItem) {
        ref = item.ref
        stepRunId = item.stepRunId
        name = item.name
        kind = FileWords.kind(item.mediaType)
        size = FileWords.size(item.size)
    }

    /// The line under the name.
    public var detail: String { "\(kind), \(size)" }

    /// What VoiceOver reads for the row: name, kind, size.
    public var accessibilityLabel: String { "\(name), \(kind), \(size)" }
}

public enum FileModel {
    /// The files each listed step made, and the ones of steps the read left out.
    public static func byStep(_ run: MobileRun) -> (steps: [String: [FileRowModel]], other: [FileRowModel]) {
        let rows = (run.files?.items ?? []).map(FileRowModel.init)
        let listed = Set(run.steps.map(\.stepRunId))
        return (Dictionary(grouping: rows.filter { listed.contains($0.stepRunId) }, by: \.stepRunId), rows.filter { !listed.contains($0.stepRunId) })
    }

    /// The files an attention item is about, in the daemon's order.
    public static func rows(_ item: MobileAttentionItem) -> [FileRowModel] {
        (item.files?.items ?? []).map(FileRowModel.init)
    }

    /// Why a list of files may be short. Nil when it is whole, also when it is empty.
    public static func note(_ files: MobileFiles?) -> String? {
        switch files?.completeness {
        case .truncated?: "Not every file is listed. Open the run on your desktop for the rest."
        case .omitted?: "Files are not included in this read."
        case .complete?, nil: nil
        }
    }

    /// What VoiceOver calls a preview: the file's name and its kind.
    public static func previewLabel(_ file: MobileFileDescription) -> String {
        "\(file.name), \(FileWords.kind(file.mediaType))"
    }

    /// The name a file is shared under: its own without folders, control characters and ending.
    /// The system adds the ending of the type the daemon checked.
    public static func shareName(_ file: MobileFileDescription) -> String {
        let last = file.name.split(whereSeparator: { $0 == "/" || $0 == "\\" }).last ?? ""
        let plain = last.unicodeScalars.map { scalar -> Unicode.Scalar in
            let category = scalar.properties.generalCategory
            return scalar == ":" || category == .control || category == .format ? "-" : scalar
        }
        var base = Substring(String(String.UnicodeScalarView(plain)))
        if let dot = base.lastIndex(of: "."), dot != base.startIndex { base = base[..<dot] }
        base = base.drop { $0 == "." || $0 == " " }
        return base.isEmpty ? "file" : String(base.prefix(100))
    }
}

extension CompanionSnapshot {
    /// The file `ref` names, while a run or an attention item the phone holds still lists it.
    public func file(_ ref: MobileFileRef, runId: String) -> MobileFileItem? {
        let listed = run(runId)?.files?.items.first { $0.ref == ref }
        return listed ?? attention?.data.items.lazy
            .compactMap(\.known).filter { $0.runId == runId }
            .compactMap { $0.files?.items.first { $0.ref == ref } }.first
    }
}

public enum FileWords {
    /// The kind of file in a word, from its media type.
    public static func kind(_ mediaType: String) -> String {
        if mediaType == "application/pdf" { return "PDF document" }
        switch mediaType.prefix(while: { $0 != "/" }) {
        case "image": return "Image"
        case "audio": return "Audio"
        case "video": return "Video"
        case "text": return "Text"
        default: return "File"
        }
    }

    /// `73 bytes`, `1.2 MB`: thousands, as iOS counts sizes. The same on every platform.
    public static func size(_ bytes: Int) -> String {
        if bytes < 1_000 { return counted(bytes, "byte") }
        var value = Double(bytes) / 1_000
        var unit = "KB"
        for next in ["MB", "GB"] where value >= 999.5 {
            value /= 1_000
            unit = next
        }
        let tenths = Int((value * 10).rounded())
        let text = tenths < 100 && tenths % 10 != 0 ? "\(tenths / 10).\(tenths % 10)" : "\(Int(value.rounded()))"
        return "\(text)\u{00A0}\(unit)"
    }

    public static func progress(_ received: Int, of size: Int) -> String {
        "\(self.size(received)) of \(self.size(size))"
    }

    public static let asking = "Asking Orrery about this file."
    public static let unlisted = "This file is no longer listed. Go back to the run."

    /// Before more than ``FileCostRule/freeBytes`` over a network that costs.
    public static func costs(_ bytes: Int) -> String {
        "This phone is on mobile data, a personal hotspot or in Low Data Mode. Fetching this file takes \(size(bytes))."
    }

    public static func fetchButton(_ bytes: Int) -> String { "Fetch \(size(bytes))" }

    public static func reason(_ reason: FilePreview.Reason) -> String {
        switch reason {
        case .noViewer: "This phone has no viewer for this kind of file. Open it on your desktop."
        case .noBytes(let failure):
            switch failure {
            case .withheld: "This phone gets this file's name only. Open it on your desktop."
            case .tooLarge: "Too large to send to a phone. Open it on your desktop."
            case .protected: "Orrery sends nobody this file's contents."
            case .gone: "This file is no longer stored."
            case .missing: "This file is not available to this phone, or it changed. Try again."
            case .unsupported: "Orrery on your desktop sends no files to phones now."
            case .unavailable: "Orrery could not be reached. What arrived is kept for the next try."
            case .busy: "Orrery asked this phone to slow down. Try again in a minute."
            case .damaged: "What arrived is not the file Orrery described, so it is not shown."
            case .unreadable: "Orrery's answer could not be read."
            case .notStored: "This phone could not store the file. Free some space and try again."
            case .revoked: "This phone's access was revoked."
            case .cancelled: "Fetching stopped."
            }
        }
    }
}

/// Where one file is on its way from a tap to a preview.
public struct FilePreview: Sendable, Hashable {
    public enum Phase: Sendable, Hashable {
        /// `mobile.fileStat` is on its way.
        case asking
        case fetching(received: Int, size: Int)
        /// It costs: nothing is fetched before the person asks for this many bytes.
        case waitsForTap(remaining: Int)
        case shown(FetchedFile)
        /// Name, type and size, and why there is no more.
        case card(Reason)
    }

    public enum Reason: Sendable, Hashable {
        /// The daemon may send it, and this phone has nothing to show it with.
        case noViewer
        case noBytes(FileFailure)

        /// Whether asking again could end otherwise.
        public var offersRetry: Bool {
            switch self {
            case .noViewer: false
            case .noBytes(let failure):
                switch failure {
                case .missing, .unavailable, .busy, .damaged, .unreadable, .notStored, .cancelled: true
                case .withheld, .tooLarge, .protected, .gone, .unsupported, .revoked: false
                }
            }
        }
    }

    /// As listed first, then as the daemon described it.
    public var file: MobileFileDescription
    public var phase: Phase

    public init(file: MobileFileDescription, phase: Phase) {
        self.file = file
        self.phase = phase
    }

    /// A file as its list names it, before the daemon was asked.
    public init(listed item: MobileFileItem, phase: Phase = .asking) {
        self.init(file: MobileFileDescription(name: item.name, mediaType: item.mediaType, size: item.size), phase: phase)
    }

    /// The file to preview and to offer in the share sheet: only one that is here and that this
    /// phone may have, so both end when the owner takes that back.
    public func shared(_ rights: FileRights) -> FetchedFile? {
        guard rights == .contents, case .shown(let fetched) = phase else { return nil }
        return fetched
    }
}

/// What a file's screen shows is an answer to. When any of it changes, what was shown is taken off the
/// screen, with its share button, until the daemon has answered again.
public struct FileQuestion: Sendable, Hashable {
    /// As the run or the approval lists it now. Nil when neither does any more.
    public var item: MobileFileItem?
    public var rights: FileRights
    /// Which daemon answers for which phone, and under which policy.
    public var authority: MobileContext?
    /// The bytes the person said yes to over a network that costs.
    public var allowed: Int
    public var attempt: Int
    /// Whether the app is in front. Coming back asks again.
    public var inFront: Bool

    public init(item: MobileFileItem?, rights: FileRights, authority: MobileContext?, allowed: Int = 0, attempt: Int = 0, inFront: Bool = true) {
        self.item = item
        self.rights = rights
        self.authority = authority
        self.allowed = allowed
        self.attempt = attempt
        self.inFront = inFront
    }
}

/// The preview of one file's screen, held together with the question it answers. An answer to an
/// earlier question is dropped, also one that is the same question asked before something changed.
public struct FileStage: Sendable {
    private var question: FileQuestion?
    private var turn = 0
    private var preview: FilePreview?

    public init() {}

    /// Ask anew: nothing is shown until the turn given back reports.
    public mutating func begin(_ question: FileQuestion) -> Int {
        self.question = question
        turn += 1
        preview = nil
        return turn
    }

    /// The screen asks something else now. Nothing is shown until a turn for it began and reported.
    public mutating func turn(to question: FileQuestion) {
        if question != self.question { _ = begin(question) }
    }

    /// What a turn has to show. False when another began since, and then nothing changes.
    public mutating func show(_ next: FilePreview, turn: Int) -> Bool {
        guard turn == self.turn else { return false }
        preview = next
        return true
    }

    /// The answer to exactly this question, if it has come.
    public func preview(for question: FileQuestion) -> FilePreview? {
        question == self.question ? preview : nil
    }
}

/// Describes and fetches files. `FileFetcher` is the live one.
public protocol FileService: Sendable {
    func describe(_ ref: MobileFileRef) async -> Result<DescribedFile, FileFailure>
    func fetch(_ described: DescribedFile, allowed: Int, progress: @Sendable (Int, Int) async -> Void) async -> FileFetch
}

extension FileFetcher: FileService {}

public enum FileOpening {
    /// From a listed file to what its screen shows, reporting each step. The daemon is asked every
    /// time, also for a file that is already on the phone: a right taken back holds at once.
    /// Reports nothing more when the task is cancelled.
    ///
    /// - Parameter allowed: the bytes the person said yes to over a network that costs.
    public static func open(
        _ item: MobileFileItem, rights: FileRights, service: any FileService, allowed: Int = 0,
        report: @Sendable (FilePreview) async -> Void
    ) async {
        var preview = FilePreview(listed: item)
        @Sendable func tell(_ preview: FilePreview) async {
            if !Task.isCancelled { await report(preview) }
        }
        func end(_ reason: FilePreview.Reason) async {
            preview.phase = .card(reason)
            await tell(preview)
        }
        // Names only: there is nothing to ask for.
        guard rights == .contents else { return await end(.noBytes(.withheld)) }
        await tell(preview)
        var refused: String?
        while true {
            let described: DescribedFile
            switch await service.describe(item.ref) {
            case .success(let answer): described = answer
            case .failure(let failure): return await end(.noBytes(failure))
            }
            let stat = described.stat
            if let file = stat.file { preview.file = file }
            switch stat.state {
            case .withheld: return await end(.noBytes(.withheld))
            case .tooLarge: return await end(.noBytes(.tooLarge))
            case .protected: return await end(.noBytes(.protected))
            case .gone: return await end(.noBytes(.gone))
            case .available: break
            }
            guard FileType(mediaType: preview.file.mediaType) != nil else { return await end(.noViewer) }
            // The version just refused, described again: asking for it a third time changes nothing.
            guard let hash = stat.contentHash, hash != refused else { return await end(.noBytes(.missing)) }
            let file = preview.file
            let outcome = await service.fetch(described, allowed: allowed) { received, size in
                await tell(FilePreview(file: file, phase: .fetching(received: received, size: size)))
            }
            switch outcome {
            case .fetched(let fetched): preview.phase = .shown(fetched)
            case .waitsForTap(let remaining): preview.phase = .waitsForTap(remaining: remaining)
            case .failed(.missing) where refused == nil:
                // It changed while it was fetched: show the file as it is now.
                refused = hash
                continue
            case .failed(let failure): return await end(.noBytes(failure))
            }
            return await tell(preview)
        }
    }
}
