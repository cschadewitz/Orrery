//! packages/daemon/src/dashboard/files.ts
//!
//! The files of one run as the dashboard lists them (#2547, protocol 2.197): what `dashboard.files`
//! of `facade.rs` is made of, and the opaque token that stands for a file in the address its bytes
//! come from (`file_route.rs`).
//!
//! Like every other part of the facade, this decides nothing about who may see what. The run is
//! found by the caller's own `runs.get`, its deliverables by the caller's `artifacts.list`, and each
//! row is described by the caller's `files.stat`: the one read path of a file, with its redaction,
//! its omissions and its check of the media type. The media ids in a run's log are the one thing
//! read beside the guarded table, after `runs.get` answered this caller for that run.
//!
//! `files.stat` reads a file whole, because its size and type are those of the bytes as they are
//! sent. So a listing describes the newest files up to [`DESCRIBED_MAX_BYTES`] together, and
//! lists the rest as the store recorded them. A row like that may name a file whose address then
//! says that it is not sent, and it offers no text to show: nothing would tell the page when a value
//! in that text becomes protected.

use std::cmp::Reverse;
use std::collections::HashMap;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, OrreryError, Result, iso_from_ms, json};
use orrery_core::util::hash::sha256;
use orrery_js::{buffer, date, json as js, string};
use orrery_protocol::*;
use orrery_reads::read_projections::RowBudget;
use orrery_reads::run_media::RunMediaList;
use orrery_schema::Parse as _;

pub use crate::generated::DashboardFileRef;
use crate::generated::dashboard_files::{ArtifactsListed, DASHBOARD_FILE_REF_SCHEMA};

impl From<DashboardFileRef> for FileRef {
    fn from(reference: DashboardFileRef) -> Self {
        match reference {
            DashboardFileRef::Artifact(found) => FileRef::Artifact(found),
            DashboardFileRef::Media(found) => FileRef::Media(found),
        }
    }
}

/// The token of `reference`, or `None` for ids too long for an address. It is no secret.
pub fn file_token(reference: &DashboardFileRef) -> Option<String> {
    let token = buffer::to_base64url(js::stringify(reference).as_bytes());
    DASHBOARD_FILE_TOKEN.test(&token).then_some(token)
}

/// The file a token stands for, or `None` for one [`file_token`] does not make.
pub fn file_of_token(token: &str) -> Option<DashboardFileRef> {
    if !DASHBOARD_FILE_TOKEN.test(token) {
        return None;
    }
    let text = buffer::to_utf8(&buffer::from_base64(token));
    let reference: DashboardFileRef = DASHBOARD_FILE_REF_SCHEMA.read(&js::parse(&text).ok()?).ok()?;
    (file_token(&reference).as_deref() == Some(token)).then_some(reference)
}

/// How a browser shows a file of `media_type`. These are the types sent as what they are, to be
/// displayed: pictures, audio and video that browsers decode and that run no script. `files.stat`
/// answers one of these only when the file's first bytes match it. Everything else, SVG and HTML
/// included, is sent as a download.
fn displayed(media_type: &str) -> Option<DashboardFilePreview> {
    match media_type {
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/avif" => Some(DashboardFilePreview::Image),
        "audio/mpeg" | "audio/mp4" | "audio/ogg" | "audio/wav" | "audio/webm" => Some(DashboardFilePreview::Audio),
        "video/mp4" | "video/webm" | "video/ogg" => Some(DashboardFilePreview::Video),
        _ => None,
    }
}

pub fn is_displayed(media_type: &str) -> bool {
    displayed(media_type).is_some()
}

/// The largest picture a page shows on its own; it asks for one as soon as it is in view.
const PICTURE_PREVIEW_MAX_BYTES: i64 = 20 * 1024 * 1024;

fn preview_of(media_type: &str, size: i64) -> Option<DashboardFilePreview> {
    match displayed(media_type) {
        Some(DashboardFilePreview::Image) if size > PICTURE_PREVIEW_MAX_BYTES => None,
        Some(shown) => Some(shown),
        None => is_text_media_type(media_type).then_some(DashboardFilePreview::Text),
    }
}

