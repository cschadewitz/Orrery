//! The `address-feedback` workflow's command, snapshot and candidate nodes (#1852, #453; experimental
//! flag `feedback-triggers`). Design: docs/feedback-triggers.md, "Execution".
//!
//! - `custom:feedback-commands` runs the binding's own `prepare` or `verify` vectors as command
//!   steps (`run_command_step`, #1180), one after another. The vectors come from the binding the run
//!   was admitted under, never from the workflow, the run's vars or the feedback. Each runs under
//!   the trusted-step grant ([`FeedbackTrustedCommand`], `CommandOptions::trusted_step`): right before
//!   it runs, the binding is read again through the run as admitted, at the same revision, naming
//!   exactly that argv. No standing allow rule runs it, and a deny in the agent's policy still wins.
//!   A verify command that exits non-zero is a result, not a failure: its output is recorded, the
//!   rest are skipped, and the report says verify did not pass. A command that is refused, or a
//!   prepare that fails, fails the step.
//! - `custom:feedback-snapshot` runs after the agent: it captures what the checkout holds as an
//!   immutable git tree (a private index, no hook, fsmonitor or filter driver, the agent's answer
//!   left out) on exactly the batch's head, and records it. A moved HEAD is refused: the agent
//!   never commits.
//! - Verify never runs in the agent's checkout. Trusted code makes a fresh checkout of exactly the
//!   snapshot's tree on the batch's head, beside the run's own ([`feedback_verify_checkout`], not one
//!   of the agent's own writable roots), runs the binding's `prepare` there again (its outputs are
//!   scratch, in ignored files), then each verify vector in a session of its own in that checkout. Each
//!   check's grant also requires that checkout to hold exactly the snapshot (HEAD and tree) just
//!   before it runs, and its receipt records its exact `argv`, that `tree`, its `exitCode` and the
//!   tree the checkout held after it (`treeAfter`). A check that changed the files it checked fails
//!   the step. The checkout is removed afterwards; a retry makes it again.
//! - `custom:feedback-candidate` makes the candidate from the snapshot, never from the checkout as
//!   it is later: when every verify vector passed on exactly the snapshot's tree, it writes a commit
//!   of that tree on the batch's head with `git commit-tree`, a fixed identity, the snapshot's
//!   recorded time and trailers naming the batch and the run. Everything it is made of is in the
//!   daemon's own durable run record (the snapshot artifact), so a retry after a crash makes the
//!   very same commit again rather than recognising one by its labels. The commit is pinned under
//!   `refs/orrery/feedback/<run>/candidate`, created only if absent: a ref already there for any
//!   other commit is refused, never adopted. It records the candidate, its tree and parent as the
//!   `feedback-candidate` artifact (`v: 2`), or `candidate: null` with the reason. HEAD, the index
//!   and the working tree are never changed.
//!
//! **Input-bound (`assurance: "input-bound"`, #2150), where the host can bind verify inputs**
//! (`AddressFeedbackSource::verify_isolation`) and the snapshot holds no submodule: verify does not use
//! that checkout. `verify_bound` writes the snapshot's tree by object id into `<checkout>.verify/work`
//! and proves it file by file, runs prepare there in a namespace of its own (writable, no network),
//! proves the tracked files again and digests the whole directory, has a probe show that a verify
//! command's namespace holds it read-only with separate scratch, and runs each verify vector there
//! read-only through the session's decision with its own runner (`verify_inputs`). A receipt
//! records those inputs ([`FeedbackVerifyInputs`]) and says `input-bound` only when that runner ran
//! the check once, saw the exit code the session reported, and the directory's digest did not
//! change; anything else fails the step. The candidate says `input-bound` only when the verify step
//! and every receipt do, on the same inputs of its tree. The host's system roots are named, not
//! digested.
//!
//! **Provisional, not proof (`assurance: "provisional"`), everywhere else.** Every receipt and
//! every candidate of the checkout path says so, and it is not usable for publication. The verify
//! checkout is writable while the commands run; ignored files they read (prepare's outputs among
//! them) are not bound; and a tree that is the same before and after a command does not show what
//! the command actually read (it may read outside the checkout, or write and put back). A receipt
//! shows only that the command ran in a fresh checkout of the snapshot, isolated from the agent's
//! checkout, with that exit code, and left the tracked files as they were. The candidate artifact
//! is at `v: 2` because of this: a reader that knows only `v: 1` refuses it (C6b's evidence reader
//! then holds the push, `no-candidate`), and a publisher must refuse a provisional candidate. The
//! verify checkout is out of reach of the agent's own sandbox only while no writable root the
//! agent's configuration names contains it. Experimental, not a certified guard.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::node_path;
use orrery_base::{AbortSignal, ErrorCode, ExecFile, Json, JsonObject, LocalBoxFuture, OrreryError, Result, json};
use orrery_contracts::agents::{TrustedCommandExecutor, TrustedCommandOutput};
use orrery_engine::executors::agent_step::{
    AgentTurnOutcome, CommandReceipt, CommandStepSpec, TrustedCommand, run_command_step,
};
use orrery_engine::workspace::owned_root_worktree::{CONTAINED, no_filters};
use orrery_js::{date, json as js, regexp, string};
use orrery_model::{
    AgentSelector, Artifact, CompletionPolicy, CompletionPolicyMode, FeedbackBatch, FeedbackBinding,
    FeedbackReasonCode, StepCommand, StepRun, StepStatus, Workspace,
};
use orrery_run::step::{NodeExecutor, NodeExecutorRegistry, StepContext, StepEffect, StepError, StepOutcome};
use orrery_schema::Parse as _;
use orrery_sys::fs::{self, RmOptions};
use orrery_sys::os;
use serde::Serialize;

use crate::address_feedback::{
    AdmittedFeedbackRun, BoundSource, FEEDBACK_PREPARE_KIND, FEEDBACK_REPORT_KIND, FEEDBACK_VERIFY_KIND,
    FEEDBACK_VERIFY_NODE, admitted_feedback_run, completed, feedback_verify_receipt_name, record_json, record_spec,
    refused_feedback_step, required_input,
};
pub use crate::generated::triggers_address_feedback_candidate::{FeedbackSnapshot, FeedbackVerifyInputs};
use crate::generated::triggers_address_feedback_candidate::{NodeFields, NodeFieldsVectors};
use crate::publish::gates::FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE;
use crate::publish::git_publisher::own_path;
use crate::trusted_command::{FeedbackAdmittedBinding, FeedbackCommandRole, FeedbackTrustedCommand};
use crate::verify_inputs::{
    FeedbackIsolatedCommand, FeedbackTreeGit, FeedbackVerifyIsolation, TreeProof, digest_feedback_work,
    feedback_isolated_env, feedback_tree_bindable, materialize_feedback_tree, prepare_feedback_scratch,
    probe_feedback_verify_isolation, prove_feedback_tree, run_feedback_isolated,
};

