//! Generated from packages/protocol/src/files.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

pub const FILES_STAT_METHOD: &str = "files.stat";

pub const FILES_READ_METHOD: &str = "files.read";

pub const FILE_METHODS: &[&str] = &["files.stat", "files.read"];

/// The most bytes one `files.read` answers, before base64.
pub const FILE_PIECE_MAX_BYTES: i64 = 1_048_576;

/// The largest file a daemon serves. A bigger one is `omitted` (`tooLarge`).
pub const FILE_MAX_BYTES: i64 = 268_435_456;

/// The media type of bytes that are not what their name or producer says they are.
pub const OPAQUE_MEDIA_TYPE: &str = "application/octet-stream";

/// Why a file is not sent. `tooLarge`: past `FILE_MAX_BYTES`. `protected`: it holds a value the
/// run protects and cannot be sent with it taken out. `gone`: the record is there and its bytes
/// are not. A later minor may add one: show `detail`.
pub const FILE_OMITTED_REASONS: &[&str] = &["tooLarge", "protected", "gone"];

/// A version of an artifact. Its id already names one version, so its bytes never change.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactFileRef {
    pub artifact_id: String,
}

impl Serialize for ArtifactFileRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "artifact")?;
        map.serialize_entry("artifactId", &self.artifact_id)?;
        map.end()
    }
}

impl ArtifactFileRef {
    pub const KIND: &'static str = "artifact";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOmitted {
    pub reason: FileOmittedReason,
    /// One sentence to show where the file would have been. Never quotes a protected value.
    pub detail: String,
}

/// A file as this caller may have it: size and hash are of the bytes `files.read` sends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileView {
    pub r#ref: ArtifactFileRef,
    /// What to call it: a file name without folders. Untrusted text.
    pub name: String,
    /// Checked against the first bytes for the types a client shows; else `OPAQUE_MEDIA_TYPE`.
    pub media_type: String,
    pub size: i64,
    pub content_hash: String,
    /// The bytes are text with the run's protected values replaced by `\[REDACTED]`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub redacted: bool,
}

impl FileView {
    /// The fields without a default. The others have theirs.
    pub fn new(r#ref: ArtifactFileRef, name: String, media_type: String, size: i64, content_hash: String) -> Self {
        Self {
            r#ref,
            name,
            media_type,
            size,
            content_hash,
            redacted: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesStatParams {
    pub r#ref: ArtifactFileRef,
}

/// Exactly one of `file` and `omitted`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesStatResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<FileView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omitted: Option<FileOmitted>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilesReadParams {
    pub r#ref: ArtifactFileRef,
    /// The version `files.stat` described. Any other one is refused as `FILE_CHANGED`.
    pub content_hash: String,
    /// The first byte wanted. Past the end is refused; exactly the end answers an empty piece.
    pub offset: i64,
    pub length: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilesReadResult {
    pub content_hash: String,
    pub offset: i64,
    /// The piece, base64. Shorter than asked only when the file ends.
    pub data: String,
    /// The whole file's size, so the last piece is known without a flag.
    pub size: i64,
}

/// What a file is. Strict: a kind this build does not know is refused, not read as another.
pub type FileRef = ArtifactFileRef;

/// SHA-256 as 64 lower-case hex digits, as `ArtifactView.contentHash`.
pub type FileContentHash = String;

orrery_schema::string_enum! {
    pub enum FileOmittedReason {
        TooLarge = "tooLarge",
        Protected = "protected",
        Gone = "gone",
    }
}

/// `ArtifactFileRefSchema`
pub static ARTIFACT_FILE_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 1687);
/// `FileRefSchema`
pub static FILE_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 1688);
/// `FileContentHashSchema`
pub static FILE_CONTENT_HASH_SCHEMA: Schema = Schema::at(&super::GRAPH, 1689);
/// `FileOmittedSchema`
pub static FILE_OMITTED_SCHEMA: Schema = Schema::at(&super::GRAPH, 1691);
/// `FileViewSchema`
pub static FILE_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1692);
/// `FilesStatParamsSchema`
pub static FILES_STAT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1693);
/// `FilesStatResultSchema`
pub static FILES_STAT_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1696);
/// `FilesReadParamsSchema`
pub static FILES_READ_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1698);
/// `FilesReadResultSchema`
pub static FILES_READ_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1700);
orrery_schema::parsed!(ArtifactFileRef, ARTIFACT_FILE_REF_SCHEMA);
orrery_schema::parsed!(FileOmitted, FILE_OMITTED_SCHEMA);
orrery_schema::parsed!(FileView, FILE_VIEW_SCHEMA);
orrery_schema::parsed!(FilesStatParams, FILES_STAT_PARAMS_SCHEMA);
orrery_schema::parsed!(FilesStatResult, FILES_STAT_RESULT_SCHEMA);
orrery_schema::parsed!(FilesReadParams, FILES_READ_PARAMS_SCHEMA);
orrery_schema::parsed!(FilesReadResult, FILES_READ_RESULT_SCHEMA);