/// The recorded sizes one listing describes with `files.stat`, together.
pub const DESCRIBED_MAX_BYTES: i64 = 64 * 1024 * 1024;

/// The most deliverables one listing looks among for the newest: `artifacts.list`'s largest page.
const ARTIFACTS_READ: i64 = 500;

struct Recorded {
    reference: DashboardFileRef,
    name: String,
    media_type: String,
    size: i64,
    version: Option<i64>,
    step_run_id: Option<String>,
    /// In milliseconds.
    created_at: i64,
}

/// `text` in at most `max` characters, never cut inside one.
fn cut(text: &str, max: usize) -> String {
    if string::len(text) <= max {
        return text.to_owned();
    }
    let mut kept = string::units(text);
    kept.truncate(max - 1);
    if kept.last().is_some_and(|last| (0xd800..0xdc00).contains(last)) {
        kept.pop();
    }
    format!("{}…", string::from_units(&kept))
}

/// Which version of its bytes a row speaks of, for the page to notice another one. It follows from the hash
/// alone, so it is no secret: whoever can guess the bytes can check the guess.
fn revision_of_bytes(content_hash: &str) -> String {
    let mut revision = sha256(&format!("dashboard-file {content_hash}"));
    revision.truncate(32);
    revision
}

/// What stands in a row for a file `files.stat` refuses because its bytes are not the recorded ones.
const NOT_AS_RECORDED: &str = "the stored contents of this file do not match its record";

