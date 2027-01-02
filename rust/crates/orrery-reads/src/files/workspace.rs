//! A file in the folder a run works in, as a file to send (#2539, incubating flag `remote-files`).
//!
//! The caller names any path, so this answers one thing for every path it does not serve: outside the
//! workspace, reached through a link out of it, one of Orrery's own files, not an ordinary file, or
//! not there. The error is the same one, with nothing of the path in it, and it is given only at whole
//! steps of time ([`REFUSAL_STEP_MS`]), so how long the look took does not tell either. Why it was
//! refused goes to the audit log. Whether the workspace itself is there is looked at first, and says
//! nothing about the path: when it is not, every path is `gone`.
//!
//! Where the file is, and whether it is in the workspace, is decided by the host from the file it
//! opened (`WorkspaceReads`), never here from a path.
//!
//! **One version.** The file is copied whole into a private folder (`snapshots.rs`), and every piece is
//! read from that copy. Which copies a ref may be sent is kept here, beside the ref: run, step, host,
//! folder and path. So a copy made for one run is not reached through another run's ref, though the
//! bytes and their hash be the same. A ref whose copy has gone is looked at again like a new one, also
//! when what was prepared from that copy is still in memory: no version outlives its copy.
//!
//! **A file that is written again and again** (#2545) is copied for one look at a time, however many
//! ask: those that come meanwhile share the next look. Of the versions that are not the newest any
//! more, the [`OLD_VERSIONS`] read last are kept, and each goes a short while after nobody read it
//! (`snapshots.rs`), so whoever is in the middle of one gets the rest. A caller that has a version
//! already (`FileCall::known_hash`) is told when it is still the one, without its copy being read;
//! whether the file was copied for that is the host's to say, by its `known` version.
//!
//! **Protected values.** The whole copy is searched for what the run protects before any of it is
//! sent, as an artifact is (`prepare.rs`), under the values as they are on every call.
//!
//! **Asked again on every piece:** the grant and the run (the guard), whether the run's history may be
//! read at all, and the protected values. Not asked again: whether the workspace still holds the file.
//! A caller reading a version it was given gets the rest of it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use indexmap::{IndexMap, IndexSet};
use orrery_auth::errors::workspace_file_not_found;
use orrery_auth::method::{RecordWorkspaceRead, WorkspaceRead, WorkspaceReadOutcome as Outcome};
use orrery_base::{ErrorCode, OrreryError, Result, json, system_clock};
use orrery_contracts::agents::{AgentRegistry, WorkspaceCopy, WorkspaceCopyRequest, WorkspaceReads, WorkspaceWithheld};
use orrery_core::util::hash::sha256;
use orrery_js::json::stringify;
use orrery_model::media_types::binary_media_type_of_path;
use orrery_model::{OrreryEventPayload, RunState, Workspace};
use orrery_protocol::{
    FILE_MAX_BYTES, FileOmitted, FileOmittedReason, OPAQUE_MEDIA_TYPE, WorkspaceFileRef, is_text_media_type,
};
use orrery_run::orchestrator::OrchestratorControl;
use orrery_store::{EventRange, Redactor, Stores};
use tokio::sync::Semaphore;
use tokio::time::Instant;

use super::name::{Named, media_type_of_name, safe_file_name};
use super::prepare::{prepare_bytes, too_large};
use super::prepared_bodies::{Prepared, PreparedBodies};
use super::snapshots::Snapshots;
use super::turns::Turns;
use super::{FileCall, ResolvedFile, ServedFile, protected_values, redactor_of};

/// What reading a file of a run's workspace needs.
pub struct WorkspaceFileOptions {
    /// Orrery's own files and folders, absolute: never served, wherever a workspace has them.
    pub refuse: Vec<String>,
    /// Files the configuration names because they hold a secret, absolute, as it is now: never served
    /// either.
    pub named: Option<Rc<dyn Fn() -> Vec<String>>>,
    /// Where whole copies are kept. Refused as well.
    pub copies: Rc<Snapshots>,
    /// Finds the files of a step that another daemon ran (#2543).
    pub delegated: Option<Rc<dyn DelegatedWorkspaces>>,
}

