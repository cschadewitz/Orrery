//! Restoring an interrupted step's files to its file checkpoint (#1139): an operator's explicit
//! action (`runs.restoreFiles`, `orrery recovery restore-files`), separate from the step's effect
//! review, which never touches a file.
//!
//! A step whose agent keeps Claude Code's file checkpoints (`claudeCode.fileCheckpoints: on`,
//! Claude Agent SDK route) records the id its first turn's message went under
//! (`agent.turn.started`), and a digest of each file Claude's edit tools were about to change and
//! had changed (`agent.file.observed`). A restore:
//!
//! 1. opens that Claude Code session again (resumed, required; no MCP server, no turn) and asks
//!    which files winding back would put back;
//! 2. reads each of them: unless every one still holds exactly what Claude's last edit of it left,
//!    nothing is restored and nothing is written, since Claude Code winds back all or nothing and
//!    would overwrite somebody's later change, or a change Orrery never saw;
//! 3. records `step.files.restore.started`, so that a lost answer or a failed append can never
//!    lead to a second restore, and reads each file once more after that record is durable, at
//!    the handoff: a file that changed meanwhile withdraws the restore (`withdrawn`, recorded)
//!    and Claude Code is never asked;
//! 4. asks for the rewind, reads each file again and records `step.files.restored`: `restored`
//!    only for a file that holds what it held before the step's first edit of it (or is gone, if
//!    the step created it), `unconfirmed` otherwise, whatever Claude Code said.
//!
//! Claude Code writes the files in place, and nothing Orrery holds (the run lease included) keeps
//! another writer out of the workspace. The last check narrows the window to the rewind itself but
//! cannot close it: an edit made while Claude Code writes may be overwritten without detection.
//! The readings after the rewind say which bytes are there, not what happened on the way, so
//! `restored` does not prove nobody edited a file meanwhile; only an edit whose bytes survive
//! shows (`unconfirmed`). So a restore runs only when the operator states that nothing else
//! writes these files until it ends (`exclusive`); Orrery does not promise it.
//!
//! Calls no checkpoint covers (a shell command, an MCP tool) are listed as not restored.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{Clock, LocalBoxFuture, Logger, OrreryError, Result, describe_error};
use orrery_claude::file_checkpoints::file_digest;
use orrery_contracts::agents::{
    AgentRegistry, AgentSelector, AgentSelectorId, AgentSession, AuthorizeSecretUse, FileRewindApplied,
    OpenSessionOptions,
};
use orrery_js::{json, string};
use orrery_model::{
    AgentFileObservedPhase, FileCheckpoint, FileRestore, FileRestoreFile, FileRestoreOutcome, FileRestoreStatus,
    MutationActor, NotRestoredCall, OrreryEvent, OrreryEventPayload, StepFilesRestoreStarted, StepFilesRestored,
    StepFilesRestoredOutcome, StepRun,
};
use orrery_run::orchestrator::SessionFactory;
use serde_json::json;

/// Tool kinds whose calls change no file, or change files only through Claude's edit tools.
const CHECKPOINTED_KINDS: [&str; 5] = ["read", "edit", "search", "fetch", "think"];
const COMMAND_MAX: isize = 200;
const REASON_MAX: isize = 500;

/// The step's tool calls that no checkpoint holds: every call of another kind it recorded (a shell
/// command, an MCP tool, anything Claude Code did not name as an edit or a read). A call that was
/// refused is listed too: whether it ran is not something the log can say for every route, and
/// listing it is the side that never claims a file is restored when it is not.
pub fn uncheckpointed_calls(events: &[OrreryEvent], step_run_id: &str) -> Vec<NotRestoredCall> {
    let mut calls: IndexMap<String, NotRestoredCall> = IndexMap::new();
    let mut anonymous = 0;
    for event in events {
        let OrreryEventPayload::AgentUpdate(payload) = &event.payload else {
            continue;
        };
        let update = &payload.update;
        let kind = update.tool_kind.as_deref();
        if payload.step_run_id != step_run_id
            || update.kind != "tool_call"
            || CHECKPOINTED_KINDS.contains(&kind.unwrap_or("other"))
        {
            continue;
        }
        let key = update.tool_call_id.clone().unwrap_or_else(|| {
            anonymous += 1;
            format!("#{}", anonymous - 1)
        });
        calls.entry(key).or_insert_with(|| NotRestoredCall {
            tool_call_id: update.tool_call_id.clone().filter(|id| !id.is_empty()),
            title: string::slice(update.title.as_deref().unwrap_or("tool call"), 0, Some(COMMAND_MAX)),
            command: (kind == Some("execute"))
                .then(|| command_of(&update.args.as_ref()?.text))
                .flatten(),
        });
    }
    calls.into_values().collect()
}

