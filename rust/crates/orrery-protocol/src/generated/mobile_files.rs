//! Generated from packages/protocol/src/mobile-files.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::mobile::{MobileContext, MobileFileRef, MobileFileRefArtifact, MobileFileRefMedia};

pub const MOBILE_FILE_STAT_METHOD: &str = "mobile.fileStat";

pub const MOBILE_FILE_PIECE_METHOD: &str = "mobile.filePiece";

/// The device's file methods: kept apart from `MOBILE_METHODS`, which every mobile daemon has.
pub const MOBILE_FILE_METHODS: &[&str] = &["mobile.fileStat", "mobile.filePiece"];

/// Listed when the daemon names files to phones: `mobile.fileStat`, and `files` in run and attention items.
pub const MOBILE_FILES_CAPABILITY: &str = "files";

/// Listed as well when the owner granted this enrollment artifact bodies: `mobile.filePiece`.
pub const MOBILE_FILE_BODIES_CAPABILITY: &str = "fileBodies";

/// The most bytes of a file in one `mobile.filePiece`, before base64.
pub const MOBILE_FILE_PIECE_BYTES: i64 = 262_144;

/// The largest `mobile.filePiece` result: a whole piece in base64, and room for what is around it.
pub const MOBILE_FILE_PIECE_REPLY_BYTES: i64 = 360_448;

/// The pieces one enrollment may ask for in a minute: a bucket of its own, so a download neither
/// spends the allowance the other reads have nor is stopped by it. A 25 MiB file is 100 pieces and
/// fits in one full bucket; after that, two pieces (512 KiB) come back every second.
pub const MOBILE_FILE_PIECES_PER_MINUTE: i64 = 120;

/// The media types whose bytes a phone may have. The daemon holds each to the file's first bytes, so
/// a file is never of one of these on its producer's word alone. Text is not one: `mobile.artifact`
/// sends it, bounded and with protected values replaced.
pub const MOBILE_FILE_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/avif",
    "audio/mpeg",
    "audio/mp4",
    "audio/wav",
    "audio/ogg",
    "audio/webm",
    "video/mp4",
    "video/webm",
    "video/ogg",
    "application/ogg",
    "application/pdf",
];

/// What a phone may do with a file. `available`: ask for its bytes. `withheld`: it is there, and
/// this phone gets no bytes of it, for the owner's policy or for its type. The rest are the reasons
/// `files.stat` has (`FILE_OMITTED_REASONS`): nobody is sent these bytes. Fixed words, and never
/// with the daemon's sentence about why.
pub const MOBILE_FILE_STATES: &[&str] = &["available", "withheld", "tooLarge", "protected", "gone"];

/// A file as it would be sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileFileDescription {
    /// A file name without folders, with the run's protected values replaced. Untrusted text.
    pub name: String,
    /// Held to the file's first bytes for the types in {@link MOBILE_FILE_TYPES}.
    pub media_type: String,
    pub size: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RequestedRef {
    Artifact(MobileFileRefArtifact),
    Media(MobileFileRefMedia),
}

impl<'de> Deserialize<'de> for RequestedRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("artifact") => types::read(value).map(Self::Artifact),
            Some("media") => types::read(value).map(Self::Media),
            _ => Err(types::unknown_tag("RequestedRef", "kind", &value)),
        }
    }
}

impl RequestedRef {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Artifact(_) => "artifact",
            Self::Media(_) => "media",
        }
    }
}

impl From<MobileFileRefArtifact> for RequestedRef {
    fn from(value: MobileFileRefArtifact) -> Self {
        Self::Artifact(value)
    }
}

impl From<MobileFileRefMedia> for RequestedRef {
    fn from(value: MobileFileRefMedia) -> Self {
        Self::Media(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobileFileStatParams {
    pub r#ref: RequestedRef,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MobileFileStatResult {
    Available(MobileFileStatResultAvailable),
    Withheld(MobileFileStatResultWithheld),
    TooLargeProtectedGone(MobileFileStatResultTooLargeProtectedGone),
}

impl<'de> Deserialize<'de> for MobileFileStatResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("available") => types::read(value).map(Self::Available),
            Some("withheld") => types::read(value).map(Self::Withheld),
            Some("tooLarge") | Some("protected") | Some("gone") => types::read(value).map(Self::TooLargeProtectedGone),
            _ => Err(types::unknown_tag("MobileFileStatResult", "state", &value)),
        }
    }
}