impl WorkspaceFileOptions {
    /// Everything that is never served.
    pub fn refused(&self) -> Vec<String> {
        let named = self.named.as_ref().map(|named| named()).unwrap_or_default();
        let copies = self.copies.dir().to_owned();
        self.refuse.iter().cloned().chain(named).chain([copies]).collect()
    }
}

/// Where the files of steps that other daemons ran are. orrery-delegation has it, which this crate does not use.
pub trait DelegatedWorkspaces {
    /// Where the step's files are, when another daemon ran it.
    fn folder(&self, state: &RunState, step_run_id: &str) -> Result<Option<Folder>>;
    /// Whether another daemon ran the step, also when nothing says which run it became there.
    fn has(&self, state: &RunState, step_run_id: &str) -> Result<bool>;
    /// What a caller is told in place of "no such file" of a run that was itself delegated here and had
    /// steps handed on: that the file may be with those. It depends on the run alone, not on the path.
    fn onward(&self, state: &RunState) -> Option<OrreryError>;
}

/// A refusal is given when the time since the call is a whole number of these.
pub const REFUSAL_STEP_MS: u64 = 250;
/// Copies made from one host at once. Further calls wait.
const COPIES_PER_HOST: usize = 2;
/// How many files are remembered, over all runs.
const MAX_FILES: usize = 4096;
/// How many versions of one file are kept besides the newest.
const OLD_VERSIONS: usize = 4;

/// A folder on a host.
#[derive(Clone)]
pub struct Folder {
    pub host_id: String,
    pub cwd: String,
    /// Whether a person chose it: then it may be a link. One Orrery made is a folder or is gone.
    pub chosen: bool,
    pub elsewhere: Option<Elsewhere>,
}

/// Reads a folder where it is not on one of this daemon's hosts.
#[derive(Clone)]
pub struct Elsewhere {
    pub reads: Rc<dyn WorkspaceReads>,
    /// What the audit log says of that.
    pub note: String,
}

/// One version of one ref's file.
struct Version {
    /// Hash of the file as it was copied.
    raw: String,
    /// What the host reports of that version.
    identity: RefCell<String>,
    /// Relative to the workspace, links followed.
    path: String,
    /// Another daemon took protected values of its run out before it sent it.
    redacted: bool,
    /// The hash it is sent as, by the digest of what was protected then: other than `raw` where values
    /// were taken out.
    sent: RefCell<HashMap<String, String>>,
    /// When it was last described, or a piece of it read.
    used_at: Cell<i64>,
}

/// The newest version of a file, as a look found it.
struct Newest {
    raw: String,
    identity: String,
    path: String,
    redacted: bool,
    sent: HashMap<String, String>,
}

/// Why a file is not served.
#[derive(Clone)]
enum Failure {
    /// The reason is for the audit log.
    Refused(&'static str),
    Failed(OrreryError),
}

impl From<OrreryError> for Failure {
    fn from(error: OrreryError) -> Self {
        Failure::Failed(error)
    }
}

/// A file as it is now, or why it is not sent.
#[derive(Clone)]
enum Looked {
    Version(Rc<Version>),
    Omitted(FileOmitted),
}

/// What is sent of a version, or why nothing is.
type Sent = Result<ServedFile, FileOmitted>;

/// Marks the error of a body that could not be prepared because its copy is gone.
struct CopyGone;

/// What a run protects now, and a digest of it.
pub(super) struct Protection {
    needles: Vec<String>,
    digest: String,
}

impl Protection {
    /// What takes these values out of a text.
    pub fn redactor(&self) -> Redactor {
        redactor_of(self.needles.clone())
    }
}

/// One call, and how what comes of it is written down.
struct Reading<'a> {
    named: &'a WorkspaceFileRef,
    /// The version a piece is asked of.
    wanted: Option<&'a str>,
    /// The version the caller has.
    known: Option<&'a str>,
    record: &'a RecordWorkspaceRead,
}