fn command_of(args: &str) -> Option<String> {
    // A body cut at the log's bound is no longer JSON: no command is claimed from it.
    let parsed = json::parse(args).ok()?;
    let command = string::slice(parsed.get("command")?.as_str()?, 0, Some(COMMAND_MAX));
    Some(command).filter(|command| !command.is_empty())
}

/// What Orrery saw of one file the step's edit tools touched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservedFile {
    /// What it held before the step's first edit of it, when that edit's `before` was recorded.
    pub first: Option<String>,
    /// The last content Orrery saw of it: from an edit's `after`, or from a `before` whose call
    /// never reported; then the file is ours only if that call did not change it.
    pub last: String,
}

/// Every file the step's edit tools touched, by path.
pub fn observed_files(events: &[OrreryEvent], step_run_id: &str) -> IndexMap<String, ObservedFile> {
    let mut files: IndexMap<String, ObservedFile> = IndexMap::new();
    for event in events {
        let OrreryEventPayload::AgentFileObserved(seen) = &event.payload else {
            continue;
        };
        if seen.step_run_id != step_run_id {
            continue;
        }
        files
            .entry(seen.path.clone())
            .and_modify(|file| file.last.clone_from(&seen.digest))
            .or_insert_with(|| ObservedFile {
                first: (seen.phase == AgentFileObservedPhase::Before).then(|| seen.digest.clone()),
                last: seen.digest.clone(),
            });
    }
    files
}

/// Only a regular file's digest, or a file's absence, is something two readings can agree on.
fn comparable(digest: &str) -> bool {
    digest.starts_with("sha256:") || digest == "absent"
}

pub struct StepFileRestoreOptions<'a> {
    pub events: &'a [OrreryEvent],
    /// A step with a `file_checkpoint`.
    pub step: &'a StepRun,
    pub agents: Rc<AgentRegistry>,
    pub session_factory: Rc<dyn SessionFactory>,
    pub authorize_secret_use: Option<AuthorizeSecretUse>,
    /// Who asked, recorded on `step.files.restore.started`.
    pub actor: Option<MutationActor>,
    /// The operator states that nothing else writes the step's files until the restore ends. Orrery
    /// cannot keep other writers out of a workspace; without this, nothing is restored.
    pub exclusive: bool,
    /// Appends one event to the run's log (under the caller's lease).
    pub append: Rc<dyn Fn(OrreryEventPayload) -> LocalBoxFuture<'static, Result<()>>>,
    pub logger: Rc<dyn Logger>,
    pub clock: Rc<dyn Clock>,
}

/// Restore the step's files to its first file checkpoint, when every file Claude Code would put
/// back is still Claude's. A refusal (`outcome: "refused"`) wrote nothing and recorded nothing;
/// any other outcome was recorded. An error before `started` was recorded (the session would not
/// resume, Claude Code did not answer the preview) is returned with nothing written; once it is, an
/// outcome that cannot be recorded leaves the step's restore `started`, never to be repeated.
pub async fn restore_step_files(options: StepFileRestoreOptions<'_>) -> Result<FileRestore> {
    let checkpoint = options
        .step
        .file_checkpoint
        .clone()
        .ok_or_else(|| OrreryError::plain(format!("step {} has no file checkpoint", options.step.id)))?;
    let restore = Restore {
        not_restored: uncheckpointed_calls(options.events, &options.step.id),
        checkpoint,
        options,
    };
    let mut session = None;
    let result = restore.run(&mut session).await;
    if let Some(session) = session
        && let Err(error) = session.close().await
    {
        restore.options.logger.warn(
            "the session opened to restore files did not close cleanly",
            json!({ "error": describe_error(&error).code }),
        );
    }
    result
}

struct Restore<'a> {
    options: StepFileRestoreOptions<'a>,
    checkpoint: FileCheckpoint,
    not_restored: Vec<NotRestoredCall>,
}