/// What a listing asks: the caller's own reads, and the media of a run that the caller may see.
#[async_trait(?Send)]
pub trait RunFileReads {
    /// One of the caller's own reads: `artifacts.list` or `files.stat`.
    async fn read(&self, method: &'static str, params: Json) -> Result<Json>;
    async fn media(&self, run_id: &str, limit: usize) -> Result<RunMediaList>;
}

/// What no recorded file has.
fn not_recorded_so() -> OrreryError {
    OrreryError::new(ErrorCode::Internal, "Invalid time value")
}

/// The newest files of a run the caller was already found to see. `nodes`: which node each step
/// attempt of the run is of, from the caller's `runs.get`.
pub async fn run_files(
    run_id: &str,
    nodes: &HashMap<&str, &str>,
    reads: &dyn RunFileReads,
    budget: &mut RowBudget,
) -> Result<DashboardFileList> {
    let asked = json!({ "runId": run_id, "limit": ARTIFACTS_READ });
    let listed = ArtifactsListed::parse(&reads.read(ARTIFACTS_LIST_METHOD, asked).await?)?;
    let returned = reads.media(run_id, PROJECTION_MAX_PAGE_SIZE as usize).await?;
    let mut truncated = listed.total > listed.artifacts.len() as f64 || returned.more;
    let at = |text: &str| date::parse(text).ok_or_else(not_recorded_so);
    let mut recorded = Vec::with_capacity(listed.artifacts.len() + returned.media.len());
    for artifact in listed.artifacts {
        recorded.push(Recorded {
            reference: ArtifactFileRef {
                artifact_id: artifact.id,
            }
            .into(),
            name: artifact.name,
            media_type: artifact.media_type,
            size: artifact.size as i64,
            version: Some(artifact.version as i64),
            step_run_id: artifact.produced_by_step_run_id,
            created_at: at(&artifact.created_at)?,
        });
    }
    for media in returned.media {
        recorded.push(Recorded {
            reference: MediaFileRef {
                run_id: run_id.to_owned(),
                media_id: media.media_id,
            }
            .into(),
            name: media.name.to_owned(),
            media_type: media.media_type,
            size: media.size,
            version: None,
            step_run_id: Some(media.step_run_id),
            created_at: at(&media.at)?,
        });
    }
    recorded.sort_by_key(|file| Reverse(file.created_at));

    let mut items = Vec::new();
    let mut left = DESCRIBED_MAX_BYTES;
    for file in &recorded {
        if items.len() as i64 == PROJECTION_MAX_PAGE_SIZE {
            truncated = true;
            break;
        }
        // A file past the daemon's own limit is not read to say so.
        let describe = file.size <= left || file.size > FILE_MAX_BYTES;
        if file.size <= left {
            left -= file.size;
        }
        let described = match describe {
            true => describe_file(file, reads).await?,
            false => Described::AsRecorded,
        };
        let Some(row) = row_of(file, described, nodes) else {
            continue;
        };
        if !budget.take(&row) {
            truncated = true;
            break;
        }
        items.push(row);
    }
    let completeness = match truncated {
        true => DashboardFileListCompleteness::Truncated,
        false => DashboardFileListCompleteness::Complete,
    };
    Ok(DashboardFileList { items, completeness })
}

/// What `files.stat` says of a file now.
enum Described {
    File(FileView),
    /// It is not sent, and why.
    Omitted(String),
    /// It went away since it was listed.
    Gone,
    /// It was not asked: the file as recorded, which `artifacts.list` already redacted.
    AsRecorded,
}

async fn describe_file(file: &Recorded, reads: &dyn RunFileReads) -> Result<Described> {
    let asked = json!({ "ref": file.reference });
    let answered = reads.read(FILES_STAT_METHOD, asked).await;
    match answered.and_then(|answer| Ok(FilesStatResult::parse(&answer)?)) {
        Ok(FilesStatResult {
            omitted: Some(omitted), ..
        }) => Ok(Described::Omitted(omitted.detail)),
        Ok(FilesStatResult { file: Some(view), .. }) => Ok(Described::File(view)),
        Ok(_) => Ok(Described::AsRecorded),
        // One file with a fault does not take the others off the page.
        Err(error) if *error.code() == ErrorCode::ArtifactMissing => Ok(Described::Gone),
        Err(error) if *error.code() == ErrorCode::ArtifactInvalid => Ok(Described::Omitted(NOT_AS_RECORDED.to_owned())),
        Err(error) => Err(error),
    }
}

/// One row; `None` for a file that is gone.
fn row_of(file: &Recorded, described: Described, nodes: &HashMap<&str, &str>) -> Option<DashboardFile> {
    let (view, omitted) = match described {
        Described::Gone => return None,
        Described::File(view) => (Some(view), None),
        Described::Omitted(why) => (None, Some(why)),
        Described::AsRecorded => (None, None),
    };
    let (media_type, size) = match &view {
        Some(view) => (view.media_type.as_str(), view.size),
        None => (file.media_type.as_str(), file.size),
    };
    let name = match &view {
        Some(view) => view.name.as_str(),
        None => file.name.rsplit(['/', '\\']).next().unwrap_or_default(),
    };
    let token = file_token(&file.reference).filter(|_| omitted.is_none());
    let revision = view.as_ref().map(|view| revision_of_bytes(&view.content_hash));
    let shown = token.as_ref().and_then(|_| preview_of(media_type, size));
    let name = match cut(name, DASHBOARD_FILE_NAME_LENGTH as usize) {
        name if name.is_empty() => "file".to_owned(),
        name => name,
    };
    let media_type = match string::len(media_type) {
        1..=255 => media_type,
        _ => OPAQUE_MEDIA_TYPE,
    };
    let step = file.step_run_id.as_ref().and_then(|step_run_id| {
        nodes.get(step_run_id.as_str()).map(|node_id| DashboardFileStep {
            step_run_id: step_run_id.clone(),
            node_id: (*node_id).to_owned(),
        })
    });
    Some(DashboardFile {
        name,
        media_type: media_type.to_owned(),
        size,
        preview: shown.filter(|shown| *shown != DashboardFilePreview::Text || revision.is_some()),
        revision: revision.filter(|_| token.is_some()),
        file: token,
        step,
        version: file.version,
        created_at: iso_from_ms(file.created_at),
        redacted: view.is_some_and(|view| view.redacted),
        omitted: omitted.map(|why| cut(&why, PROJECTION_SUMMARY_LENGTH as usize)),
    })
}