pub(super) struct WorkspaceFiles {
    /// Read on each call, like every other read of the read model.
    orc: Rc<dyn OrchestratorControl>,
    prepared: Rc<PreparedBodies>,
    /// Absent: this daemon was not told what to refuse, and serves no workspace file.
    options: Option<Rc<WorkspaceFileOptions>>,
    /// By ref, newest version last; the refs in the order they were last used.
    versions: RefCell<IndexMap<String, Vec<Rc<Version>>>>,
    lanes: RefCell<HashMap<String, Rc<Semaphore>>>,
    /// By ref.
    looks: Turns<Result<Looked, Failure>>,
}

impl WorkspaceFiles {
    pub fn new(
        orc: Rc<dyn OrchestratorControl>,
        prepared: Rc<PreparedBodies>,
        options: Option<Rc<WorkspaceFileOptions>>,
    ) -> Self {
        WorkspaceFiles {
            orc,
            prepared,
            options,
            versions: RefCell::default(),
            lanes: RefCell::default(),
            looks: Turns::default(),
        }
    }

    pub async fn resolve(self: &Rc<Self>, named: &WorkspaceFileRef, call: &FileCall<'_>) -> Result<ResolvedFile> {
        // Every read of a workspace is recorded, so one that cannot be is not made.
        let Some(record) = &call.record_workspace_read else {
            return Err(workspace_file_not_found());
        };
        let reading = Reading {
            named,
            wanted: call.content_hash.as_deref(),
            known: call.known_hash.as_deref(),
            record,
        };
        let began = Instant::now();
        let path = &named.path;
        match self.serve(&reading).await {
            Ok(found) => Ok(found),
            Err(Failure::Failed(error)) => {
                let failure = told(error);
                let reason = failure.code().as_str().to_owned();
                self.record(&reading, Outcome::Failed, path, None, Some(reason)).await?;
                Err(failure)
            }
            Err(Failure::Refused(reason)) => {
                let reason = Some(reason.to_owned());
                self.record(&reading, Outcome::Refused, path, None, reason).await?;
                // Asked before the wait, so that it does not tell either.
                let onward = self.onward(&named.run_id).await;
                let step = Duration::from_millis(REFUSAL_STEP_MS);
                let steps = began.elapsed().div_duration_f64(step).floor();
                tokio::time::sleep_until(began + step.mul_f64(steps + 1.0)).await;
                Err(onward.unwrap_or_else(workspace_file_not_found))
            }
        }
    }

    async fn onward(&self, run_id: &str) -> Option<OrreryError> {
        let delegated = self.options.as_ref()?.delegated.as_ref()?;
        if !is_run_id(run_id) {
            return None;
        }
        // No such run: it is told like any file that is not there.
        delegated.onward(&self.orc.get_state(run_id).await.ok()?)
    }

    async fn record(
        &self,
        reading: &Reading<'_>,
        outcome: Outcome,
        path: &str,
        content_hash: Option<String>,
        reason: Option<String>,
    ) -> Result<()> {
        let WorkspaceFileRef {
            run_id, step_run_id, ..
        } = reading.named;
        let protection = protection(self.orc.stores(), run_id).await?;
        (reading.record)(WorkspaceRead {
            outcome,
            run_id: run_id.clone(),
            step_run_id: step_run_id.clone(),
            path: protection.redactor().text(path),
            content_hash,
            reason,
        });
        Ok(())
    }