/// The artifact kind of the snapshot `custom:feedback-snapshot` records.
pub const FEEDBACK_SNAPSHOT_KIND: &str = "feedback-snapshot";
/// The workflow node that takes the snapshot; only its record counts.
pub const FEEDBACK_SNAPSHOT_NODE: &str = "snapshot";
/// The artifact kind of the candidate record `custom:feedback-candidate` writes.
pub const FEEDBACK_CANDIDATE_KIND: &str = "feedback-candidate";

pub const FEEDBACK_COMMANDS_TYPE: &str = "custom:feedback-commands";
pub const FEEDBACK_SNAPSHOT_TYPE: &str = "custom:feedback-snapshot";
pub const FEEDBACK_CANDIDATE_TYPE: &str = "custom:feedback-candidate";

/// Where the agent's outcome deliverable is written in the checkout; never committed.
pub fn feedback_outcome_dir(run_id: &str) -> String {
    format!(".orrery/work/feedback/{run_id}")
}

/// Where a run's verify checkout is made: beside the run's own checkout (`<checkout>.verify`), in
/// the daemon's worktree root, never inside the checkout or a temporary directory the agent may write.
pub fn feedback_verify_checkout(checkout: &str) -> String {
    format!("{checkout}.verify")
}

/// The ref a run's candidate commit is pinned under, so it stays reachable for the publisher.
pub fn feedback_candidate_ref(run_id: &str) -> String {
    format!("refs/orrery/feedback/{run_id}/candidate")
}

/// The fixed identity every candidate commit is authored and committed as.
pub const FEEDBACK_COMMIT_NAME: &str = "Orrery feedback";
pub const FEEDBACK_COMMIT_EMAIL: &str = "orrery-feedback@users.noreply.invalid";
/// The trailers that name a candidate's batch and run.
pub const FEEDBACK_BATCH_TRAILER: &str = "Orrery-Feedback-Batch";
pub const FEEDBACK_RUN_TRAILER: &str = "Orrery-Run";

/// What a verify receipt of the checkout path, and a candidate made from such receipts,
/// establishes: `provisional`, never proof of the inputs a check read, and never enough to publish
/// (see the module comment).
pub const FEEDBACK_VERIFY_ASSURANCE: &str = "provisional";
/// What a receipt says when its check ran on independently bound inputs (#2150): the publication
/// gates' `FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE`. Only the bound verify path records it.
pub const FEEDBACK_BOUND_VERIFY_ASSURANCE: &str = FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE;

/// The part of a verify check's receipt that this module records: the `feedback-verify` artifact its
/// command step records (`verify-1`, `verify-2`, ... in the binding's order), which has the
/// command's exit code and output too.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct FeedbackVerifyCheck<'a> {
    /// The exact argv that ran.
    argv: &'a [String],
    /// The tree the verify checkout held, on the batch's head, just before the command ran: the snapshot's.
    tree: &'a str,
    /// The tree it held once the command exited; null when it could not be read.
    tree_after: Option<&'a str>,
    /// `provisional`: not proof of the inputs the command read, and not usable for publication.
    /// `input-bound`: it ran on exactly `inputs`, read-only (the bound path, #2150).
    assurance: &'static str,
    /// Set with `input-bound` only.
    #[serde(skip_serializing_if = "Option::is_none")]
    inputs: Option<&'a FeedbackVerifyInputs>,
}

impl FeedbackVerifyCheck<'_> {
    fn fields(&self) -> JsonObject {
        let Json::Object(fields) = js::to_value(self) else {
            unreachable!("a struct is written as an object");
        };
        fields
    }
}

/// The `feedback-candidate` artifact's data. `v: 2`: the candidate is provisional (`assurance`), so a
/// reader that knows only `v: 1` must refuse it rather than publish it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackCandidate {
    /// 2.
    pub v: i64,
    pub batch_id: String,
    pub run_id: String,
    /// The parent every candidate has: the batch's head.
    pub parent: String,
    /// The snapshot's tree: what verify checked and what the candidate holds.
    pub tree: String,
    /// The commit to publish, or null when there is none (`reason` says why).
    pub candidate: Option<String>,
    /// `no-candidate`, `verify-failed` or `candidate-mismatch`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<FeedbackReasonCode>,
    /// `input-bound` only when every receipt is, on the same inputs of this tree; otherwise
    /// `provisional`, and this candidate is not publishable.
    pub assurance: &'static str,
}

fn refuse(message: impl AsRef<str>) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message)
}

fn failed(error: StepError) -> StepOutcome {
    StepOutcome::Failed {
        error,
        retryable: false,
        effect: None,
    }
}

fn run_state(message: impl Into<String>, details: Json) -> StepOutcome {
    StepOutcome::failed(ErrorCode::RunState, message).with_details(details)
}

/// The outcome of a node that refused, or failed, in work that is safe to repeat.
fn repeatable(error: &OrreryError) -> StepOutcome {
    refused_feedback_step(error).with_effect(StepEffect::Repeatable)
}

fn prepare_vectors(binding: &FeedbackBinding) -> &[Vec<String>] {
    binding.prepare.as_slice()
}

fn is_git_object(value: &str) -> bool {
    regexp!("^[a-f0-9]{40,64}$").test(value)
}

#[derive(Clone, Copy, Default)]
struct GitOptions<'a> {
    filters: &'a [String],
    index: Option<&'a str>,
    /// The author's and the committer's date.
    date: Option<&'a str>,
}