impl MobileFileStatResult {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Available(_) => "available",
            Self::Withheld(_) => "withheld",
            Self::TooLargeProtectedGone(inner) => inner.state.as_str(),
        }
    }

    pub fn context(&self) -> &MobileContext {
        match self {
            Self::Available(inner) => &inner.context,
            Self::Withheld(inner) => &inner.context,
            Self::TooLargeProtectedGone(inner) => &inner.context,
        }
    }

    pub fn as_of(&self) -> &str {
        match self {
            Self::Available(inner) => &inner.as_of,
            Self::Withheld(inner) => &inner.as_of,
            Self::TooLargeProtectedGone(inner) => &inner.as_of,
        }
    }

    pub fn r#ref(&self) -> &MobileFileRef {
        match self {
            Self::Available(inner) => &inner.r#ref,
            Self::Withheld(inner) => &inner.r#ref,
            Self::TooLargeProtectedGone(inner) => &inner.r#ref,
        }
    }
}

impl From<MobileFileStatResultAvailable> for MobileFileStatResult {
    fn from(value: MobileFileStatResultAvailable) -> Self {
        Self::Available(value)
    }
}

impl From<MobileFileStatResultWithheld> for MobileFileStatResult {
    fn from(value: MobileFileStatResultWithheld) -> Self {
        Self::Withheld(value)
    }
}

impl From<MobileFileStatResultTooLargeProtectedGone> for MobileFileStatResult {
    fn from(value: MobileFileStatResultTooLargeProtectedGone) -> Self {
        Self::TooLargeProtectedGone(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileFilePieceParams {
    pub r#ref: RequestedRef,
    /// The version `mobile.fileStat` described.
    pub content_hash: String,
    /// The first byte wanted. Past the end is refused; exactly the end answers an empty piece.
    pub offset: i64,
    pub length: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileFilePieceResult {
    pub context: MobileContext,
    pub content_hash: String,
    pub offset: i64,
    /// The piece in base64. Shorter than asked only when the file ends.
    pub data: String,
    /// The whole file's size.
    pub size: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileFileStatResultAvailable {
    pub context: MobileContext,
    pub as_of: String,
    pub r#ref: MobileFileRef,
    pub file: MobileFileDescription,
    /// SHA-256 of the whole file, 64 lower-case hex digits. Check it before anything is shown.
    pub content_hash: String,
}

impl Serialize for MobileFileStatResultAvailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("ref", &self.r#ref)?;
        map.serialize_entry("state", "available")?;
        map.serialize_entry("file", &self.file)?;
        map.serialize_entry("contentHash", &self.content_hash)?;
        map.end()
    }
}

impl MobileFileStatResultAvailable {
    pub const STATE: &'static str = "available";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileFileStatResultWithheld {
    pub context: MobileContext,
    pub as_of: String,
    pub r#ref: MobileFileRef,
    pub file: Option<MobileFileDescription>,
}

impl Serialize for MobileFileStatResultWithheld {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("context", &self.context)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.serialize_entry("ref", &self.r#ref)?;
        map.serialize_entry("state", "withheld")?;
        if let Some(value) = &self.file {
            map.serialize_entry("file", value)?;
        }
        map.end()
    }
}

impl MobileFileStatResultWithheld {
    pub const STATE: &'static str = "withheld";
}

impl MobileFileStatResultWithheld {
    /// The fields without a default. The others have theirs.
    pub fn new(context: MobileContext, as_of: String, r#ref: MobileFileRef) -> Self {
        Self {
            context,
            as_of,
            r#ref,
            file: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileFileStatResultTooLargeProtectedGone {
    pub context: MobileContext,
    pub as_of: String,
    pub r#ref: MobileFileRef,
    pub state: MobileFileStatResultTooLargeProtectedGoneState,
}

orrery_schema::string_enum! {
    pub enum MobileFileStatResultTooLargeProtectedGoneState {
        TooLarge = "tooLarge",
        Protected = "protected",
        Gone = "gone",
    }
}

/// `count`
pub static COUNT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2300);
/// `instant`
pub static INSTANT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2301);
/// `MobileFileDescriptionSchema`
pub static MOBILE_FILE_DESCRIPTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2302);
/// `requestedRef`
pub static REQUESTED_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 2305);
/// `MobileFileStatParamsSchema`
pub static MOBILE_FILE_STAT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2306);
/// `MobileFileStatResultSchema`
pub static MOBILE_FILE_STAT_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2312);
/// `MobileFilePieceParamsSchema`
pub static MOBILE_FILE_PIECE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2314);
/// `MobileFilePieceResultSchema`
pub static MOBILE_FILE_PIECE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2316);
orrery_schema::parsed!(MobileFileDescription, MOBILE_FILE_DESCRIPTION_SCHEMA);
orrery_schema::parsed!(RequestedRef, REQUESTED_REF_SCHEMA);
orrery_schema::parsed!(MobileFileStatParams, MOBILE_FILE_STAT_PARAMS_SCHEMA);
orrery_schema::parsed!(MobileFileStatResult, MOBILE_FILE_STAT_RESULT_SCHEMA);
orrery_schema::parsed!(MobileFilePieceParams, MOBILE_FILE_PIECE_PARAMS_SCHEMA);
orrery_schema::parsed!(MobileFilePieceResult, MOBILE_FILE_PIECE_RESULT_SCHEMA);
