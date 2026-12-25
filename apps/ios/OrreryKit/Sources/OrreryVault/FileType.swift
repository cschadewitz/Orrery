// The media types this phone has a system viewer for, and the name ending each one gets on disk.
// The type is the one the daemon checked (`mobile.fileStat`), never the ending of a file's name.
// The daemon sends more types than these (`MOBILE_FILE_TYPES`: Ogg and WebM too). The phone has no
// viewer for those, so it shows them as a card and asks for no bytes.

/// How the phone shows a file.
public enum FileViewer: Sendable, Hashable, CaseIterable {
    /// Quick Look.
    case image
    /// AVKit.
    case audio, video
    /// PDFKit.
    case pdf
}

public struct FileType: Sendable, Hashable {
    public let viewer: FileViewer
    /// The system viewers choose how to read a file by this ending.
    public let fileExtension: String

    private init(_ viewer: FileViewer, _ fileExtension: String) {
        self.viewer = viewer
        self.fileExtension = fileExtension
    }

    /// Nil for a type this phone only names.
    public init?(mediaType: String) {
        switch mediaType {
        case "image/png": self.init(.image, "png")
        case "image/jpeg": self.init(.image, "jpg")
        case "image/gif": self.init(.image, "gif")
        case "image/webp": self.init(.image, "webp")
        case "image/avif": self.init(.image, "avif")
        case "audio/mpeg": self.init(.audio, "mp3")
        case "audio/mp4": self.init(.audio, "m4a")
        case "audio/wav": self.init(.audio, "wav")
        case "video/mp4": self.init(.video, "mp4")
        case "application/pdf": self.init(.pdf, "pdf")
        default: return nil
        }
    }
}