impl Restore<'_> {
    fn outcome(&self, outcome: FileRestoreOutcome, files: Vec<FileRestoreFile>) -> FileRestore {
        FileRestore {
            files,
            not_restored: self.not_restored.clone(),
            ..FileRestore::new(outcome, self.checkpoint.clone())
        }
    }

    fn refused(&self, reason: &str, files: Vec<FileRestoreFile>) -> FileRestore {
        FileRestore {
            reason: Some(bounded(reason)),
            ..self.outcome(FileRestoreOutcome::Refused, files)
        }
    }

    /// `opened` receives the session as soon as there is one: whoever calls closes it.
    async fn run(&self, opened: &mut Option<Rc<dyn AgentSession>>) -> Result<FileRestore> {
        let o = &self.options;
        if !o.exclusive {
            return Ok(self.refused(
                "Claude Code puts the files back in place and Orrery cannot keep other writers out of the workspace; restore only when nothing else is editing these files, and say so (exclusive)",
                Vec::new(),
            ));
        }
        // The Orrery session whose turn named the checkpoint, and where it ran.
        let session_id = o.events.iter().find_map(|event| match &event.payload {
            OrreryEventPayload::AgentTurnStarted(turn)
                if turn.step_run_id == o.step.id
                    && turn
                        .file_checkpoint
                        .as_ref()
                        .is_some_and(|c| c.id == self.checkpoint.id) =>
            {
                Some(&turn.session_id)
            }
            _ => None,
        });
        let ran = o.events.iter().find_map(|event| match &event.payload {
            OrreryEventPayload::AgentSessionOpened(ran) if Some(&ran.session_id) == session_id => Some(ran),
            _ => None,
        });
        let Some(ran) = ran else {
            return Ok(self.refused("the run log does not say which session the step ran in", Vec::new()));
        };

        let resolved = o.agents.resolve(&AgentSelector::Id(AgentSelectorId {
            id: ran.agent_id.clone(),
        }))?;
        let host = o.agents.host(&ran.host_id)?;
        if host.spec().r#type() != "local" {
            return Ok(self.refused(
                &format!(
                    "the step ran on host {}, where Orrery cannot read the files to check them",
                    host.id()
                ),
                Vec::new(),
            ));
        }
        let mut agent = (*resolved.agent).clone();
        let agent_id = agent.id.clone();
        agent.mcp_servers = Vec::new();
        // Claude Code's session, resumed and nothing else: no MCP server, nobody to ask, no turn.
        let session = o
            .session_factory
            .open(
                OpenSessionOptions {
                    logger: Some(o.logger.clone()),
                    clock: Some(o.clock.clone()),
                    secrets: Some((*o.agents.secrets()).clone()),
                    authorize_secret_use: o.authorize_secret_use.clone(),
                    resume_session_id: Some(self.checkpoint.session.clone()),
                    require_context_recovery: true,
                    ..OpenSessionOptions::new(host, agent, ran.cwd.clone())
                },
                None,
            )
            .await?;
        let checkpoints = opened.insert(session).file_checkpoints();
        let Some(checkpoints) = checkpoints else {
            return Ok(self.refused(
                &format!("agent {agent_id} does not keep file checkpoints now (claudeCode.fileCheckpoints)"),
                Vec::new(),
            ));
        };
        let preview = checkpoints.preview(&self.checkpoint.id).await?;
        if !preview.can_rewind {
            let reason = preview.error.as_deref();
            return Ok(self.refused(reason.unwrap_or("Claude Code cannot wind these files back"), Vec::new()));
        }
        if preview.files.is_empty() {
            return Ok(self.refused(
                "Claude's edit tools changed no file in this step: nothing to restore",
                Vec::new(),
            ));
        }

        // Every file must still be Claude's: Claude Code winds back all of them or none.
        let observed = observed_files(o.events, &o.step.id);
        let first = check(&preview.files, &observed).await;
        if let Some(reason) = not_ours(&first) {
            return Ok(self.refused(&reason, first));
        }

        // From here on, the outcome is recorded whatever happens; a lost one stays `started`.
        (o.append)(
            StepFilesRestoreStarted {
                actor: o.actor.clone(),
                ..StepFilesRestoreStarted::new(o.step.id.clone(), self.checkpoint.clone(), preview.files.clone())
            }
            .into(),
        )
        .await?;
        // Once more at the handoff, now that the intent is durable: a file changed since the check
        // above withdraws the restore before Claude Code is asked to write anything.
        let handoff = check(&preview.files, &observed).await;
        if let Some(changed) = not_ours(&handoff) {
            let withdrawn = FileRestore {
                reason: Some(bounded(&format!("changed after the restore started: {changed}"))),
                ..self.outcome(FileRestoreOutcome::Withdrawn, handoff)
            };
            self.record(&withdrawn, StepFilesRestoredOutcome::Withdrawn).await?;
            return Ok(withdrawn);
        }

        let (applied, lost) = match checkpoints.rewind(&self.checkpoint.id).await {
            Ok(applied) => (Some(applied), None),
            Err(error) => (None, Some(describe_error(&error).message)),
        };
        let mut files = Vec::new();
        for path in &preview.files {
            let first = observed.get(path).and_then(|file| file.first.as_deref());
            let now = file_digest(path).await;
            let restored = first.is_some_and(|first| comparable(first) && now == first);
            files.push(FileRestoreFile {
                path: path.clone(),
                status: if restored {
                    FileRestoreStatus::Restored
                } else {
                    FileRestoreStatus::Unconfirmed
                },
            });
        }
        let outcome = outcome_of(&files, applied.as_ref(), untouched(&preview.files, &observed).await);
        let reason = match &applied {
            Some(applied) if !applied.can_rewind => applied.error.clone(),
            _ => lost,
        };
        let result = FileRestore {
            skipped_links: applied.and_then(|applied| applied.skipped_links),
            reason: reason
                .filter(|reason| !reason.is_empty())
                .map(|reason| bounded(&reason)),
            ..self.outcome(outcome.0, files)
        };
        self.record(&result, outcome.1).await?;
        Ok(result)
    }

    async fn record(&self, restore: &FileRestore, outcome: StepFilesRestoredOutcome) -> Result<()> {
        let restored = StepFilesRestored {
            files: restore.files.clone(),
            skipped_links: restore.skipped_links,
            not_restored: restore.not_restored.clone(),
            reason: restore.reason.clone(),
            ..StepFilesRestored::new(outcome, restore.checkpoint.clone(), self.options.step.id.clone())
        };
        (self.options.append)(restored.into()).await
    }
}

