//! The files a run's own log names (#2544, #2548): the artifacts its steps recorded, and the pictures and
//! recordings its agents returned. Names, types and sizes only: no body is opened here, and whether a
//! file can be sent is asked of [`super::FilesModel`]. From packages/daemon/src/files/run-files.ts.
//!
//! Each file is bound to the step that made it by the ids in its event, so a list for one step or one
//! gate holds exactly the files with those ids. Nothing is inferred from names, times or neighbours.

use std::collections::HashSet;
use std::rc::Rc;

use orrery_base::Result;
use orrery_js::number::MAX_SAFE_INTEGER;
use orrery_model::{OrreryEvent, OrreryEventPayload};
use orrery_protocol::{ArtifactFileRef, FileRef, MediaFileRef};
use orrery_run::orchestrator::OrchestratorControl;
use orrery_store::EventRange;

use super::name::{Named, safe_file_name};
use super::{protected_values, redactor_of};
use crate::run_media::media_name;

#[derive(Clone, Debug, PartialEq)]
pub struct RunFile {
    pub r#ref: FileRef,
    pub step_run_id: String,
    /// A file name without folders, the run's protected values replaced. Untrusted text.
    pub name: String,
    /// What the producer said. `FilesModel::stat` answers the one checked against the bytes.
    pub media_type: String,
    pub size: i64,
}

/// Which of a run's files.
#[derive(Clone, Debug)]
pub enum RunFileFilter {
    All,
    /// The ones one step made.
    OfStep(String),
    /// The artifacts with these ids. No media.
    Artifacts(HashSet<String>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunFiles {
    /// Oldest first.
    pub files: Vec<RunFile>,
    /// The run has more.
    pub truncated: bool,
}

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

impl RunFileFilter {
    fn wants(&self, found: &FoundFile) -> bool {
        match (self, &found.r#ref) {
            (RunFileFilter::All, _) => true,
            (RunFileFilter::OfStep(step_run_id), _) => *step_run_id == found.step_run_id,
            (RunFileFilter::Artifacts(ids), FileRef::Artifact(artifact)) => ids.contains(&artifact.artifact_id),
            (RunFileFilter::Artifacts(_), _) => false,
        }
    }

    /// The files that `event` names and this asks for.
    fn named(&self, event: &OrreryEvent) -> Vec<FoundFile> {
        let mut found = files_of_event(event);
        found.retain(|found| self.wants(found));
        found
    }
}

pub struct RunFileIndex {
    /// Its stores are read on each call, like every other read of the read model.
    orc: Rc<dyn OrchestratorControl>,
}

impl RunFileIndex {
    pub fn new(orc: Rc<dyn OrchestratorControl>) -> Self {
        RunFileIndex { orc }
    }

    /// The run a ref belongs to. `None` for an artifact that does not exist or that no step made.
    pub async fn owner(&self, r#ref: &FileRef) -> Result<Option<String>> {
        match r#ref {
            FileRef::Media(media) => Ok(Some(media.run_id.clone())),
            FileRef::Artifact(found) => {
                let artifact = self.orc.stores().artifacts.get(&found.artifact_id).await?;
                let made = artifact.map(|artifact| artifact.produced_by);
                Ok(made.filter(|made| made.step_run_id.is_some()).map(|made| made.run_id))
            }
            // No log names one.
            FileRef::Workspace(_) => Ok(None),
        }
    }

    /// The latest `limit` files. The caller has checked who may see the run.
    pub async fn list(&self, run_id: &str, filter: RunFileFilter, limit: usize) -> Result<RunFiles> {
        let stores = self.orc.stores();
        let filter = Rc::new(filter);
        let latest = |event_type: &str, record_holds: Option<&str>| {
            let asked = filter.clone();
            let range = EventRange {
                types: Some(vec![event_type.to_owned()]),
                record_holds: record_holds.map(str::to_owned),
                matches: Some(Rc::new(move |event| Ok(!asked.named(event).is_empty()))),
                before: Some(MAX_SAFE_INTEGER),
                // One more than asked for says whether there were more.
                limit: Some(limit as i64 + 1),
                ..EventRange::default()
            };
            stores.events.read_range(run_id, range)
        };
        let mut events = latest("artifact.recorded", None).await?;
        if !matches!(*filter, RunFileFilter::Artifacts(_)) {
            // Agent output is the bulk of a log: only the records with this key are parsed.
            events.extend(latest("agent.update", Some("\"media\"")).await?);
        }
        let mut all: Vec<FoundFile> = events.iter().flat_map(|event| filter.named(event)).collect();
        all.sort_by_key(|found| found.seq);

        let redactor = redactor_of(protected_values(stores, run_id).await?);
        let truncated = all.len() > limit;
        let kept = all.split_off(all.len().saturating_sub(limit));
        let files = kept.into_iter().map(|found| RunFile {
            name: safe_file_name(
                Named {
                    name: &found.name,
                    path: found.path.as_deref(),
                    media_type: &found.media_type,
                },
                |text| redactor.text(text),
            ),
            r#ref: found.r#ref,
            step_run_id: found.step_run_id,
            media_type: found.media_type,
            size: found.size,
        });
        Ok(RunFiles {
            files: files.collect(),
            truncated,
        })
    }
}