    async fn serve(self: &Rc<Self>, reading: &Reading<'_>) -> Result<ResolvedFile, Failure> {
        let Some(options) = &self.options else {
            return Err(Failure::Refused("not-configured"));
        };
        let Reading {
            named, wanted, known, ..
        } = *reading;
        let folder = self.folder_of(named).await?;
        let noted = || folder.elsewhere.as_ref().map(|elsewhere| elsewhere.note.clone());
        let key = stringify(&json!([
            named.run_id,
            named.step_run_id,
            folder.host_id,
            folder.cwd,
            named.path
        ]));
        // A piece of a version this ref was given is read from that version's copy, whatever the file is now.
        let mut version = wanted.and_then(|wanted| self.sent_as(&key, wanted));
        // The copy may go between two steps. It is made again, once: a second time something removes them.
        for _ in 0..2 {
            let current = match version.take() {
                Some(version) => version,
                None => match self.look(named, &folder, &key, options.clone()).await? {
                    Looked::Version(version) => version,
                    Looked::Omitted(omitted) => {
                        let reason = Some(omitted.reason.as_str().to_owned());
                        self.record(reading, Outcome::Omitted, &named.path, None, reason)
                            .await?;
                        return Ok(ResolvedFile::Omitted(omitted));
                    }
                },
            };
            current.used_at.set(system_clock().now());
            let path = &current.path;
            // Told before its copy is read: how it is sent under what is protected now is known.
            if let Some(known) = known {
                let now = protection(self.orc.stores(), &named.run_id).await?;
                let still = current.sent.borrow().get(&now.digest).is_some_and(|sent| sent == known);
                if still {
                    // Kept for the next time, so that the host need not give the file again to tell the same.
                    options.copies.r#use(&current.raw).await;
                    self.record(reading, Outcome::Served, path, Some(known.to_owned()), noted())
                        .await?;
                    return Ok(ResolvedFile::Unchanged(known.to_owned()));
                }
            }
            let Some(sent) = self.prepared(named, &key, &current, &options.copies).await? else {
                continue;
            };
            return Ok(match sent {
                Err(omitted) => {
                    let reason = Some(omitted.reason.as_str().to_owned());
                    self.record(reading, Outcome::Omitted, path, None, reason).await?;
                    ResolvedFile::Omitted(omitted)
                }
                Ok(file) => {
                    let hash = &file.content_hash;
                    // A piece of another version is refused (`FilesModel::read`), and the caller is told
                    // which there is.
                    let (outcome, reason) = if wanted.is_none_or(|wanted| wanted == hash) {
                        (Outcome::Served, noted())
                    } else {
                        (Outcome::Failed, Some("FILE_CHANGED".to_owned()))
                    };
                    self.record(reading, outcome, path, Some(hash.clone()), reason).await?;
                    ResolvedFile::File(file)
                }
            });
        }
        Err(OrreryError::new(ErrorCode::Internal, "a copy of this file could not be kept").into())
    }

    /// The version of this ref's file that was sent as `hash`.
    fn sent_as(&self, key: &str, hash: &str) -> Option<Rc<Version>> {
        let versions = self.versions.borrow();
        let mut known = versions.get(key)?.iter();
        known
            .find(|version| version.sent.borrow().values().any(|sent| sent == hash))
            .cloned()
    }

    /// `found` is the newest version of the file now. What nobody can ask for any more goes.
    fn remember(&self, key: &str, found: Newest, copies: &Snapshots) -> Rc<Version> {
        let now = system_clock().now();
        let mut versions = self.versions.borrow_mut();
        let mut old = versions.shift_remove(key).unwrap_or_default();
        let last = old.last().cloned();
        let same = old
            .iter()
            .position(|held| held.raw == found.raw && held.path == found.path);
        let newest = match same {
            Some(at) => {
                // The identity is the latest: the same bytes may have been written again.
                let same = old.remove(at);
                same.identity.replace(found.identity);
                same.used_at.set(now);
                same
            }
            None => Rc::new(Version {
                raw: found.raw,
                identity: RefCell::new(found.identity),
                path: found.path,
                redacted: found.redacted,
                sent: RefCell::new(found.sent),
                used_at: Cell::new(now),
            }),
        };
        old.sort_by_key(|version| version.used_at.get());
        let mut gone: Vec<(String, String)> = old
            .drain(..old.len().saturating_sub(OLD_VERSIONS))
            .map(|version| (key.to_owned(), version.raw.clone()))
            .collect();
        let kept: Vec<String> = old.iter().map(|version| version.raw.clone()).collect();
        old.push(newest.clone());
        versions.insert(key.to_owned(), old);
        while versions.len() > MAX_FILES {
            let Some((oldest, all)) = versions.shift_remove_index(0) else {
                break;
            };
            gone.extend(all.iter().map(|version| (oldest.clone(), version.raw.clone())));
        }
        if gone.is_empty() && last.is_some_and(|last| Rc::ptr_eq(&last, &newest)) {
            return newest;
        }
        for (key, raw) in &gone {
            self.prepared.forget(&prepared_key(key, raw));
        }
        let raws: IndexSet<String> = gone.into_iter().map(|(_, raw)| raw).chain(kept).collect();
        // The same bytes may be another file's too, and one copy is kept of them.
        for raw in &raws {
            let is = |version: &Rc<Version>| version.raw == *raw;
            if versions.values().filter_map(|file| file.last()).any(is) {
                continue;
            }
            if versions.values().flatten().any(is) {
                copies.old(raw);
            } else {
                copies.drop(raw);
            }
        }
        newest
    }

