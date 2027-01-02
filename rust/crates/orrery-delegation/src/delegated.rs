//! The files of a step that another daemon ran (#2543, incubating flag `remote-files`). From
//! packages/daemon/src/files/delegated.ts.
//!
//! The step's work was done in that daemon's workspace, in the run this daemon recorded for the attempt
//! ([`crate::step_runs`]). A caller names a step of this daemon's run, as for any other step, and a path; which
//! daemon and which run there is this daemon's to know, and never the caller's to say.
//!
//! It is one more place a workspace is read from (`WorkspaceReads`), so all of `files/workspace.rs` in
//! orrery-reads holds for it: the guard has let the caller see the run before anything is asked of the other
//! daemon, the file is copied here whole before a piece of it is sent, this run's protected values are searched
//! for in that copy, and the read is in this daemon's audit log. The other daemon authorizes this one's
//! credential for its run, takes out what that run protects, decides whether the path is in the workspace, and
//! writes its own audit log.
//!
//! Only the daemon the step was handed to is asked. When that one handed the work on, it says so.

use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_contracts::agents::{
    BytePieces as _, WorkspaceCopy, WorkspaceCopyRequest, WorkspacePieces, WorkspaceReads, WorkspaceRefusal,
    WorkspaceWithheld,
};
use orrery_engine::executors::agent_step::first_attempt_of;
use orrery_model::RunState;
use orrery_protocol::{FILE_MAX_BYTES, FileOmittedReason, FileRef, WorkspaceFileRef};
use orrery_reads::files::{DelegatedWorkspaces, Elsewhere, Folder};
use tokio::time::Instant;

use crate::remote_client::RemoteFault;
use crate::remote_file::{
    RemoteFileChanged, RemoteFileInvalid, RemoteFileLimits, RemoteFilePieces, describe_remote_file,
};
use crate::remote_reach::{ReachOptions, ReachTarget, Reached, reach_remote, remote_name_of};
use crate::step_runs::{FoundStepRun, StepRun, StepRuns};

/// The longest one copy waits for the other daemon to send anything new.
const STALL_MS: u64 = 30_000;
/// The longest one copy may take.
const WHOLE: Duration = Duration::from_mins(10);

fn withheld(reason: WorkspaceWithheld) -> String {
    match reason {
        WorkspaceWithheld::Protected => {
            "this file holds a value that is protected in the run on the daemon that ran this step, so it is not sent"
                .to_owned()
        }
        WorkspaceWithheld::TooLarge => format!("more than the {FILE_MAX_BYTES} bytes a daemon sends"),
    }
}

/// Said by a daemon that handed work on, in the error's `details.reason`.
const ONWARD: &str = "delegated-onward";

pub struct DelegatedWorkspacesOptions {
    pub reach: ReachOptions,
    /// Where delegation receipts are kept: the store's `delegations/`.
    pub receipts_dir: String,
    /// Test seams for the two bounds of one copy.
    pub stall_ms: Option<u64>,
    pub call_ms: Option<u64>,
}

/// The files of the steps that other daemons ran, by what is recorded of them.
pub fn delegated_workspaces(options: DelegatedWorkspacesOptions) -> Rc<dyn DelegatedWorkspaces> {
    Rc::new(Delegated {
        steps: StepRuns::new(&options.receipts_dir),
        options: Rc::new(options),
    })
}

struct Delegated {
    steps: StepRuns,
    options: Rc<DelegatedWorkspacesOptions>,
}

impl Delegated {
    fn find(&self, state: &RunState, step_run_id: &str) -> Result<Option<FoundStepRun>> {
        let Some(step) = state.steps.get(step_run_id) else {
            return Ok(None);
        };
        self.steps
            .find(&state.run.id, step_run_id, &first_attempt_of(state, step))
    }
}

impl DelegatedWorkspaces for Delegated {
    fn folder(&self, state: &RunState, step_run_id: &str) -> Result<Option<Folder>> {
        let step = match self.find(state, step_run_id)? {
            None => return Ok(None),
            Some(FoundStepRun::Unknown) => {
                let message = "This step was handed to another daemon, and this one has no record of the run it became there, so its files cannot be shown.";
                return Err(OrreryError::new(ErrorCode::NotSupported, message));
            }
            Some(FoundStepRun::Known(step)) => step,
        };
        let name = remote_name_of(&(self.options.reach.remotes)(), &step.profile);
        Ok(Some(Folder {
            host_id: format!("remote:{}", step.profile),
            cwd: step.remote_run_id.clone(),
            chosen: false,
            elsewhere: Some(Elsewhere {
                note: format!("read on remote {name}"),
                reads: Rc::new(RemoteWorkspace {
                    step,
                    options: self.options.clone(),
                }),
            }),
        }))
    }

