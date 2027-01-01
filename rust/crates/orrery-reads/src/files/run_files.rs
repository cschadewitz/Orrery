//! The files a run's own log names (#2544): the artifacts its steps recorded, and the pictures and
//! recordings its agents returned. Names, types and sizes only: no body is opened here, and whether a
//! file can be sent is asked of [`super::FilesModel`]. From packages/daemon/src/files/run-files.ts.
//!
//! Each file is bound to the step that made it by the ids in its event. Nothing is inferred from
//! names, times or neighbours.

use orrery_model::{OrreryEvent, OrreryEventPayload};
use orrery_protocol::{ArtifactFileRef, FileRef, MediaFileRef};

use crate::run_media::media_name;

/// A file as its event names it: `name` and `path` are the producer's words, nothing taken out.
#[derive(Clone, Debug, PartialEq)]
pub struct FoundFile {
    pub seq: i64,
    pub at: String,
    pub r#ref: FileRef,
    pub step_run_id: String,
    /// What the producer said. `FilesModel::stat` answers the one checked against the bytes.
    pub media_type: String,
    pub size: i64,
    pub name: String,
    pub path: Option<String>,
}

/// The files an event records: artifacts and media.
pub fn files_of_event(event: &OrreryEvent) -> Vec<FoundFile> {
    match &event.payload {
        OrreryEventPayload::ArtifactRecorded(recorded) => {
            let artifact = &recorded.artifact;
            vec![FoundFile {
                seq: event.seq,
                at: event.at.clone(),
                r#ref: FileRef::Artifact(ArtifactFileRef {
                    artifact_id: artifact.id.clone(),
                }),
                step_run_id: recorded.step_run_id.clone(),
                media_type: artifact.media_type.clone(),
                size: artifact.size,
                name: artifact.name.clone(),
                path: artifact.path.clone(),
            }]
        }
        OrreryEventPayload::AgentUpdate(update) => {
            let media = update.update.media.iter().flatten();
            let found = media.map(|media| FoundFile {
                seq: event.seq,
                at: event.at.clone(),
                r#ref: FileRef::Media(MediaFileRef {
                    run_id: event.run_id.clone(),
                    media_id: media.id.clone(),
                }),
                step_run_id: update.step_run_id.clone(),
                media_type: media.media_type.clone(),
                size: media.size,
                name: media_name(media),
                path: None,
            });
            found.collect()
        }
        _ => Vec::new(),
    }
}
