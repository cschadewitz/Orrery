//! Generated from packages/protocol/src/files.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

pub const FILES_STAT_METHOD: &str = "files.stat";

pub const FILES_READ_METHOD: &str = "files.read";

pub const FILE_METHODS: &[&str] = &["files.stat", "files.read"];

/// The most bytes one `files.read` answers, before base64.
pub const FILE_PIECE_MAX_BYTES: i64 = 1_048_576;

/// The largest file a daemon serves. A bigger one is `omitted` (`tooLarge`).
pub const FILE_MAX_BYTES: i64 = 268_435_456;

/// The optional `files.*` parameters of this build, as `hello.fileFields` names them (2.199, #2545).
/// The params are strict, so a caller sends one only to a daemon that lists it. `knownHash`: of
/// `files.stat`.
pub const FILE_FIELDS: &[&str] = &["knownHash"];

/// The media type of bytes that are not what their name or producer says they are.
pub const OPAQUE_MEDIA_TYPE: &str = "application/octet-stream";

/// The longest path a workspace file ref may carry, in characters.
pub const WORKSPACE_PATH_MAX: i64 = 4_096;

/// Why a file is not sent. `tooLarge`: past `FILE_MAX_BYTES`. `protected`: it holds a value the
/// run protects and cannot be sent with it taken out. `gone`: the record is there and its bytes
/// are not; of a workspace file, the whole workspace is not there any more. A later minor may add
/// one: show `detail`.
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

/// A picture or recording an agent returned from a tool or in a message (#2536): the `id` that an
/// `agent.update` of the run gives it in `media`. Its bytes never change.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaFileRef {
    pub run_id: String,
    pub media_id: String,
}

impl Serialize for MediaFileRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "media")?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("mediaId", &self.media_id)?;
        map.end()
    }
}

impl MediaFileRef {
    pub const KIND: &'static str = "media";
}

/// A file in a run's workspace (#2539), as it is now: the bytes may change between two calls, and
/// `contentHash` names the version. `path` is relative to the workspace, or absolute and inside it.
/// `stepRunId` asks for the folder of one step, for a step that worked in a folder of its own.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileRef {
    pub run_id: String,
    pub step_run_id: Option<String>,
    pub path: String,
}

impl Serialize for WorkspaceFileRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "workspace")?;
        map.serialize_entry("runId", &self.run_id)?;
        if let Some(value) = &self.step_run_id {
            map.serialize_entry("stepRunId", value)?;
        }
        map.serialize_entry("path", &self.path)?;
        map.end()
    }
}

impl WorkspaceFileRef {
    pub const KIND: &'static str = "workspace";
}

impl WorkspaceFileRef {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, path: String) -> Self {
        Self {
            run_id,
            step_run_id: None,
            path,
        }
    }
}

/// What a file is. Strict: a kind this build does not know is refused, not read as another.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum FileRef {
    Artifact(ArtifactFileRef),
    Media(MediaFileRef),
    Workspace(WorkspaceFileRef),
}

impl<'de> Deserialize<'de> for FileRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("artifact") => types::read(value).map(Self::Artifact),
            Some("media") => types::read(value).map(Self::Media),
            Some("workspace") => types::read(value).map(Self::Workspace),
            _ => Err(types::unknown_tag("FileRef", "kind", &value)),
        }
    }
}

impl FileRef {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Artifact(_) => "artifact",
            Self::Media(_) => "media",
            Self::Workspace(_) => "workspace",
        }
    }
}

impl From<ArtifactFileRef> for FileRef {
    fn from(value: ArtifactFileRef) -> Self {
        Self::Artifact(value)
    }
}

impl From<MediaFileRef> for FileRef {
    fn from(value: MediaFileRef) -> Self {
        Self::Media(value)
    }
}

impl From<WorkspaceFileRef> for FileRef {
    fn from(value: WorkspaceFileRef) -> Self {
        Self::Workspace(value)
    }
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
    pub r#ref: FileRef,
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
    pub fn new(r#ref: FileRef, name: String, media_type: String, size: i64, content_hash: String) -> Self {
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
#[serde(rename_all = "camelCase")]
pub struct FilesStatParams {
    pub r#ref: FileRef,
    /// The version the caller has (2.199, #2545). While the daemon would send that very one, the answer
    /// is `unchanged` and not `file`. Only for a daemon whose `hello.fileFields` lists `knownHash`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub known_hash: Option<String>,
}

impl FilesStatParams {
    /// The fields without a default. The others have theirs.
    pub fn new(r#ref: FileRef) -> Self {
        Self {
            r#ref,
            known_hash: None,
        }
    }
}

/// Exactly one of `file`, `omitted` and `unchanged`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilesStatResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<FileView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omitted: Option<FileOmitted>,
    /// The file is still the version of `knownHash`, which `contentHash` repeats (2.199).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unchanged: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilesReadParams {
    pub r#ref: FileRef,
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
pub static ARTIFACT_FILE_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 1817);
/// `MediaFileRefSchema`
pub static MEDIA_FILE_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 1819);
/// `WorkspaceFileRefSchema`
pub static WORKSPACE_FILE_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 1822);
/// `FileRefSchema`
pub static FILE_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 1823);
/// `FileContentHashSchema`
pub static FILE_CONTENT_HASH_SCHEMA: Schema = Schema::at(&super::GRAPH, 1824);
/// `FileOmittedSchema`
pub static FILE_OMITTED_SCHEMA: Schema = Schema::at(&super::GRAPH, 1826);
/// `FileViewSchema`
pub static FILE_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1827);
/// `FilesStatParamsSchema`
pub static FILES_STAT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1829);
/// `FilesStatResultSchema`
pub static FILES_STAT_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1832);
/// `FilesReadParamsSchema`
pub static FILES_READ_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1834);
/// `FilesReadResultSchema`
pub static FILES_READ_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1836);
orrery_schema::parsed!(ArtifactFileRef, ARTIFACT_FILE_REF_SCHEMA);
orrery_schema::parsed!(MediaFileRef, MEDIA_FILE_REF_SCHEMA);
orrery_schema::parsed!(WorkspaceFileRef, WORKSPACE_FILE_REF_SCHEMA);
orrery_schema::parsed!(FileRef, FILE_REF_SCHEMA);
orrery_schema::parsed!(FileOmitted, FILE_OMITTED_SCHEMA);
orrery_schema::parsed!(FileView, FILE_VIEW_SCHEMA);
orrery_schema::parsed!(FilesStatParams, FILES_STAT_PARAMS_SCHEMA);
orrery_schema::parsed!(FilesStatResult, FILES_STAT_RESULT_SCHEMA);
orrery_schema::parsed!(FilesReadParams, FILES_READ_PARAMS_SCHEMA);
orrery_schema::parsed!(FilesReadResult, FILES_READ_RESULT_SCHEMA);
