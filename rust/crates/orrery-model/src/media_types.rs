//! Which media types are text, and the media type of a file that is not (#226, #2535).
//!
//! One rule for every reader of an artifact: the engine when it collects one, the daemon when it
//! is asked for one, and a client that shows one.
//!
//! From packages/core/src/model/media-types.ts.

/// Media types that are text without saying `text/`.
const TEXT_MEDIA_TYPES: &[&str] = &[
    "application/json",
    "application/xml",
    "application/yaml",
    "application/x-yaml",
    "application/toml",
    "application/javascript",
    "application/typescript",
    "application/x-ndjson",
    "application/jsonl",
    "application/x-jsonlines",
    "application/markdown",
    "application/x-tex",
    "application/x-latex",
    "application/sql",
    "application/x-sh",
    "application/x-patch",
];

/// Whether a body of this media type is text a client can render. Generous with the
/// structured suffixes (`+json`, `+xml`, `+yaml`): a media type nobody registered is still
/// text when it says so.
pub fn is_text_media_type(media_type: &str) -> bool {
    let named = media_type.split(';').next().unwrap_or("");
    let named = orrery_js::string::trim(named).to_lowercase();
    named.starts_with("text/")
        || ["+json", "+xml", "+yaml"].iter().any(|suffix| named.ends_with(suffix))
        || TEXT_MEDIA_TYPES.contains(&&*named)
}

/// Whether a body of this media type is bytes that must not be decoded as text. A value with no
/// `/` in it (`markdown`, or nothing) is no media type and says nothing about the body, so it is
/// not binary: a workflow that wrote one has always had its deliverable read as text.
pub fn is_binary_media_type(media_type: &str) -> bool {
    media_type.contains('/') && !is_text_media_type(media_type)
}

/// Common image, audio, video, PDF and archive files, by extension.
const BINARY_EXTENSIONS: &[(&str, &str)] = &[
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("avif", "image/avif"),
    ("heic", "image/heic"),
    ("bmp", "image/bmp"),
    ("tif", "image/tiff"),
    ("tiff", "image/tiff"),
    ("ico", "image/vnd.microsoft.icon"),
    ("mp3", "audio/mpeg"),
    ("m4a", "audio/mp4"),
    ("aac", "audio/aac"),
    ("wav", "audio/wav"),
    ("flac", "audio/flac"),
    ("ogg", "audio/ogg"),
    ("opus", "audio/ogg"),
    ("mp4", "video/mp4"),
    ("m4v", "video/mp4"),
    ("mov", "video/quicktime"),
    ("webm", "video/webm"),
    ("mkv", "video/matroska"),
    ("avi", "video/x-msvideo"),
    ("pdf", "application/pdf"),
    ("zip", "application/zip"),
    ("gz", "application/gzip"),
    ("tgz", "application/gzip"),
    ("tar", "application/x-tar"),
    ("bz2", "application/x-bzip2"),
    ("xz", "application/x-xz"),
    ("zst", "application/zstd"),
    ("7z", "application/x-7z-compressed"),
];

/// The media type of a binary file by its name's extension, or `None` for any other name. It
/// is what the name says, not a look at the bytes. Two extensions are left out on purpose: `.svg`
/// is text, and `.ts` is TypeScript far more often than an MPEG transport stream.
pub fn binary_media_type_of_path(path: &str) -> Option<&'static str> {
    let (name, extension) = path.rsplit_once('.')?;
    if name.is_empty() || name.ends_with(['/', '\\']) {
        return None;
    }
    let known = BINARY_EXTENSIONS
        .iter()
        .find(|(known, _)| extension.eq_ignore_ascii_case(known))?;
    Some(known.1)
}

/// From packages/core/test/media-types-2535.test.ts.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_is_every_media_type_that_is_not_text() {
        for binary in [
            "image/png",
            "application/pdf",
            "Audio/MPEG",
            "application/octet-stream",
            "video/mp4; codecs=av1",
        ] {
            assert!(is_binary_media_type(binary), "{binary}");
        }
        for text in [
            "text/markdown",
            "application/jsonl",
            "application/x-tex",
            "application/json",
            "image/svg+xml",
            "application/yaml; charset=utf-8",
        ] {
            assert!(!is_binary_media_type(text), "{text}");
        }
    }

    #[test]
    fn a_value_that_is_no_media_type_has_always_been_read_as_text() {
        for none in ["", "markdown", "json", "png"] {
            assert!(!is_binary_media_type(none), "{none}");
        }
    }

    #[test]
    fn a_binary_files_name_gives_its_media_type() {
        for (path, media_type) in [
            ("/w/out/chart.png", "image/png"),
            ("C:\\w\\Photo.JPEG", "image/jpeg"),
            ("report.pdf", "application/pdf"),
            ("voice.mp3", "audio/mpeg"),
            ("screen.webm", "video/webm"),
            ("bundle.tar.gz", "application/gzip"),
        ] {
            assert_eq!(binary_media_type_of_path(path), Some(media_type), "{path}");
            assert!(!is_text_media_type(media_type), "{media_type}");
        }
    }

    #[test]
    fn any_other_name_says_nothing() {
        for path in [
            "report.md",
            "data.json",
            "drawing.svg",
            "module.ts",
            "README",
            "/w/.png",
            "C:\\w\\.png",
            "/w/a.png/notes",
            "png",
            ".png",
            "a.png ",
            "",
        ] {
            assert_eq!(binary_media_type_of_path(path), None, "{path}");
        }
    }

    /// The table is the lookup's: an extension in capitals, or twice, would never be found.
    #[test]
    fn every_extension_is_there_once_in_lower_case_and_not_text() {
        for (index, (extension, media_type)) in BINARY_EXTENSIONS.iter().enumerate() {
            assert_eq!(*extension, extension.to_lowercase());
            assert!(is_binary_media_type(media_type), "{media_type}");
            let mut after = BINARY_EXTENSIONS[index + 1..].iter();
            assert!(after.all(|(other, _)| other != extension), "{extension}");
        }
    }
}
