// The files of a run on the screens (#2548): where they are listed, what VoiceOver is given for
// each, and the way from a tap to a preview, a question or a card.

import Foundation
import OrreryFixtures
import OrrerySession
@testable import OrreryTransport
import OrreryUI
import OrreryVault
@testable import OrreryWire
import XCTest

/// Answers from a script, and records what it was asked.
private actor ScriptedFiles: FileService {
    private var stats: [Result<MobileFileStat, FileFailure>]
    private var fetches: [FileFetch]
    private let lease: FileLease
    private(set) var described: [MobileFileRef] = []
    private(set) var fetched: [(hash: String?, allowed: Int)] = []

    init(_ stats: [Result<MobileFileStat, FileFailure>], _ fetches: [FileFetch] = []) {
        self.stats = stats
        self.fetches = fetches
        let cache = FileCache(root: FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString))
        guard (try? cache.open(enrollmentId: "phone")) != nil, let lease = cache.lease(enrollmentId: "phone") else { fatalError() }
        self.lease = lease
        try? cache.close()
    }

    func describe(_ ref: MobileFileRef) async -> Result<DescribedFile, FileFailure> {
        described.append(ref)
        return stats.removeFirst().map { DescribedFile(stat: $0, lease: lease) }
    }

    func fetch(_ described: DescribedFile, allowed: Int, progress: @Sendable (Int, Int) async -> Void) async -> FileFetch {
        let stat = described.stat
        fetched.append((stat.contentHash, allowed))
        await progress(0, stat.file?.size ?? 0)
        return fetches.removeFirst()
    }
}

private actor Shown {
    private(set) var previews: [FilePreview] = []
    func add(_ preview: FilePreview) { previews.append(preview) }
    var phases: [FilePreview.Phase] { previews.map(\.phase) }
}

final class FileModelTests: XCTestCase {
    private var folder: URL!

    override func setUp() {
        folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    }

    override func tearDown() {
        try? FileManager.default.removeItem(at: folder)
    }

    private func service() throws -> FixtureFileService {
        try FixtureFileService(files: Data(contentsOf: Fixtures.directory.appendingPathComponent("files.json")), folder: folder)
    }

    private func snapshot(_ files: FixtureFiles = .on) throws -> CompanionSnapshot {
        try service().naming(in: FixtureDataSource(directory: Fixtures.directory).snapshot(), files)
    }

    private func stat(_ id: String) throws -> MobileFileStat {
        try MobileWire.parseFileStat(Fixtures.file(id)).get()
    }

    private func picture() throws -> MobileFileItem {
        let ref = MobileFileRef.media(runId: "synthetic-run-waiting", mediaId: "synthetic-media-screenshot")
        return try XCTUnwrap(snapshot().file(ref, runId: "synthetic-run-waiting"))
    }

    private func fetchedPicture() throws -> FetchedFile {
        let stat = try stat("stat")
        return FetchedFile(
            url: URL(fileURLWithPath: "/tmp/checked.png"), type: try XCTUnwrap(FileType(mediaType: "image/png")),
            description: try XCTUnwrap(stat.file))
    }

    // MARK: Lists

    func testARunListsItsFilesUnderTheStepThatMadeThem() throws {
        let snapshot = try snapshot()
        var run = try XCTUnwrap(snapshot.run("synthetic-run-waiting"))
        XCTAssertEqual(FileModel.byStep(run).steps["synthetic-step-review"]?.map(\.name), ["review.md", "checkout.png", "walkthrough.mp4"])
        XCTAssertEqual(FileModel.byStep(run).other, [])
        // The step list was cut: its files are still shown.
        run.steps = []
        XCTAssertEqual(FileModel.byStep(run).steps, [:])
        XCTAssertEqual(FileModel.byStep(run).other.count, 3)
        // An older daemon, or the flag off.
        run.files = nil
        XCTAssertEqual(FileModel.byStep(run).other, [])
        XCTAssertNil(FileModel.note(nil))
    }

    func testAnApprovalListsThePictureItIsAbout() throws {
        let snapshot = try snapshot()
        let ask = try XCTUnwrap(snapshot.attention?.data.items.compactMap(\.known).first { $0.source == .permission })
        let rows = FileModel.rows(ask)
        XCTAssertEqual(rows.map(\.name), ["login-form.png"])
        // Found from the approval, though the run's own list does not have it.
        XCTAssertNil(snapshot.run(ask.runId)?.files)
        XCTAssertEqual(snapshot.file(rows[0].ref, runId: ask.runId)?.name, "login-form.png")
        XCTAssertNil(snapshot.file(rows[0].ref, runId: "synthetic-run-waiting"), "another run does not have it")
        XCTAssertNil(CompanionSnapshot().file(rows[0].ref, runId: ask.runId), "gone with the data it was listed in")
        // The gate the simulator tests open.
        let gate = try XCTUnwrap(snapshot.attention?.data.items.first?.known)
        XCTAssertEqual(FileModel.rows(gate).map(\.name), ["review.md", "walkthrough.mp4"])
    }

