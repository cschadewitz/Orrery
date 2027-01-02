//! Generated from packages/protocol/src/file-list.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use super::files::FileRef;

pub const FILES_LIST_METHOD: &str = "files.list";

/// How many entries a page has when none is asked for, and at most.
pub const FILES_LIST_DEFAULT_LIMIT: i64 = 100;

pub const FILES_LIST_MAX_LIMIT: i64 = 200;

/// How a file came to be on the list. `artifact`: a step delivered it. `media`: an agent returned it.
/// `written`: a file tool of the run wrote it. `changed`: git says it is changed or untracked, and
/// nothing says which step did it.
pub const FILE_SOURCES: &[&str] = &["artifact", "media", "written", "changed"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub r#ref: FileRef,
    /// What to call it: a file name without folders. Untrusted text.
    pub name: String,
    /// The folder it is in, relative to the one the run or step worked in, `/` between names. Untrusted text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// By the name, or as its producer said. `files.stat` answers the one checked against the bytes.
    pub media_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    /// The step that made it, where a record says so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    pub source: FileEntrySource,
    /// When it was recorded, or for a file in a folder when it last changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

impl FileEntry {
    /// The fields without a default. The others have theirs.
    pub fn new(r#ref: FileRef, name: String, media_type: String, source: FileEntrySource) -> Self {
        Self {
            r#ref,
            name,
            dir: None,
            media_type,
            size: None,
            step_run_id: None,
            source,
            at: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilesListParams {
    pub run_id: String,
    /// Only the files of this step, and of the folder it worked in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    /// `nextCursor` of the page before, for the same run and step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

impl FilesListParams {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String) -> Self {
        Self {
            run_id,
            step_run_id: None,
            cursor: None,
            limit: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilesListResult {
    /// One entry for each file. A page may hold fewer than asked for, or none, and not be the last.
    pub entries: Vec<FileEntry>,
    /// Absent on the last page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// Why files may be missing from the list, in sentences to show. Never names a file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incomplete: Option<String>,
    /// Files in the folder are left out, because this caller may not read them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub withheld: bool,
}

impl FilesListResult {
    /// The fields without a default. The others have theirs.
    pub fn new(entries: Vec<FileEntry>) -> Self {
        Self {
            entries,
            next_cursor: None,
            incomplete: None,
            withheld: false,
        }
    }
}

orrery_schema::string_enum! {
    pub enum FileEntrySource {
        Artifact = "artifact",
        Media = "media",
        Written = "written",
        Changed = "changed",
    }
}

/// `FileEntrySchema`
pub static FILE_ENTRY_SCHEMA: Schema = Schema::at(&super::GRAPH, 1859);
/// `FilesListParamsSchema`
pub static FILES_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1862);
/// `FilesListResultSchema`
pub static FILES_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1864);
orrery_schema::parsed!(FileEntry, FILE_ENTRY_SCHEMA);
orrery_schema::parsed!(FilesListParams, FILES_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(FilesListResult, FILES_LIST_RESULT_SCHEMA);