/// Git in a checkout: no hook, fsmonitor, submodule recursion, prompt or user configuration.
async fn git(cwd: &str, args: &[&str], options: GitOptions<'_>) -> Result<String> {
    const SETTINGS: [&str; 6] = [
        "-c",
        "commit.gpgSign=false",
        "-c",
        "core.autocrlf=false",
        "-c",
        "core.fsync=committed",
    ];
    let filters = options.filters.iter().map(String::as_str);
    let args = CONTAINED
        .into_iter()
        .chain(SETTINGS)
        .chain(filters)
        .chain(args.iter().copied());
    let mut run = ExecFile::new("git", args)
        .cwd(cwd)
        .clear_env()
        .timeout(Duration::from_secs(120))
        .max_buffer(16 * 1024 * 1024);
    if let Some(path) = own_path() {
        run = run.env("PATH", path);
    }
    for (name, value) in [
        ("LANG", "C"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_AUTHOR_NAME", FEEDBACK_COMMIT_NAME),
        ("GIT_AUTHOR_EMAIL", FEEDBACK_COMMIT_EMAIL),
        ("GIT_COMMITTER_NAME", FEEDBACK_COMMIT_NAME),
        ("GIT_COMMITTER_EMAIL", FEEDBACK_COMMIT_EMAIL),
    ] {
        run = run.env(name, value);
    }
    if let Some(index) = options.index {
        run = run.env("GIT_INDEX_FILE", index);
    }
    if let Some(date) = options.date {
        run = run.env("GIT_AUTHOR_DATE", date).env("GIT_COMMITTER_DATE", date);
    }
    Ok(string::trim(&run.run().await?.stdout).to_owned())
}

async fn head_of(cwd: &str) -> Result<String> {
    let args = ["rev-parse", "--verify", "--end-of-options", "HEAD^{commit}"];
    git(cwd, &args, GitOptions::default()).await
}

/// The tree a checkout holds now, on `parent`: every file git tracks or would add, the agent's
/// answer left out, staged in a private index (the checkout's own index is not read or changed).
async fn checkout_tree(run_id: &str, parent: &str, cwd: &str) -> Result<String> {
    let dir = fs::mkdtemp(node_path::join(&[&os::tmpdir(), "orrery-feedback-index-"]))
        .await
        .map_err(OrreryError::foreign)?;
    let index = node_path::join(&[&dir, "index"]);
    let read = async {
        let filters = no_filters(cwd).await?;
        let options = GitOptions {
            filters: &filters,
            index: Some(&index),
            date: None,
        };
        let tree = format!("{parent}^{{tree}}");
        git(cwd, &["read-tree", "--end-of-options", &tree], options).await?;
        let answer = format!(":(exclude,top){}", feedback_outcome_dir(run_id));
        git(cwd, &["add", "--all", "--", ".", &answer], options).await?;
        git(cwd, &["write-tree"], options).await
    };
    let tree = read.await;
    remove(&dir).await?;
    tree
}

async fn remove(dir: &str) -> Result<()> {
    fs::rm(dir, RmOptions::all()).await.map_err(OrreryError::foreign)
}

/// Whether a checkout is exactly `snapshot`: HEAD on its parent and the same tree.
async fn holds(snapshot: &FeedbackSnapshot, cwd: &str) -> Result<bool> {
    Ok(head_of(cwd).await? == snapshot.parent
        && checkout_tree(&snapshot.run_id, &snapshot.parent, cwd).await? == snapshot.tree)
}

/// Remove the run's verify checkout, and its registration in the run's own, if there is one.
async fn drop_verify_checkout(checkout: &str, dir: &str) -> Result<()> {
    let args = ["worktree", "remove", "--force", "--force", "--end-of-options", dir];
    // It fails where there is no such checkout.
    let _ = git(checkout, &args, GitOptions::default()).await;
    remove(dir).await
}

/// A fresh checkout of exactly `snapshot` (HEAD detached on its parent, the index and files its
/// tree) beside the run's own, made by trusted code with no hook, fsmonitor or filter driver. A
/// leftover from an earlier attempt is removed first, never reused.
async fn make_verify_checkout(checkout: &str, snapshot: &FeedbackSnapshot) -> Result<String> {
    let dir = feedback_verify_checkout(checkout);
    drop_verify_checkout(checkout, &dir).await?;
    let filters = no_filters(checkout).await?;
    let options = GitOptions {
        filters: &filters,
        ..GitOptions::default()
    };
    let add = [
        "worktree",
        "add",
        "--force",
        "--detach",
        "--no-checkout",
        "--end-of-options",
    ];
    git(checkout, &[&add[..], &[&dir, &snapshot.parent]].concat(), options).await?;
    let read = ["read-tree", "--reset", "-u", "--end-of-options", &snapshot.tree];
    git(&dir, &read, options).await?;
    if !holds(snapshot, &dir).await? {
        return Err(refuse("the verify checkout does not hold the snapshot"));
    }
    Ok(dir)
}

fn own_checkout(ctx: &dyn StepContext) -> Result<()> {
    let root = ctx.workspace().root_provisioning.as_ref();
    if root.is_none_or(|root| root.run_id != ctx.run().id) {
        return Err(refuse("the run has no checkout of its own"));
    }
    Ok(())
}

/// The one completed step of `node_id` in this run, not reused from another run; `None` if none.
fn completed_step(ctx: &dyn StepContext, node_id: &str) -> Result<Option<StepRun>> {
    let state = ctx.run().state.borrow();
    let is_done = |step: &&StepRun| step.node_id == node_id && step.status == StepStatus::Completed;
    let mut steps = state.steps.values().filter(is_done);
    let (first, second) = (steps.next(), steps.next());
    if second.is_some() || first.is_some_and(|step| step.reused_from.is_some()) {
        return Err(refuse(format!(
            "the run's '{node_id}' step did not complete exactly once here"
        )));
    }
    Ok(first.cloned())
}

/// The snapshot this run's snapshot step recorded for `batch`, from the run's own record.
fn snapshot_of(ctx: &dyn StepContext, batch: &FeedbackBatch) -> Result<(FeedbackSnapshot, Artifact)> {
    let step = completed_step(ctx, FEEDBACK_SNAPSHOT_NODE)?;
    let own = || {
        let step = step?;
        let [id] = &step.result?.artifact_ids[..] else {
            return None;
        };
        let artifact = ctx.run().state.borrow().artifacts.get(id)?.clone();
        let is_own = artifact.kind == FEEDBACK_SNAPSHOT_KIND
            && artifact.produced_by.run_id == ctx.run().id
            && artifact.produced_by.step_run_id.as_ref() == Some(&step.id);
        let snapshot = FeedbackSnapshot::parse(&js::to_value(&artifact.data)).ok()?;
        let is_batchs =
            snapshot.batch_id == batch.batch_id && snapshot.run_id == ctx.run().id && snapshot.parent == batch.head_sha;
        (is_own && is_batchs).then_some((snapshot, artifact))
    };
    own().ok_or_else(|| refuse("the run has no snapshot of its own for its batch"))
}

/// Git over the run's repository for `verify_inputs`, with its filter drivers off.
struct TreeGit {
    checkout: String,
    filters: Vec<String>,
}

impl TreeGit {
    async fn over(checkout: &str) -> Result<Self> {
        Ok(TreeGit {
            checkout: checkout.to_owned(),
            filters: no_filters(checkout).await?,
        })
    }
}

#[async_trait(?Send)]
impl FeedbackTreeGit for TreeGit {
    async fn git(&self, args: &[&str], index: Option<&str>) -> Result<String> {
        let options = GitOptions {
            filters: &self.filters,
            index,
            date: None,
        };
        git(&self.checkout, args, options).await
    }
}

/// The runner for one command on the bound work directory, and its own record: it runs at most
/// once, and it knows whether it did and what exit code it saw (the session's report of the
/// command is held to it).
struct BoundRunner {
    isolation: Rc<FeedbackVerifyIsolation>,
    command: FeedbackIsolatedCommand,
    runs: Cell<u32>,
    exit_code: Cell<Option<i64>>,
}

impl BoundRunner {
    fn new(isolation: &Rc<FeedbackVerifyIsolation>, work: &str, writable: bool, argv: &[String]) -> Rc<Self> {
        Rc::new(BoundRunner {
            isolation: isolation.clone(),
            command: FeedbackIsolatedCommand {
                work: work.to_owned(),
                writable,
                argv: argv.to_vec(),
                env: Some(feedback_isolated_env()),
                signal: None,
                timeout_ms: None,
            },
            runs: Cell::new(0),
            exit_code: Cell::new(None),
        })
    }
}

#[async_trait(?Send)]
impl TrustedCommandExecutor for BoundRunner {
    async fn run(&self, signal: Option<AbortSignal>, timeout_ms: Option<i64>) -> Result<TrustedCommandOutput> {
        if self.runs.replace(self.runs.get() + 1) > 0 {
            return Err(refuse("a bound command runs only once"));
        }
        let command = FeedbackIsolatedCommand {
            signal,
            timeout_ms,
            ..self.command.clone()
        };
        let result = run_feedback_isolated(&self.isolation, command).await?;
        self.exit_code.set(Some(result.exit_code));
        Ok(TrustedCommandOutput {
            exit_code: result.exit_code,
            stdout: result.stdout,
            stderr: result.stderr,
        })
    }
}

/// How a command step that recorded its command's result ended.
struct Checked {
    /// The receipt.
    artifact_id: String,
    /// The exit code the session reported.
    exit_code: Option<i64>,
}

/// The receipt of a check that ran and exited. Anything else (refused, a store error) fails the
/// step, and a command that may have changed the checkout is not run again.
fn checked(ran: AgentTurnOutcome) -> std::result::Result<Checked, Box<StepOutcome>> {
    let no_receipt = || Box::new(run_state("a verify check recorded no receipt", json!({})));
    match ran {
        AgentTurnOutcome::Completed { artifacts, .. } => {
            let artifact = artifacts.into_iter().next().ok_or_else(no_receipt)?;
            Ok(Checked {
                artifact_id: artifact.id,
                exit_code: Some(0),
            })
        }
        AgentTurnOutcome::Failed { error, .. } => {
            let detail = |name: &str| error.details.as_ref()?.get(name);
            let artifact_id = detail("artifactId").and_then(Json::as_str).map(str::to_owned);
            let Some(artifact_id) = artifact_id.filter(|_| error.code.as_str() == "COMMAND_FAILED") else {
                return Err(Box::new(failed(error)));
            };
            let exit_code = detail("exitCode").and_then(Json::as_i64);
            Ok(Checked { artifact_id, exit_code })
        }
    }
}

type Check = Rc<dyn Fn() -> LocalBoxFuture<'static, bool>>;

/// `custom:feedback-commands` for one admitted run.
struct Commands {
    ctx: Rc<dyn StepContext>,
    source: BoundSource,
    binding: FeedbackBinding,
    agent: AgentSelector,
}

/// Where and how a command runs, when that is not in the run's own checkout as any command step.
#[derive(Default)]
struct Place {
    workspace: Option<Workspace>,
    /// Checked again just before the command does.
    also: Option<Check>,
    run: Option<Rc<dyn TrustedCommandExecutor>>,
    receipt: Option<CommandReceipt>,
}

impl Commands {
    fn checkout(&self) -> &str {
        &self.ctx.workspace().cwd
    }

    /// The run's workspace at another directory.
    fn workspace_at(&self, cwd: &str) -> Workspace {
        Workspace {
            cwd: cwd.to_owned(),
            ..self.ctx.workspace().clone()
        }
    }

    /// Per run, per command: the binding read again through the run as admitted, at the same
    /// revision, naming exactly this argv (B3's trusted-step grant), and `also` when given.
    fn trusted(&self, role: FeedbackCommandRole, argv: &[String], place: &Place) -> TrustedCommand {
        let admitted = FeedbackAdmittedBinding {
            binding_id: self.binding.binding_id.clone(),
            binding_revision: self.binding.revision,
        };
        let (ctx, source) = (self.ctx.clone(), self.source.clone());
        let read_binding = Rc::new(move || {
            let (ctx, source) = (ctx.clone(), source.clone());
            let read = async move { Ok(Some(admitted_feedback_run(&*ctx, &source).await?.binding)) };
            Box::pin(read) as LocalBoxFuture<'static, _>
        });
        let grant = FeedbackTrustedCommand::new(admitted, role, argv.to_vec(), read_binding);
        let (source, also) = (grant.source.clone(), place.also.clone());
        let confirm = Rc::new(move || {
            let (grant, also) = (grant.clone(), also.clone());
            let confirm = async move {
                Ok(grant.confirm().await?
                    && match also {
                        Some(also) => also().await,
                        None => true,
                    })
            };
            Box::pin(confirm) as LocalBoxFuture<'static, _>
        });
        TrustedCommand {
            source,
            confirm,
            run: place.run.clone(),
        }
    }

    async fn run(
        &self,
        role: FeedbackCommandRole,
        argv: &[String],
        name: String,
        place: Place,
    ) -> Result<AgentTurnOutcome> {
        let kind = match role {
            FeedbackCommandRole::Prepare => FEEDBACK_PREPARE_KIND,
            FeedbackCommandRole::Verify => FEEDBACK_VERIFY_KIND,
        };
        let command = StepCommand {
            run: argv.to_vec(),
            kind: kind.to_owned(),
            name: Some(name),
        };
        let completion = CompletionPolicy {
            mode: CompletionPolicyMode::TurnEnd,
            max_follow_ups: 0,
            max_attempts: 1,
            timeout_ms: None,
        };
        let spec = CommandStepSpec {
            trusted: Some(self.trusted(role, argv, &place)),
            workspace: place.workspace,
            receipt: place.receipt,
            ..CommandStepSpec::new(self.agent.clone(), command, completion)
        };
        run_command_step(&self.ctx, spec).await
    }

    /// Prepare, in the run's own checkout before the agent.
    async fn prepare(&self) -> Result<StepOutcome> {
        let mut artifact_ids = Vec::new();
        for (index, argv) in prepare_vectors(&self.binding).iter().enumerate() {
            let name = format!("prepare-{}", index + 1);
            match self
                .run(FeedbackCommandRole::Prepare, argv, name, Place::default())
                .await?
            {
                AgentTurnOutcome::Completed { artifacts, .. } => {
                    artifact_ids.extend(artifacts.into_iter().map(|artifact| artifact.id));
                }
                // A command that ran may have changed the checkout, so a failed one is not run again.
                AgentTurnOutcome::Failed { error, .. } => return Ok(failed(error)),
            }
        }
        let data = json!({ "ran": artifact_ids.len(), "passed": true });
        Ok(completed(artifact_ids, data))
    }

    /// Verify on bound inputs where this host can bind them (#2150), and the tree can be; otherwise
    /// in a fresh checkout of exactly the snapshot, never in the agent's: provisional.
    async fn verify(&self, snapshot: &FeedbackSnapshot) -> Result<StepOutcome> {
        let isolation = self.source.as_ref().and_then(|source| source.verify_isolation());
        if let Some(isolation) = isolation
            && let Ok(git) = TreeGit::over(self.checkout()).await
            && feedback_tree_bindable(&git, &snapshot.tree).await
        {
            return self.verify_bound(&isolation, &git, snapshot).await;
        }
        let dir = match make_verify_checkout(self.checkout(), snapshot).await {
            Ok(dir) => dir,
            Err(error) => return Ok(repeatable(&error)),
        };
        let outcome = self.verify_in(&dir, snapshot).await;
        drop_verify_checkout(self.checkout(), &dir).await?;
        outcome
    }

    async fn verify_in(&self, dir: &str, snapshot: &FeedbackSnapshot) -> Result<StepOutcome> {
        let workspace = self.workspace_at(dir);
        for (index, argv) in prepare_vectors(&self.binding).iter().enumerate() {
            let place = Place {
                workspace: Some(workspace.clone()),
                ..Place::default()
            };
            let name = format!("verify-prepare-{}", index + 1);
            if let AgentTurnOutcome::Failed { error, .. } =
                self.run(FeedbackCommandRole::Prepare, argv, name, place).await?
            {
                return Ok(failed(error));
            }
        }
        let intact: Check = {
            let (snapshot, dir) = (snapshot.clone(), dir.to_owned());
            Rc::new(move || {
                let (snapshot, dir) = (snapshot.clone(), dir.clone());
                Box::pin(async move { holds(&snapshot, &dir).await.unwrap_or(false) })
            })
        };
        let tree = &snapshot.tree;
        let data = |ran: usize, passed: bool| json!({ "ran": ran, "passed": passed, "tree": tree, "assurance": FEEDBACK_VERIFY_ASSURANCE });
        let mut artifact_ids = Vec::new();
        for (index, argv) in self.binding.verify.iter().enumerate() {
            let tree_after: Rc<RefCell<Option<String>>> = Rc::default();
            let receipt: CommandReceipt = {
                let (snapshot, dir) = (snapshot.clone(), dir.to_owned());
                let (argv, tree_after) = (argv.clone(), tree_after.clone());
                Rc::new(move || {
                    let (snapshot, dir) = (snapshot.clone(), dir.clone());
                    let (argv, tree_after) = (argv.clone(), tree_after.clone());
                    Box::pin(async move {
                        let after = checkout_tree(&snapshot.run_id, &snapshot.parent, &dir).await.ok();
                        let receipt = FeedbackVerifyCheck {
                            argv: &argv,
                            tree: &snapshot.tree,
                            tree_after: after.as_deref(),
                            assurance: FEEDBACK_VERIFY_ASSURANCE,
                            inputs: None,
                        };
                        let fields = receipt.fields();
                        *tree_after.borrow_mut() = after;
                        Ok(fields)
                    })
                })
            };
            let place = Place {
                workspace: Some(workspace.clone()),
                // It runs only on exactly the snapshot: checked again just before the command does.
                also: Some(intact.clone()),
                run: None,
                receipt: Some(receipt),
            };
            let name = feedback_verify_receipt_name(index);
            let ran = self.run(FeedbackCommandRole::Verify, argv, name, place).await?;
            let Checked { artifact_id, exit_code } = match checked(ran) {
                Ok(checked) => checked,
                Err(outcome) => return Ok(*outcome),
            };
            artifact_ids.push(artifact_id.clone());
            // A check that changed the files it checked leaves the next one nothing verified to run on.
            let tree_after = tree_after.take();
            if tree_after.as_ref() != Some(tree) {
                return Ok(run_state(
                    format!("verify check {} changed the snapshot it checked", index + 1),
                    json!({ "artifactId": artifact_id, "tree": tree, "treeAfter": tree_after }),
                ));
            }
            // A verify command that exited non-zero is the answer "verify did not pass".
            if exit_code != Some(0) {
                return Ok(completed(artifact_ids, data(index + 1, false)));
            }
        }
        let ran = artifact_ids.len();
        Ok(completed(artifact_ids, data(ran, true)))
    }

    /// Verify on bound inputs (#2150; see `verify_inputs`): the snapshot's tree written by object id
    /// into `<checkout>.verify/work` and proved; prepare run there (writable, no network) and the
    /// tracked files proved again; the whole directory digested; a probe showing a verify command's
    /// namespace holds it read-only; then each verify vector run there read-only, through the
    /// session's decision with this code's own runner. A check's receipt is `input-bound` only when
    /// that runner ran it once and saw the exit code the session reported, and the work directory's
    /// digest is unchanged after it. Anything else fails the step; nothing falls back to provisional
    /// once this path has begun.
    async fn verify_bound(
        &self,
        isolation: &Rc<FeedbackVerifyIsolation>,
        git: &TreeGit,
        snapshot: &FeedbackSnapshot,
    ) -> Result<StepOutcome> {
        let base = feedback_verify_checkout(self.checkout());
        let work = node_path::join(&[&base, "work"]);
        let write = async {
            drop_verify_checkout(self.checkout(), &base).await?;
            fs::mkdir_mode(&base, 0o700).await.map_err(OrreryError::foreign)?;
            materialize_feedback_tree(git, &snapshot.tree, &work).await
        };
        let outcome = match write.await {
            Ok(()) => self.verify_at(isolation, git, snapshot, &work).await,
            Err(error) => Ok(repeatable(&error)),
        };
        drop_verify_checkout(self.checkout(), &base).await?;
        outcome
    }

    async fn verify_at(
        &self,
        isolation: &Rc<FeedbackVerifyIsolation>,
        git: &TreeGit,
        snapshot: &FeedbackSnapshot,
        work: &str,
    ) -> Result<StepOutcome> {
        let workspace = self.workspace_at(work);
        for (index, argv) in prepare_vectors(&self.binding).iter().enumerate() {
            let bound = BoundRunner::new(isolation, work, true, argv);
            let place = Place {
                workspace: Some(workspace.clone()),
                run: Some(bound.clone()),
                ..Place::default()
            };
            let name = format!("verify-prepare-{}", index + 1);
            if let AgentTurnOutcome::Failed { error, .. } =
                self.run(FeedbackCommandRole::Prepare, argv, name, place).await?
            {
                return Ok(failed(error));
            }
            if bound.runs.get() != 1 || bound.exit_code.get() != Some(0) {
                return Ok(run_state(
                    "a prepare command did not run on the bound verify inputs",
                    json!({}),
                ));
            }
        }
        let inputs = match self.bound_inputs(isolation, git, snapshot, work).await {
            Ok(inputs) => Rc::new(inputs),
            Err(error) => return Ok(refused_feedback_step(&error)),
        };
        let tree = &snapshot.tree;
        let data = |ran: usize, passed: bool| {
            json!({
                "ran": ran,
                "passed": passed,
                "tree": tree,
                "assurance": FEEDBACK_BOUND_VERIFY_ASSURANCE,
                "inputs": js::to_value(&*inputs),
            })
        };
        let mut artifact_ids = Vec::new();
        for (index, argv) in self.binding.verify.iter().enumerate() {
            let bound = BoundRunner::new(isolation, work, false, argv);
            let unchanged = Rc::new(Cell::new(false));
            let receipt: CommandReceipt = {
                let (inputs, work) = (inputs.clone(), work.to_owned());
                let (bound, unchanged) = (bound.clone(), unchanged.clone());
                Rc::new(move || {
                    let (inputs, work) = (inputs.clone(), work.clone());
                    let (bound, unchanged) = (bound.clone(), unchanged.clone());
                    Box::pin(async move {
                        let digest = digest_feedback_work(&work).await;
                        unchanged.set(digest.is_ok_and(|digest| digest == inputs.work));
                        let is_bound = unchanged.get() && bound.runs.get() == 1;
                        let receipt = FeedbackVerifyCheck {
                            argv: &bound.command.argv,
                            tree: &inputs.tree,
                            tree_after: unchanged.get().then_some(&*inputs.tree),
                            assurance: if is_bound {
                                FEEDBACK_BOUND_VERIFY_ASSURANCE
                            } else {
                                FEEDBACK_VERIFY_ASSURANCE
                            },
                            inputs: is_bound.then_some(&*inputs),
                        };
                        Ok(receipt.fields())
                    })
                })
            };
            let place = Place {
                workspace: Some(workspace.clone()),
                also: None,
                run: Some(bound.clone()),
                receipt: Some(receipt),
            };
            let name = feedback_verify_receipt_name(index);
            let ran = self.run(FeedbackCommandRole::Verify, argv, name, place).await?;
            let Checked { artifact_id, exit_code } = match checked(ran) {
                Ok(checked) => checked,
                Err(outcome) => return Ok(*outcome),
            };
            artifact_ids.push(artifact_id.clone());
            // The session's report is held to what this code's runner saw.
            if bound.runs.get() != 1 || bound.exit_code.get().is_none() || exit_code != bound.exit_code.get() {
                return Ok(run_state(
                    format!("verify check {} did not run on the bound verify inputs", index + 1),
                    json!({ "artifactId": artifact_id }),
                ));
            }
            if !unchanged.get() {
                return Ok(run_state(
                    format!("the bound verify inputs changed during verify check {}", index + 1),
                    json!({ "artifactId": artifact_id }),
                ));
            }
            if exit_code != Some(0) {
                return Ok(completed(artifact_ids, data(index + 1, false)));
            }
        }
        let ran = artifact_ids.len();
        Ok(completed(artifact_ids, data(ran, true)))
    }

    /// What a verify command can read of the project: the tree as written and prepare's outputs.
    async fn bound_inputs(
        &self,
        isolation: &FeedbackVerifyIsolation,
        git: &TreeGit,
        snapshot: &FeedbackSnapshot,
        work: &str,
    ) -> Result<FeedbackVerifyInputs> {
        let scratch = &isolation.scratch;
        prepare_feedback_scratch(work, scratch, Some((git, &snapshot.tree))).await?;
        prove_feedback_tree(git, &snapshot.tree, work, TreeProof::Tracked).await?;
        let roots = isolation.host_roots.iter().map(|root| match &root.link {
            Some(link) => format!("{} -> {link}", root.path),
            None => root.path.clone(),
        });
        let covered = isolation.covered.iter().map(|path| format!("{path} (covered, empty)"));
        let inputs = FeedbackVerifyInputs {
            tree: snapshot.tree.clone(),
            work: digest_feedback_work(work).await?,
            prepare: prepare_vectors(&self.binding).to_vec(),
            scratch: (!scratch.is_empty()).then(|| scratch.clone()),
            env: feedback_isolated_env().into_iter().collect(),
            host_roots: roots.chain(covered).collect(),
            isolation: isolation.version.clone(),
        };
        probe_feedback_verify_isolation(isolation, work).await?;
        Ok(inputs)
    }
}

/// `custom:feedback-commands`: run the binding's prepare or verify vectors as command steps.
pub struct FeedbackCommandsExecutor {
    pub source: BoundSource,
}

impl FeedbackCommandsExecutor {
    /// The commands to run, and with the verify vectors the snapshot they check.
    async fn admit(&self, ctx: &Rc<dyn StepContext>) -> Result<(Commands, Option<FeedbackSnapshot>)> {
        let invalid = |message: &str| OrreryError::new(ErrorCode::WorkflowInvalid, message);
        let NodeFields { vectors, agent } = NodeFields::parse(&js::to_value(&**ctx.node()))
            .map_err(|_| invalid("a feedback commands step names its vectors and agent"))?;
        let AdmittedFeedbackRun { binding, batch, .. } = admitted_feedback_run(&**ctx, &self.source).await?;
        let snapshot = match vectors {
            NodeFieldsVectors::Prepare => None,
            NodeFieldsVectors::Verify => {
                if ctx.node_id() != FEEDBACK_VERIFY_NODE {
                    return Err(invalid(&format!(
                        "the verify vectors run only in the '{FEEDBACK_VERIFY_NODE}' step"
                    )));
                }
                own_checkout(&**ctx)?;
                Some(snapshot_of(&**ctx, &batch)?.0)
            }
        };
        let commands = Commands {
            ctx: ctx.clone(),
            source: self.source.clone(),
            binding,
            agent,
        };
        Ok((commands, snapshot))
    }
}

#[async_trait(?Send)]
impl NodeExecutor for FeedbackCommandsExecutor {
    fn node_type(&self) -> &str {
        FEEDBACK_COMMANDS_TYPE
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        match self.admit(&ctx).await {
            Err(error) => Ok(refused_feedback_step(&error)),
            Ok((commands, None)) => commands.prepare().await,
            Ok((commands, Some(snapshot))) => commands.verify(&snapshot).await,
        }
    }
}

/// `custom:feedback-snapshot`: record the tree the agent left, on exactly the batch's head.
pub struct FeedbackSnapshotExecutor {
    pub source: BoundSource,
}

impl FeedbackSnapshotExecutor {
    async fn snapshot(&self, ctx: &dyn StepContext) -> Result<StepOutcome> {
        let AdmittedFeedbackRun { batch, .. } = admitted_feedback_run(ctx, &self.source).await?;
        own_checkout(ctx)?;
        if ctx.node_id() != FEEDBACK_SNAPSHOT_NODE {
            return Err(OrreryError::new(
                ErrorCode::WorkflowInvalid,
                format!("the snapshot is taken only in the '{FEEDBACK_SNAPSHOT_NODE}' step"),
            ));
        }
        let (checkout, run_id) = (&ctx.workspace().cwd, &ctx.run().id);
        // The agent never commits: a HEAD anywhere else has no explanation, and nothing is published.
        if head_of(checkout).await? != batch.head_sha {
            return Err(refuse("the checkout's HEAD is not the batch's head"));
        }
        let data = FeedbackSnapshot {
            tree: checkout_tree(run_id, &batch.head_sha, checkout).await?,
            batch_id: batch.batch_id,
            run_id: run_id.clone(),
            parent: batch.head_sha,
        };
        let spec = record_spec(FEEDBACK_SNAPSHOT_KIND, "snapshot");
        let artifact = record_json(ctx, &spec, &data, Vec::new()).await?;
        Ok(completed(vec![artifact.id], json!({ "tree": data.tree })))
    }
}

#[async_trait(?Send)]
impl NodeExecutor for FeedbackSnapshotExecutor {
    fn node_type(&self) -> &str {
        FEEDBACK_SNAPSHOT_TYPE
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        // It writes only a private index and objects: repeating it is safe.
        let taken = self.snapshot(&*ctx).await;
        Ok(taken.unwrap_or_else(|error| repeatable(&error)))
    }
}

/// The candidate commit for a snapshot: a pure function of the daemon's own record (tree, parent,
/// the snapshot's recorded time, batch and run), so making it again gives the same object id.
/// Read back from the object: exactly those headers and that message, nothing else (no signature,
/// no encoding header).
async fn candidate_commit(
    checkout: &str,
    batch: &FeedbackBatch,
    snapshot: &FeedbackSnapshot,
    recorded_at: &str,
) -> Result<String> {
    let seconds = date::parse(recorded_at).map(|ms| ms.div_euclid(1000));
    let seconds = seconds
        .filter(|seconds| *seconds >= 0)
        .ok_or_else(|| refuse("the snapshot has no usable time"))?;
    let date = format!("{seconds} +0000");
    let title = format!(
        "Address review feedback (batch {} on pull request #{})",
        batch.sequence, batch.lane.pr_number
    );
    let trailers = format!(
        "{FEEDBACK_BATCH_TRAILER}: {}\n{FEEDBACK_RUN_TRAILER}: {}",
        batch.batch_id, snapshot.run_id
    );
    let FeedbackSnapshot { tree, parent, .. } = snapshot;
    let options = GitOptions {
        date: Some(&date),
        ..GitOptions::default()
    };
    let args = ["commit-tree", tree, "-p", parent, "-m", &title, "-m", &trailers];
    let commit = git(checkout, &args, options).await?;
    let who = format!("{FEEDBACK_COMMIT_NAME} <{FEEDBACK_COMMIT_EMAIL}> {date}");
    let expected = format!("tree {tree}\nparent {parent}\nauthor {who}\ncommitter {who}\n\n{title}\n\n{trailers}");
    if !is_git_object(&commit)
        || git(checkout, &["cat-file", "commit", &commit], GitOptions::default()).await? != expected
    {
        return Err(refuse("the candidate commit is not what was asked for"));
    }
    Ok(commit)
}

/// Pin `commit` as the run's candidate: create the ref only if absent; any other commit there is refused.
async fn pin_candidate(checkout: &str, run_id: &str, commit: &str) -> Result<()> {
    let name = feedback_candidate_ref(run_id);
    let args = ["rev-parse", "--verify", "--quiet", "--end-of-options", &name];
    let existing = git(checkout, &args, GitOptions::default()).await.unwrap_or_default();
    if existing.is_empty() {
        let args = ["update-ref", "--no-deref", &name, commit, ""];
        git(checkout, &args, GitOptions::default()).await?;
    } else if existing != commit {
        return Err(refuse("another commit is pinned as this run's candidate"));
    }
    Ok(())
}

/// The inputs a verify step or a receipt says its checks were bound to; `None` when it is not
/// `input-bound` with them.
fn inputs_of(data: &JsonObject) -> Option<FeedbackVerifyInputs> {
    let assurance = data.get("assurance")?.as_str()?;
    FeedbackVerifyInputs::parse(data.get("inputs")?)
        .ok()
        .filter(|_| assurance == FEEDBACK_BOUND_VERIFY_ASSURANCE)
}

/// `custom:feedback-candidate`: commit the tested tree as trusted code, or record why there is none.
pub struct FeedbackCandidateExecutor {
    pub source: BoundSource,
}

impl FeedbackCandidateExecutor {
    async fn commit(&self, ctx: &dyn StepContext) -> Result<StepOutcome> {
        let AdmittedFeedbackRun { batch, .. } = admitted_feedback_run(ctx, &self.source).await?;
        own_checkout(ctx)?;
        let report = required_input(ctx, FEEDBACK_REPORT_KIND).await?;
        if report.produced_by.run_id != ctx.run().id {
            return Err(refuse("the report was not written by this run"));
        }
        let names = |name: &str, value: &str| report.data.get(name).and_then(Json::as_str) == Some(value);
        if !names("batchId", &batch.batch_id) || !names("headSha", &batch.head_sha) {
            return Err(refuse("the report is not for this run's batch"));
        }
        let (snapshot, snapshot_artifact) = snapshot_of(ctx, &batch)?;
        let checkout = &ctx.workspace().cwd;
        // Nothing here moves HEAD, so a HEAD anywhere else has no explanation.
        if head_of(checkout).await? != snapshot.parent {
            return Err(refuse("the checkout's HEAD is not the batch's head"));
        }
        let (candidate, assurance) = match self
            .candidate(ctx, &batch, &report, &snapshot, &snapshot_artifact)
            .await?
        {
            Ok((commit, assurance)) => (Ok(commit), assurance),
            Err(reason) => (Err(reason), FEEDBACK_VERIFY_ASSURANCE),
        };
        let data = FeedbackCandidate {
            v: 2,
            batch_id: batch.batch_id,
            run_id: ctx.run().id.clone(),
            parent: snapshot.parent,
            tree: snapshot.tree,
            reason: candidate.as_ref().err().copied(),
            candidate: candidate.ok(),
            assurance,
        };
        let spec = record_spec(FEEDBACK_CANDIDATE_KIND, "candidate");
        let artifact = record_json(ctx, &spec, &data, vec![report.id, snapshot_artifact.id]).await?;
        let mut result = json!({ "candidate": data.candidate });
        if let Some(reason) = data.reason {
            result["reason"] = json!(reason);
        }
        result["assurance"] = json!(assurance);
        Ok(completed(vec![artifact.id], result))
    }

    /// The pinned commit and what its checks establish, or why there is none.
    async fn candidate(
        &self,
        ctx: &dyn StepContext,
        batch: &FeedbackBatch,
        report: &Artifact,
        snapshot: &FeedbackSnapshot,
        snapshot_artifact: &Artifact,
    ) -> Result<std::result::Result<(String, &'static str), FeedbackReasonCode>> {
        let (checkout, tree) = (&ctx.workspace().cwd, snapshot.tree.as_str());
        if report.data.get("verifyPassed") != Some(&Json::Bool(true)) {
            return Ok(Err(FeedbackReasonCode::VerifyFailed));
        }
        // Verify must have checked exactly the snapshot's tree: every receipt says it ran on it and
        // left it as it was.
        let verified = completed_step(ctx, FEEDBACK_VERIFY_NODE)?.and_then(|step| step.result);
        let verified: JsonObject = verified
            .map(|result| result.data)
            .unwrap_or_default()
            .into_iter()
            .collect();
        let receipts: Vec<Option<JsonObject>> = {
            let state = ctx.run().state.borrow();
            let named = report.data.get("verify").and_then(Json::as_array);
            let data = |receipt: &Json| {
                let artifact = state.artifacts.get(receipt.get("artifactId")?.as_str()?)?;
                Some(artifact.data.clone().into_iter().collect())
            };
            named.into_iter().flatten().map(data).collect()
        };
        let text = |data: &JsonObject, name: &str| data.get(name).and_then(Json::as_str).map(str::to_owned);
        let is_checked = |receipt: &Option<JsonObject>| {
            let Some(receipt) = receipt else { return false };
            let assurance = text(receipt, "assurance");
            text(receipt, "tree").as_deref() == Some(tree)
                && text(receipt, "treeAfter").as_deref() == Some(tree)
                && [FEEDBACK_VERIFY_ASSURANCE, FEEDBACK_BOUND_VERIFY_ASSURANCE]
                    .map(Some)
                    .contains(&assurance.as_deref())
        };
        if text(&verified, "tree").as_deref() != Some(tree) || receipts.is_empty() || !receipts.iter().all(is_checked) {
            return Ok(Err(FeedbackReasonCode::CandidateMismatch));
        }
        let unchanged = format!("{}^{{tree}}", snapshot.parent);
        let args = ["rev-parse", "--verify", "--end-of-options", &unchanged];
        if git(checkout, &args, GitOptions::default()).await? == tree {
            return Ok(Err(FeedbackReasonCode::NoCandidate));
        }
        let commit = candidate_commit(checkout, batch, snapshot, &snapshot_artifact.created_at).await?;
        pin_candidate(checkout, &ctx.run().id, &commit).await?;
        // Input-bound only when the verify step and every receipt say so, on the same inputs of this tree.
        let step_inputs = inputs_of(&verified).filter(|inputs| inputs.tree == tree);
        let is_bound = step_inputs.is_some_and(|step_inputs| {
            let mut receipts = receipts.iter().flatten();
            receipts.all(|receipt| inputs_of(receipt).as_ref() == Some(&step_inputs))
        });
        let assurance = if is_bound {
            FEEDBACK_BOUND_VERIFY_ASSURANCE
        } else {
            FEEDBACK_VERIFY_ASSURANCE
        };
        Ok(Ok((commit, assurance)))
    }
}

#[async_trait(?Send)]
impl NodeExecutor for FeedbackCandidateExecutor {
    fn node_type(&self) -> &str {
        FEEDBACK_CANDIDATE_TYPE
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        // Repeating it is safe: it makes the same commit again, and pins nothing else.
        let committed = self.commit(&*ctx).await;
        Ok(committed.unwrap_or_else(|error| repeatable(&error)))
    }
}

/// Bind the command, snapshot and candidate nodes in `registry` to `source`; unbound (`None`), they
/// refuse to run.
pub fn bind_address_feedback_candidate(registry: &NodeExecutorRegistry, source: BoundSource) {
    registry
        .register(Rc::new(FeedbackCommandsExecutor { source: source.clone() }))
        .register(Rc::new(FeedbackSnapshotExecutor { source: source.clone() }))
        .register(Rc::new(FeedbackCandidateExecutor { source }));
}
