//! Generated from packages/protocol/src/dashboard-files.ts by rust/schema-export. Do not edit.

use orrery_js::regexp::RegExp;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use std::sync::LazyLock;

pub const DASHBOARD_FILES_METHOD: &str = "dashboard.files";

/// The bytes of a file are at this path and the row's `file` after it.
pub const DASHBOARD_FILES_PATH: &str = "/dashboard/api/files/";

/// The longest file name a row carries.
pub const DASHBOARD_FILE_NAME_LENGTH: i64 = 255;

/// How a page may show a file. The daemon says it, because it alone checked the type: `image`,
/// `audio` and `video` are the types it serves to be displayed, and `text` is anything that is text,
/// HTML and SVG included, to be shown as written and never rendered.
pub const DASHBOARD_FILE_PREVIEWS: &[&str] = &["image", "audio", "video", "text"];

pub static DASHBOARD_FILE_REVISION: LazyLock<&RegExp> = LazyLock::new(|| orrery_js::regexp!(r"^[0-9a-f]{32}$", ""));

/// What a row's `file` may look like: opaque, and one part of a path as it is.
pub static DASHBOARD_FILE_TOKEN: LazyLock<&RegExp> =
    LazyLock::new(|| orrery_js::regexp!(r"^[A-Za-z0-9_-]{1,512}$", ""));

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardFile {
    /// Opaque: what to put after {@link DASHBOARD_FILES_PATH} to get the bytes. It grants nothing.
    /// Absent when they cannot be had here: the file is `omitted`, or it is on a hub's member.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// A file name without folders. Untrusted text.
    pub name: String,
    pub media_type: String,
    pub size: i64,
    /// Absent: the file is only downloaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<DashboardFilePreview>,
    /// Opaque: changes when the bytes this caller would be sent change, as when a value in a text
    /// becomes protected. Always beside `preview: "text"`, so a page knows when the text it shows is
    /// not the file's any more. Absent when the daemon did not read the file for this list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// The step attempt it came from, when the run's log lists it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<DashboardFileStep>,
    /// Which version of a deliverable. Absent for what an agent returned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    pub created_at: String,
    /// The bytes are text with the run's protected values replaced by `\[REDACTED]`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub redacted: bool,
    /// Why the file is not sent, as one sentence to show in its place. Never quotes a protected value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omitted: Option<String>,
}

impl DashboardFile {
    /// The fields without a default. The others have theirs.
    pub fn new(name: String, media_type: String, size: i64, created_at: String) -> Self {
        Self {
            file: None,
            name,
            media_type,
            size,
            preview: None,
            revision: None,
            step: None,
            version: None,
            created_at,
            redacted: false,
            omitted: None,
        }
    }
}

/// The newest files of a run first. `truncated`: there are more than fit, and no page of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardFileList {
    pub items: Vec<DashboardFile>,
    pub completeness: DashboardFileListCompleteness,
}

orrery_schema::string_enum! {
    /// Absent: the file is only downloaded.
    pub enum DashboardFilePreview {
        Image = "image",
        Audio = "audio",
        Video = "video",
        Text = "text",
    }
}

/// The step attempt it came from, when the run's log lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardFileStep {
    pub step_run_id: String,
    pub node_id: String,
}

orrery_schema::string_enum! {
    pub enum DashboardFileListCompleteness {
        Complete = "complete",
        Truncated = "truncated",
    }
}

/// `DashboardFileSchema`
pub static DASHBOARD_FILE_SCHEMA: Schema = Schema::at(&super::GRAPH, 875);
/// `DashboardFileListSchema`
pub static DASHBOARD_FILE_LIST_SCHEMA: Schema = Schema::at(&super::GRAPH, 878);
orrery_schema::parsed!(DashboardFile, DASHBOARD_FILE_SCHEMA);
orrery_schema::parsed!(DashboardFileList, DASHBOARD_FILE_LIST_SCHEMA);