    /// The file as it is now, copied whole unless the last copy is still it. One look at a time for each
    /// ref.
    async fn look(
        self: &Rc<Self>,
        named: &WorkspaceFileRef,
        folder: &Folder,
        key: &str,
        options: Rc<WorkspaceFileOptions>,
    ) -> Result<Looked, Failure> {
        let (files, named, folder, own) = (self.clone(), named.clone(), folder.clone(), key.to_owned());
        let look = move || async move { files.look_now(&named, &folder, &own, &options).await };
        self.looks.run(key, look).await
    }

    async fn look_now(
        &self,
        named: &WorkspaceFileRef,
        folder: &Folder,
        key: &str,
        options: &WorkspaceFileOptions,
    ) -> Result<Looked, Failure> {
        let hosts = hosts_of(&*self.orc);
        let files = match folder.elsewhere.is_none() && hosts.has_host(&folder.host_id) {
            true => Some(hosts.host(&folder.host_id)?.fs()),
            false => None,
        };
        let elsewhere = folder.elsewhere.as_ref().map(|elsewhere| &*elsewhere.reads);
        let Some(reads) = elsewhere.or_else(|| files.as_ref()?.workspace()) else {
            let message = "this daemon does not reach the files of the host this run worked on";
            return Err(not_supported(message, folder));
        };
        let lane = {
            let mut lanes = self.lanes.borrow_mut();
            let lane = lanes.entry(folder.host_id.clone());
            lane.or_insert_with(|| Rc::new(Semaphore::new(COPIES_PER_HOST))).clone()
        };
        let _place = lane.acquire().await.map_err(OrreryError::foreign)?;

        let last = self.versions.borrow().get(key).and_then(|known| known.last().cloned());
        let copies = &options.copies;
        let staged = copies.stage().await?;
        let request = |last: Option<&Rc<Version>>| WorkspaceCopyRequest {
            root: folder.cwd.clone(),
            root_may_be_link: folder.chosen,
            path: named.path.clone(),
            refuse: options.refused(),
            max_bytes: FILE_MAX_BYTES.unsigned_abs(),
            known: last
                .filter(|last| copies.has(&last.raw))
                .map(|last| last.identity.borrow().clone()),
        };
        let copy = async {
            let first = reads.copy(&request(last.as_ref()), &staged).await?;
            if first != WorkspaceCopy::Changed {
                return Ok(first);
            }
            staged.restart().await?;
            reads.copy(&request(last.as_ref()), &staged).await
        };
        let copy = copy.await;
        if let Ok(WorkspaceCopy::Copied {
            version: identity,
            path,
            redacted,
            ..
        }) = copy
        {
            let newest = Newest {
                raw: staged.keep().await?,
                identity,
                path,
                redacted,
                sent: HashMap::new(),
            };
            return Ok(Looked::Version(self.remember(key, newest, copies)));
        }
        // What it was not kept for is said after it is gone, and an error of that is said instead.
        staged.discard().await?;
        match copy? {
            WorkspaceCopy::Copied { .. } => unreachable!("it was kept above"),
            WorkspaceCopy::Unchanged { path } => {
                let last = last.ok_or_else(|| OrreryError::plain("the host knew a version that was not named"))?;
                let newest = Newest {
                    raw: last.raw.clone(),
                    identity: last.identity.borrow().clone(),
                    path,
                    redacted: last.redacted,
                    sent: last.sent.borrow().clone(),
                };
                Ok(Looked::Version(self.remember(key, newest, copies)))
            }
            WorkspaceCopy::Changed => {
                let message = "the file is being written; describe it again when it is done";
                Err(OrreryError::new(ErrorCode::FileChanged, message).into())
            }
            WorkspaceCopy::Gone => Ok(Looked::Omitted(FileOmitted {
                reason: FileOmittedReason::Gone,
                detail: "the workspace of this run is not there any more".to_owned(),
            })),
            WorkspaceCopy::Withheld { reason, detail } => Ok(Looked::Omitted(FileOmitted {
                reason: match reason {
                    WorkspaceWithheld::Protected => FileOmittedReason::Protected,
                    WorkspaceWithheld::TooLarge => FileOmittedReason::TooLarge,
                },
                detail,
            })),
            WorkspaceCopy::TooLarge { size } => Ok(Looked::Omitted(too_large(&format!("{size} bytes")))),
            WorkspaceCopy::Unsupported { detail } => Err(not_supported(&detail, folder)),
            WorkspaceCopy::Refused { reason } => Err(Failure::Refused(reason.as_str())),
        }
    }