    func testAShortListSaysSo() {
        XCTAssertNil(FileModel.note(MobileFiles(completeness: .complete, items: [])))
        XCTAssertNotNil(FileModel.note(MobileFiles(completeness: .truncated, items: [])))
        XCTAssertNotNil(FileModel.note(MobileFiles(completeness: .omitted, items: [])))
    }

    // MARK: VoiceOver and words

    func testVoiceOverNamesEachPreviewWithTheFilesNameAndKind() throws {
        let kinds = [
            "image/png": "Image", "image/jpeg": "Image", "image/gif": "Image", "image/webp": "Image", "image/avif": "Image",
            "audio/mpeg": "Audio", "audio/mp4": "Audio", "audio/wav": "Audio", "video/mp4": "Video", "application/pdf": "PDF document",
        ]
        for (mediaType, kind) in kinds {
            XCTAssertNotNil(FileType(mediaType: mediaType), "\(mediaType) has a preview")
            XCTAssertEqual(FileModel.previewLabel(MobileFileDescription(name: "a file", mediaType: mediaType, size: 1)), "a file, \(kind)")
        }
        let row = FileRowModel(try picture())
        XCTAssertEqual(row.accessibilityLabel, "checkout.png, Image, 73\u{00A0}bytes")
        XCTAssertEqual(row.detail, "Image, 73\u{00A0}bytes")
    }

    func testKindsOfFilesThatAreOnlyNamed() {
        XCTAssertEqual(FileWords.kind("text/markdown"), "Text")
        XCTAssertEqual(FileWords.kind("video/webm"), "Video")
        XCTAssertEqual(FileWords.kind("application/zip"), "File")
        XCTAssertEqual(FileWords.kind("nonsense"), "File")
    }

    func testSizes() {
        let words = [
            0: "0 bytes", 1: "1 byte", 999: "999 bytes", 1_000: "1 KB", 1_234: "1.2 KB", 9_960: "10 KB", 73_400: "73 KB",
            999_600: "1 MB", 5 * 1024 * 1024: "5.2 MB", 26_214_400: "26 MB", 1_500_000_000: "1.5 GB",
        ]
        for (bytes, text) in words {
            XCTAssertEqual(FileWords.size(bytes), text.replacingOccurrences(of: " ", with: "\u{00A0}"))
        }
    }

    func testTheTapSaysTheSize() {
        XCTAssertEqual(FileWords.fetchButton(26_214_400), "Fetch 26\u{00A0}MB")
        XCTAssertTrue(FileWords.costs(26_214_400).contains("26\u{00A0}MB"))
    }

    func testASharedNameHasNoFoldersAndNoTricks() {
        let names = [
            "checkout.png": "checkout", "../../etc/passwd": "passwd", ".hidden.png": "hidden", "a/b\\c:d.png": "c-d",
            "report.v2.pdf": "report.v2", "evil\u{202E}gnp.exe": "evil-gnp", "line\nbreak.png": "line-break", "...": "file", " ": "file",
        ]
        for (name, shared) in names {
            XCTAssertEqual(FileModel.shareName(MobileFileDescription(name: name, mediaType: "image/png", size: 1)), shared, name)
        }
        XCTAssertEqual(
            FileModel.shareName(MobileFileDescription(name: String(repeating: "x", count: 255), mediaType: "image/png", size: 1)).count, 100)
    }

    // MARK: Rights

    func testRightsComeFromTheSession() throws {
        XCTAssertEqual(FileRights.of(nil), .none)
        XCTAssertEqual(FileRights.of(try FixtureDataSource(directory: Fixtures.directory).snapshot().session?.data), .none)
        XCTAssertEqual(FileRights.of(try snapshot(.namesOnly).session?.data), .names)
        XCTAssertEqual(FileRights.of(try snapshot(.on).session?.data), .contents)
        var session = try XCTUnwrap(snapshot(.on).session?.data)
        session.capabilities.removeAll { $0 == MobileFileContract.filesCapability }
        XCTAssertEqual(FileRights.of(session), .none, "contents alone mean nothing")
    }

    func testAPhoneWithNamesOnlyAsksForNothing() async throws {
        let files = ScriptedFiles([])
        let shown = Shown()
        await FileOpening.open(try picture(), rights: .names, service: files) { await shown.add($0) }
        let phases = await shown.phases
        XCTAssertEqual(phases, [.card(.noBytes(.withheld))])
        let described = await files.described
        XCTAssertEqual(described, [])
        let file = await shown.previews.last?.file
        XCTAssertEqual(file?.name, "checkout.png")
    }