fn bounded(reason: &str) -> String {
    string::slice(reason, 0, Some(REASON_MAX))
}

async fn check(paths: &[String], observed: &IndexMap<String, ObservedFile>) -> Vec<FileRestoreFile> {
    let mut checked = Vec::new();
    for path in paths {
        let now = file_digest(path).await;
        let status = match observed.get(path) {
            None => FileRestoreStatus::Unobserved,
            Some(seen) if comparable(&now) && now == seen.last => FileRestoreStatus::Ours,
            Some(_) => FileRestoreStatus::Changed,
        };
        checked.push(FileRestoreFile {
            path: path.clone(),
            status,
        });
    }
    checked
}

/// Why these files may not be wound back; `None` when every one is as Claude's last edit left it.
fn not_ours(checked: &[FileRestoreFile]) -> Option<String> {
    let n = checked
        .iter()
        .filter(|file| file.status != FileRestoreStatus::Ours)
        .count();
    let (are, them) = if n == 1 { ("is", "it") } else { ("are", "them") };
    (n > 0).then(|| {
        format!(
            "{n} of the files Claude Code would put back {are} not as Claude's last edit left {them}; nothing was restored, so no later change is lost"
        )
    })
}

/// Whether every file still holds what Claude's last edit left.
async fn untouched(paths: &[String], observed: &IndexMap<String, ObservedFile>) -> bool {
    for path in paths {
        let now = file_digest(path).await;
        if observed.get(path).is_none_or(|seen| seen.last != now) {
            return false;
        }
    }
    true
}

/// The outcome of a rewind that was asked for, as the caller's answer and as the log names it.
fn outcome_of(
    files: &[FileRestoreFile],
    applied: Option<&FileRewindApplied>,
    untouched: bool,
) -> (FileRestoreOutcome, StepFilesRestoredOutcome) {
    let is = |status: FileRestoreStatus| move |file: &FileRestoreFile| file.status == status;
    if files.iter().all(is(FileRestoreStatus::Restored)) {
        return (FileRestoreOutcome::Restored, StepFilesRestoredOutcome::Restored);
    }
    match applied {
        Some(applied) if !applied.can_rewind && untouched => {
            (FileRestoreOutcome::Failed, StepFilesRestoredOutcome::Failed)
        }
        Some(applied) if applied.can_rewind && !files.iter().all(is(FileRestoreStatus::Unconfirmed)) => {
            (FileRestoreOutcome::Partial, StepFilesRestoredOutcome::Partial)
        }
        _ => (FileRestoreOutcome::Uncertain, StepFilesRestoredOutcome::Uncertain),
    }
}