    /// What is sent of a version under what is protected now; nothing when its copy is gone.
    async fn prepared(
        &self,
        named: &WorkspaceFileRef,
        key: &str,
        version: &Version,
        copies: &Snapshots,
    ) -> Result<Option<Sent>> {
        let key = prepared_key(key, &version.raw);
        let mut current = protection(self.orc.stores(), &named.run_id).await?;
        loop {
            // Also for a body that is held ready, which is sent only as long as its copy is kept.
            if !copies.r#use(&version.raw).await {
                self.prepared.forget(&key);
                return Ok(None);
            }
            let prepare = async || {
                let Some(bytes) = copies.read(&version.raw).await else {
                    return Err(OrreryError::plain("the copy is gone").attach(CopyGone));
                };
                let (path, needles) = (named.path.clone(), current.needles.clone());
                let prepare = move || prepare_bytes_of(&path, bytes, &needles);
                tokio::task::spawn_blocking(prepare).await.map_err(OrreryError::foreign)
            };
            let made = match self.prepared.get(&key, &current.digest, prepare).await {
                Ok(made) => Some(made),
                Err(error) if error.attached::<CopyGone>().is_some() => None,
                Err(error) => return Err(error),
            };
            // A value may have been added while the body was prepared.
            let now = protection(self.orc.stores(), &named.run_id).await?;
            if now.digest != current.digest {
                current = now;
                continue;
            }
            let body = match made {
                None => return Ok(None),
                Some(Prepared::Omitted(omitted)) => return Ok(Some(Err(omitted))),
                Some(Prepared::Body(body)) => body,
            };
            let (digest, hash) = (current.digest.clone(), body.content_hash.clone());
            version.sent.borrow_mut().insert(digest, hash);
            let redactor = current.redactor();
            let file = Named {
                name: &named.path,
                path: None,
                media_type: &body.media_type,
            };
            return Ok(Some(Ok(ServedFile {
                name: safe_file_name(file, |text| redactor.text(text)),
                media_type: body.media_type,
                content_hash: body.content_hash,
                redacted: body.redacted || version.redacted,
                bytes: body.bytes,
            })));
        }
    }

    /// The folder a ref is about: the run's workspace, or the one the step's agent worked in, which a
    /// step that forked a session or ran in a checkout of its own has apart (#1140, #1852). A step that
    /// ran no agent of its own, or in the run's session, worked in the run's workspace.
    async fn folder_of(&self, named: &WorkspaceFileRef) -> Result<Folder, Failure> {
        let run_id = &named.run_id;
        if !is_run_id(run_id) {
            return Err(Failure::Refused("no-such-run"));
        }
        let state = match self.orc.get_state(run_id).await {
            Ok(state) => state,
            Err(error) if error.is(ErrorCode::RunNotFound) => return Err(Failure::Refused("no-such-run")),
            Err(error) => return Err(error.into()),
        };
        // The check before any read of what a run left (`require_artifact_readable`): the state may be a
        // kept one.
        let events = &self.orc.stores().events;
        let first = EventRange {
            limit: Some(1),
            ..EventRange::default()
        };
        events.read_range(run_id, first).await?;
        let own = folder_of_run(&state.run.workspace);
        let Some(step) = &named.step_run_id else { return Ok(own) };
        if !state.steps.contains_key(step) {
            return Err(Failure::Refused("no-such-step"));
        }
        if let Some(delegated) = self.options.as_ref().and_then(|options| options.delegated.as_ref())
            && let Some(folder) = delegated.folder(&state, step)?
        {
            return Ok(folder);
        }
        let log = events.read(run_id).await?;
        let opened = log.iter().rev().find_map(|event| match &event.payload {
            OrreryEventPayload::AgentSessionOpened(opened) if opened.step_run_id == *step => Some(opened),
            _ => None,
        });
        let Some(opened) = opened else { return Ok(own) };
        Ok(folder_of_step(&own, &opened.host_id, &opened.cwd))
    }
}