    fn has(&self, state: &RunState, step_run_id: &str) -> Result<bool> {
        Ok(self.find(state, step_run_id)?.is_some())
    }

    fn onward(&self, state: &RunState) -> Option<OrreryError> {
        state.run.origin.as_ref()?;
        for step in &state.step_order {
            // A record that cannot be read is told like any file that is not there.
            if self.find(state, step).ok()?.is_some() {
                let message = "This run handed a step on to another daemon, and the file is not in the workspace here.";
                let error = OrreryError::new(ErrorCode::NotSupported, message);
                return Some(error.with_details(json!({ "reason": ONWARD })));
            }
        }
        None
    }
}

/// The workspace of the remote run `step` followed, read through its daemon.
struct RemoteWorkspace {
    step: StepRun,
    options: Rc<DelegatedWorkspacesOptions>,
}

#[async_trait(?Send)]
impl WorkspaceReads for RemoteWorkspace {
    async fn copy(&self, request: &WorkspaceCopyRequest, pieces: &dyn WorkspacePieces) -> Result<WorkspaceCopy> {
        let target = ReachTarget {
            profile: &self.step.profile,
            workspace_id: &self.step.workspace_id,
            principal_id: &self.step.principal_id,
        };
        // What the caller does with a piece fails for its own reasons, which are not the remote's.
        let mut own = None;
        let copied = reach_remote(&self.options.reach, target, async |reached: Reached| {
            let copied = self.copy_from(&reached, request, pieces, &mut own).await;
            copied.or_else(|error| answer_of(error, &reached.name))
        });
        let copied = copied.await;
        match own {
            Some(own) => Err(own),
            None => copied,
        }
    }
}

impl RemoteWorkspace {
    async fn copy_from(
        &self,
        reached: &Reached,
        request: &WorkspaceCopyRequest,
        pieces: &dyn WorkspacePieces,
        own: &mut Option<OrreryError>,
    ) -> Result<WorkspaceCopy> {
        let path = || request.path.clone();
        let r#ref: FileRef = WorkspaceFileRef::new(self.step.remote_run_id.clone(), path()).into();
        let limits = RemoteFileLimits {
            signal: None,
            deadline: Some(Instant::now() + WHOLE),
            stall_ms: self.options.stall_ms.unwrap_or(STALL_MS),
            call_ms: self.options.call_ms.unwrap_or(STALL_MS),
            retry_ms: 250,
            lost: Some(reached.lost.clone()),
        };
        let described = describe_remote_file(&reached.call, &r#ref, &limits).await?;
        let Some(file) = described.file else {
            let reason = match described.omitted.map(|omitted| omitted.reason) {
                Some(FileOmittedReason::Gone) => return Ok(WorkspaceCopy::Gone),
                Some(FileOmittedReason::Protected) => WorkspaceWithheld::Protected,
                Some(FileOmittedReason::TooLarge) => WorkspaceWithheld::TooLarge,
                None => {
                    return Err(OrreryError::foreign(RemoteFileInvalid(
                        "the file was not described".to_owned(),
                    )));
                }
            };
            let detail = withheld(reason);
            return Ok(WorkspaceCopy::Withheld { reason, detail });
        };
        if request.known.as_ref() == Some(&file.content_hash) {
            return Ok(WorkspaceCopy::Unchanged { path: path() });
        }
        let size = file.size.unsigned_abs();
        if size > request.max_bytes {
            return Ok(WorkspaceCopy::TooLarge { size });
        }
        let mut from = RemoteFilePieces::new(reached.call.clone(), r#ref, &file, limits);
        while let Some(piece) = from.next().await? {
            pieces
                .write(&piece)
                .await
                .inspect_err(|error| *own = Some(error.clone()))?;
        }
        Ok(WorkspaceCopy::Copied {
            size,
            version: file.content_hash,
            path: path(),
            redacted: file.redacted,
        })
    }
}

/// What a failed read of the other daemon's file is here: an answer about the file, or an error.
fn answer_of(error: OrreryError, name: &str) -> Result<WorkspaceCopy> {
    if RemoteFileChanged::of(&error).is_some() {
        return Ok(WorkspaceCopy::Changed);
    }
    let Some(fault) = RemoteFault::of(&error) else {
        return Err(error);
    };
    match fault.code.as_str() {
        "FILE_NOT_FOUND" => Ok(WorkspaceCopy::Refused {
            reason: WorkspaceRefusal::Remote,
        }),
        "FILE_CHANGED" => Ok(WorkspaceCopy::Changed),
        _ if fault.detail("reason").and_then(Json::as_str) == Some(ONWARD) => {
            let message = format!(
                "{name} handed work of this step on to another daemon, and only {name} itself can be asked from here. Open the run on {name} to see where the file is."
            );
            Err(OrreryError::new(ErrorCode::NotSupported, message))
        }
        _ => Err(error),
    }
}