    func testOnlyAShownFileThePhoneMayHaveIsShared() throws {
        let file = try fetchedPicture()
        let shown = FilePreview(file: file.description, phase: .shown(file))
        XCTAssertEqual(shown.shared(.contents), file)
        XCTAssertNil(shown.shared(.names), "the right was taken back while the file was on screen")
        XCTAssertNil(shown.shared(.none))
        for phase in [FilePreview.Phase.asking, .fetching(received: 1, size: 2), .waitsForTap(remaining: 2), .card(.noViewer)] {
            XCTAssertNil(FilePreview(file: file.description, phase: phase).shared(.contents))
        }
    }

    // MARK: From a tap to a preview

    private func open(_ files: ScriptedFiles, allowed: Int = 0) async throws -> [FilePreview.Phase] {
        let shown = Shown()
        await FileOpening.open(try picture(), rights: .contents, service: files, allowed: allowed) { await shown.add($0) }
        return await shown.phases
    }

    func testAFileIsAskedForFetchedAndShown() async throws {
        let file = try fetchedPicture()
        let files = ScriptedFiles([.success(try stat("stat"))], [.fetched(file)])
        let phases = try await open(files)
        XCTAssertEqual(phases, [.asking, .fetching(received: 0, size: 73), .shown(file)])
    }

    func testAnExpensiveFetchWaitsAndTheYesIsPassedOn() async throws {
        let files = ScriptedFiles([.success(try stat("stat")), .success(try stat("stat"))], [.waitsForTap(remaining: 73), .failed(.busy)])
        let first = try await open(files)
        XCTAssertEqual(first.last, .waitsForTap(remaining: 73))
        _ = try await open(files, allowed: 73)
        let allowed = await files.fetched.map(\.allowed)
        XCTAssertEqual(allowed, [0, 73])
    }

    func testRefusalsAreCards() async throws {
        let named: [(String, FileFailure)] = [("stat-withheld", .withheld), ("stat-withheld-unnamed", .withheld), ("stat-omitted", .protected)]
        for (id, failure) in named {
            let phases = try await open(ScriptedFiles([.success(try stat(id))]))
            XCTAssertEqual(phases, [.asking, .card(.noBytes(failure))], id)
        }
        let away = try await open(ScriptedFiles([.failure(.unavailable)]))
        XCTAssertEqual(away.last, .card(.noBytes(.unavailable)))
    }

    func testAKindWithoutAViewerIsACardAndIsNotFetched() async throws {
        var webm = try stat("stat")
        webm.file?.mediaType = "video/webm"
        let files = ScriptedFiles([.success(webm)])
        let phases = try await open(files)
        XCTAssertEqual(phases.last, .card(.noViewer))
        let fetched = await files.fetched.count
        XCTAssertEqual(fetched, 0)
    }

    func testAFileThatChangedIsShownAsItIsNow() async throws {
        let file = try fetchedPicture()
        let files = ScriptedFiles([.success(try stat("stat")), .success(try stat("stat-changed"))], [.failed(.missing), .fetched(file)])
        let phases = try await open(files)
        XCTAssertEqual(phases.last, .shown(file))
        let hashes = await files.fetched.map(\.hash)
        XCTAssertEqual(hashes, [try stat("stat").contentHash, try stat("stat-changed").contentHash])

        // Refused although nothing changed, and one that changes each time: neither goes on forever.
        let same = ScriptedFiles([.success(try stat("stat")), .success(try stat("stat"))], [.failed(.missing)])
        let sameLast = try await open(same).last
        XCTAssertEqual(sameLast, .card(.noBytes(.missing)))
        let restless = ScriptedFiles([.success(try stat("stat")), .success(try stat("stat-changed"))], [.failed(.missing), .failed(.missing)])
        let restlessLast = try await open(restless).last
        XCTAssertEqual(restlessLast, .card(.noBytes(.missing)))
    }

    func testAClosedScreenIsToldNothingMore() async throws {
        let item = try picture()
        let files = ScriptedFiles([.success(try stat("stat"))], [.failed(.cancelled)])
        let shown = Shown()
        await Task {
            await FileOpening.open(item, rights: .contents, service: files) { preview in
                await shown.add(preview)
                withUnsafeCurrentTask { $0?.cancel() }
            }
        }.value
        let phases = await shown.phases
        XCTAssertEqual(phases, [.asking])
    }

    /// The question a screen that shows the picture has asked.
    private func question(_ change: (inout FileQuestion) -> Void = { _ in }) throws -> FileQuestion {
        let snapshot = try snapshot()
        var question = FileQuestion(item: try picture(), rights: .contents, authority: snapshot.session?.context)
        change(&question)
        return question
    }