pub(super) fn folder_of_run(workspace: &Workspace) -> Folder {
    Folder {
        host_id: workspace.host_id.clone(),
        cwd: workspace.cwd.clone(),
        // A run of the worktree provider without a work item works in the repository itself.
        chosen: workspace.provider.as_deref() != Some("git-worktree")
            || workspace.repo.as_ref() == Some(&workspace.cwd),
        elsewhere: None,
    }
}

/// Where a step's agent worked, from what its session was opened with.
pub(super) fn folder_of_step(run: &Folder, host_id: &str, cwd: &str) -> Folder {
    Folder {
        host_id: host_id.to_owned(),
        cwd: cwd.to_owned(),
        chosen: cwd == run.cwd && run.chosen,
        elsewhere: None,
    }
}

/// The hosts of the configuration new runs are admitted under.
pub(super) fn hosts_of(orc: &dyn OrchestratorControl) -> Rc<AgentRegistry> {
    match orc.generations() {
        Some(generations) => generations.current().agents.clone(),
        None => orc.agents(),
    }
}

pub(super) async fn protection(stores: &Stores, run_id: &str) -> Result<Protection> {
    let needles = match is_run_id(run_id) {
        true => protected_values(stores, run_id).await?,
        false => Vec::new(),
    };
    let mut sorted: Vec<&String> = needles.iter().collect();
    sorted.sort();
    let digest = sha256(&stringify(&json!(sorted)));
    Ok(Protection { needles, digest })
}

/// What a version of a file is held under once it is ready to send. `file` is its key among the versions.
fn prepared_key(file: &str, raw: &str) -> String {
    format!("workspace:{}", sha256(&stringify(&json!([file, raw]))))
}

fn not_supported(message: &str, folder: &Folder) -> Failure {
    let details = json!({ "hostId": folder.host_id });
    OrreryError::new(ErrorCode::NotSupported, message)
        .with_details(details)
        .into()
}

/// An error a caller may be told. One of the file system's own names paths of the host.
fn told(error: OrreryError) -> OrreryError {
    if error.is_orrery() {
        return error;
    }
    OrreryError::new(ErrorCode::Internal, "the workspace could not be read").with_cause(error)
}

/// `/^[A-Za-z0-9_-]{1,128}$/`: a run id comes from a client and becomes a file name in the store.
pub(super) fn is_run_id(run_id: &str) -> bool {
    (1..=128).contains(&run_id.len())
        && run_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

/// What a file is said to be: by its name, and by whether its bytes are text. Nobody recorded a type.
fn declared_type(path: &str, bytes: &[u8]) -> &'static str {
    if let Some(named) = binary_media_type_of_path(path) {
        return named;
    }
    if std::str::from_utf8(bytes).is_err() || bytes.contains(&0) {
        return OPAQUE_MEDIA_TYPE;
    }
    media_type_of_name(path)
        .filter(|named| is_text_media_type(named))
        .unwrap_or("text/plain")
}

fn prepare_bytes_of(path: &str, bytes: Vec<u8>, needles: &[String]) -> Prepared {
    let declared = declared_type(path, &bytes);
    prepare_bytes(bytes, declared, needles)
}
