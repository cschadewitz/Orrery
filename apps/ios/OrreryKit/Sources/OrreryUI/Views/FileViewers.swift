// The system's own viewers for a file that is on this phone and was checked against its hash: Quick
// Look for pictures, AVKit for sound and video, PDFKit for documents, and the share sheet. Each is
// given a local file and nothing else: no address, no credential, and nothing in a file is followed
// (a link in a document opens nothing, a video that points elsewhere loads nothing).

#if canImport(SwiftUI)
import OrreryTransport
import OrreryVault
import SwiftUI
#if os(iOS)
import AVKit
import PDFKit
import QuickLook
import UIKit
#endif

/// The viewer for a file's checked type, named for VoiceOver with the file's name and kind.
struct FileViewerView: View {
    let file: FetchedFile

    var body: some View {
        named.accessibilityLabel(FileModel.previewLabel(file.description))
            .accessibilityIdentifier("file-preview")
    }

    /// A picture is one element. Sound, video and documents keep their controls and text inside.
    @ViewBuilder
    private var named: some View {
        if file.type.viewer == .image {
            viewer.accessibilityElement(children: .ignore).accessibilityAddTraits(.isImage)
        } else {
            viewer.accessibilityElement(children: .contain)
        }
    }

    @ViewBuilder
    private var viewer: some View {
        #if os(iOS)
        switch file.type.viewer {
        case .image: PicturePreview(file: file).id(file.url)
        case .audio, .video: PlayerPreview(url: file.url).id(file.url)
        case .pdf: DocumentPreview(url: file.url).id(file.url)
        }
        #else
        // The package builds on a Mac for its tests; the app is for iPhone only.
        Text("Previews are shown on the phone.")
        #endif
    }
}

#if os(iOS)
/// Quick Look, with the file's own name for its title rather than the hash it is stored under.
struct PicturePreview: UIViewControllerRepresentable {
    let file: FetchedFile

    func makeUIViewController(context: Context) -> QLPreviewController {
        let controller = QLPreviewController()
        controller.dataSource = context.coordinator
        return controller
    }

    func updateUIViewController(_ controller: QLPreviewController, context: Context) {}

    func makeCoordinator() -> Source { Source(Item(file)) }

    final class Item: NSObject, QLPreviewItem {
        let previewItemURL: URL?
        let previewItemTitle: String?

        init(_ file: FetchedFile) {
            previewItemURL = file.url
            previewItemTitle = file.description.name
        }
    }

    final class Source: NSObject, QLPreviewControllerDataSource {
        private let item: Item

        init(_ item: Item) { self.item = item }

        func numberOfPreviewItems(in controller: QLPreviewController) -> Int { 1 }

        func previewController(_ controller: QLPreviewController, previewItemAt index: Int) -> any QLPreviewItem { item }
    }
}

/// AVKit's player. It starts when the person presses play, and ends with the screen.
struct PlayerPreview: View {
    let url: URL
    @State private var player: AVPlayer?

    var body: some View {
        VideoPlayer(player: player)
            .onAppear {
                // A movie file can name media kept elsewhere. Nothing but this file is read.
                let asset = AVURLAsset(
                    url: url, options: [AVURLAssetReferenceRestrictionsKey: AVAssetReferenceRestrictions.forbidAll.rawValue])
                player = AVPlayer(playerItem: AVPlayerItem(asset: asset))
            }
            .onDisappear {
                player?.pause()
                player = nil
            }
    }
}

/// PDFKit's view, or a sentence when the document cannot be read.
struct DocumentPreview: View {
    let url: URL
    @State private var document: PDFDocument?
    @State private var unreadable = false

    var body: some View {
        Group {
            if let document {
                DocumentView(document: document)
            } else if unreadable {
                NoteText("This document cannot be shown here. Open it on your desktop.", strong: true)
            } else {
                ProgressView()
            }
        }
        .task {
            document = PDFDocument(url: url)
            unreadable = document == nil
        }
    }
}

private struct DocumentView: UIViewRepresentable {
    let document: PDFDocument

    func makeUIView(context: Context) -> PDFView {
        let view = PDFView()
        view.autoScales = true
        view.delegate = context.coordinator
        view.document = document
        return view
    }

    func updateUIView(_ view: PDFView, context: Context) {}

    func makeCoordinator() -> InertLinks { InertLinks() }

    /// Without this, PDFKit opens a tapped link in the browser.
    final class InertLinks: NSObject, PDFViewDelegate {
        func pdfViewWillClick(onLink sender: PDFView, with url: URL) {}
    }
}

/// The system's share sheet for one file, under the file's own name. Offered only on a screen that
/// shows the file, and so only where the owner lets this phone have it.
struct ShareSheet: UIViewControllerRepresentable {
    let file: FetchedFile

    func makeUIViewController(context: Context) -> UIActivityViewController {
        let provider = NSItemProvider(contentsOf: file.url) ?? NSItemProvider()
        provider.suggestedName = FileModel.shareName(file.description)
        return UIActivityViewController(activityItemsConfiguration: UIActivityItemsConfiguration(itemProviders: [provider]))
    }

    func updateUIViewController(_ controller: UIActivityViewController, context: Context) {}
}
#endif
#endif