    func testAPreviewIsTakenAwayUntilTheDaemonHasAnsweredAgain() throws {
        let file = try fetchedPicture()
        let shown = FilePreview(file: file.description, phase: .shown(file))
        let asked = try question()
        let changes: [(String, (inout FileQuestion) -> Void)] = [
            ("the file is listed otherwise", { $0.item?.size += 1 }),
            ("nothing lists it", { $0.item = nil }),
            ("the owner changed what this phone may have", { $0.authority?.policyRevision = "another-revision" }),
            ("another boot of the daemon answers", { $0.authority?.instanceId = "another-boot" }),
            ("no session", { $0.authority = nil }),
            ("names only", { $0.rights = .names }),
            ("the app left the front", { $0.inFront = false }),
            ("asked again", { $0.attempt += 1 }),
        ]
        for (what, change) in changes {
            var stage = FileStage()
            let turn = stage.begin(asked)
            XCTAssertNil(stage.preview(for: asked), "nothing before an answer")
            XCTAssertTrue(stage.show(shown, turn: turn))
            XCTAssertEqual(stage.preview(for: asked)?.shared(.contents), file)
            let now = try question(change)
            // In the same pass in which the screen learns of it, before any work for it began.
            XCTAssertNil(stage.preview(for: now), what)
            _ = stage.begin(now)
            XCTAssertNil(stage.preview(for: now), what)
            // Changed back: the old answer is not the answer to this.
            let again = stage.begin(asked)
            XCTAssertNil(stage.preview(for: asked), what)
            XCTAssertFalse(stage.show(shown, turn: turn), "the first one's answer came late")
            XCTAssertNil(stage.preview(for: asked), what)
            XCTAssertTrue(stage.show(shown, turn: again))
            XCTAssertNotNil(stage.preview(for: asked), what)
        }
    }

    func testARefusalWhenTheAppComesBackLeavesNothingToShare() async throws {
        let file = try fetchedPicture()
        let asked = try question()
        var stage = FileStage()
        let before = stage.begin(asked)
        XCTAssertTrue(stage.show(FilePreview(file: file.description, phase: .shown(file)), turn: before))
        stage.turn(to: asked)
        XCTAssertNotNil(stage.preview(for: asked)?.shared(.contents), "the same question takes nothing away")
        stage.turn(to: try question { $0.inFront = false })
        let turn = stage.begin(asked)
        // Each step of the new answer, from the first: the preview is back in none of them.
        let phases = try await open(ScriptedFiles([.success(try stat("stat-withheld"))]))
        XCTAssertEqual(phases, [.asking, .card(.noBytes(.withheld))])
        for phase in phases {
            XCTAssertTrue(stage.show(FilePreview(file: file.description, phase: phase), turn: turn))
            XCTAssertEqual(stage.preview(for: asked)?.phase, phase)
            XCTAssertNil(stage.preview(for: asked)?.shared(.contents))
        }
    }

    func testEveryReasonHasItsOwnWordsAndOnlySomeOfferRetry() {
        let failures: [FileFailure] = [
            .withheld, .tooLarge, .protected, .gone, .missing, .unsupported, .unavailable, .busy, .damaged, .unreadable, .notStored,
            .revoked, .cancelled,
        ]
        let reasons = [FilePreview.Reason.noViewer] + failures.map(FilePreview.Reason.noBytes)
        XCTAssertEqual(Set(reasons.map(FileWords.reason)).count, reasons.count)
        XCTAssertFalse(FilePreview.Reason.noBytes(.withheld).offersRetry)
        XCTAssertFalse(FilePreview.Reason.noViewer.offersRetry)
        XCTAssertTrue(FilePreview.Reason.noBytes(.unavailable).offersRetry)
    }

    // MARK: The fixture phone

    func testTheFixturePhoneShowsThePictureItsPiecesMake() async throws {
        let shown = Shown()
        await FileOpening.open(try picture(), rights: .contents, service: try service()) { await shown.add($0) }
        guard case .shown(let file)? = await shown.phases.last else { return XCTFail("not shown") }
        XCTAssertEqual(try Data(contentsOf: file.url).count, 73)
        // What it does not have the bytes of is refused, as the fixture's daemon does.
        let video = try XCTUnwrap(snapshot().file(.artifact(artifactId: "synthetic-artifact-recording"), runId: "synthetic-run-waiting"))
        await FileOpening.open(video, rights: .contents, service: try service()) { await shown.add($0) }
        let last = await shown.phases.last
        XCTAssertEqual(last, .card(.noBytes(.protected)))
    }

    func testLaunchArgumentsPlayFiles() {
        XCTAssertNil(LaunchOptions(arguments: ["app"]).files)
        XCTAssertEqual(LaunchOptions(arguments: ["app", "-orrery-files", "on"]).files, .on)
        XCTAssertEqual(LaunchOptions(arguments: ["app", "-orrery-files", "names-only"]).files, .namesOnly)
    }
}
