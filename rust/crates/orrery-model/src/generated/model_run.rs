//! Generated from packages/core/src/model/run.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_js::regexp::RegExp;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;
use std::sync::LazyLock;

use super::model_actor_via::ActorVia;
use super::model_artifact::Artifact;
use super::model_one_off::{RunOneOff, RunTurnLimit};
use super::model_run_provenance::RunProvenance;

/// A run id as Orrery makes them: `run_` and a ULID, or `run_` and a UUID (admission reservations).
pub static CANONICAL_RUN_ID: LazyLock<&RegExp> = LazyLock::new(|| {
    orrery_js::regexp!(
        r"^run_(?:[0-9A-HJKMNP-TV-Z]{26}|[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$",
        ""
    )
});

/// A step run id as Orrery makes them: `step_` and a ULID or a UUID.
pub static CANONICAL_STEP_RUN_ID: LazyLock<&RegExp> = LazyLock::new(|| {
    orrery_js::regexp!(
        r"^step_(?:[0-9A-HJKMNP-TV-Z]{26}|[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$",
        ""
    )
});

/// A workspace id: the lowercase UUID a store's workspace identity holds.
pub static CANONICAL_WORKSPACE_ID: LazyLock<&RegExp> =
    LazyLock::new(|| orrery_js::regexp!(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$", ""));

/// How the daemon that admitted a run knows the coordinator it records (#1893):
///
/// - `verified`: this daemon's own coordinator execution path made the call for an approved action
/// (the guard bound `via`), so the record is that thread and action, under this daemon's workspace.
/// - `caller-reported`: any other caller (a linked daemon's coordinator, through the credential it
/// holds here) stated it. Nothing has verified it; it is that caller's word, like `origin`, and a
/// surface shows it as such, never as a run started through the coordinator.
pub const RUN_COORDINATOR_ATTRIBUTIONS: &[&str] = &["verified", "caller-reported"];

/// The most characters of one fixture artifact, and the most visits a fixture list may name.
pub const DRY_RUN_MAX_FIXTURE_TEXT: i64 = 262_144;

pub const DRY_RUN_MAX_VISITS: i64 = 64;

/// The most UTF-8 bytes one simulated prompt's text takes encoded as JSON, and that the whole
/// `DryRunSimulatedPrompts` value takes encoded as JSON: wire bytes, escapes included.
pub const DRY_RUN_MAX_PROMPT_BYTES: i64 = 65_536;

pub const DRY_RUN_MAX_PROMPTS_BYTES: i64 = 524_288;

orrery_schema::string_enum! {
    pub enum RunStatus {
        Created = "created",
        Running = "running",
        Waiting = "waiting",
        Paused = "paused",
        Completed = "completed",
        Failed = "failed",
        Cancelled = "cancelled",
    }
}

orrery_schema::string_enum! {
    pub enum StepStatus {
        Scheduled = "scheduled",
        Running = "running",
        Waiting = "waiting",
        Completed = "completed",
        Failed = "failed",
        Cancelled = "cancelled",
        Skipped = "skipped",
    }
}

orrery_schema::string_enum! {
    pub enum RunOutcome {
        Success = "success",
        Failure = "failure",
        Cancelled = "cancelled",
    }
}

/// Where the agents for this run do their work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    pub host_id: String,
    /// Absolute path on the host.
    pub cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The branch (or detached commit) the checkout was on before the provider switched it to
    /// `branch` — set by the local provider, which shares one checkout between runs (#139).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_branch: Option<String>,
    /// Provider that created it (git-worktree, kepler, t3code, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Built-in owned root identity, inherited unchanged by children.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root_provisioning: Option<WorkspaceRootProvisioning>,
}

impl Workspace {
    /// The fields without a default. The others have theirs.
    pub fn new(host_id: String, cwd: String) -> Self {
        Self {
            host_id,
            cwd,
            repo: None,
            branch: None,
            previous_branch: None,
            provider: None,
            root_provisioning: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepResult {
    /// For decision nodes / gates.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
    /// Set by a terminal step (an `end` node, or any node type that ends the run): the run's outcome.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<RunOutcome>,
    /// Closing message for a terminal step, copied into `run.completed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Output artifacts recorded by the step.
    pub artifact_ids: Vec<String>,
    /// Free-form data exposed to expressions as `steps.\<nodeId>.result.data`.
    pub data: IndexMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorInfo {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<IndexMap<String, Value>>,
}

impl ErrorInfo {
    /// The fields without a default. The others have theirs.
    pub fn new(code: String, message: String) -> Self {
        Self {
            code,
            message,
            details: None,
        }
    }
}

/// A child run spawned by a container step, keyed by branch (loop index, branch name, work-item slug).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildRunLink {
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The work item this branch stands for, when the container bound one to it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
    /// True when a resumed attempt re-attached to a child spawned by an interrupted attempt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resumed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<RunStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<RunOutcome>,
}

impl ChildRunLink {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String) -> Self {
        Self {
            run_id,
            branch: None,
            work_item_id: None,
            resumed: None,
            status: None,
            outcome: None,
        }
    }
}

orrery_schema::string_enum! {
    /// Why a fan-out branch never became a child run.
    pub enum BranchSkipReason {
        Dependency = "dependency",
        FailFast = "failFast",
        Claimed = "claimed",
    }
}

/// A branch of a fan-out step that was never started: a prerequisite branch did not succeed
/// (`dependency`), a sibling already settled the join under `failFast`, or the work item the
/// branch stands for is already owned by another run (`claimed`). Recorded so the *whole*
/// fan-out - not just the part that ran - is reconstructible from the event log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedBranch {
    pub branch: String,
    pub reason: BranchSkipReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
}

impl SkippedBranch {
    /// The fields without a default. The others have theirs.
    pub fn new(branch: String, reason: BranchSkipReason) -> Self {
        Self {
            branch,
            reason,
            work_item_id: None,
        }
    }
}

orrery_schema::string_enum! {
    /// What an operator decided about a step attempt whose effects nobody can confirm (#357).
    /// `run-again`: they checked, and it may run again. `abandon`: it must not run again, and the run
    /// ends here.
    pub enum EffectReviewDecision {
        RunAgain = "run-again",
        Abandon = "abandon",
    }
}

/// Where a step's agent turns can be wound back to (#1139): Claude Code's file checkpoint at the
/// step's first turn, named by the user message Orrery sent (`id`) in Claude Code's session
/// (`session`). Recorded on `agent.turn.started`, before the prompt is sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCheckpoint {
    pub id: String,
    pub session: String,
}

orrery_schema::string_enum! {
    /// What restoring a step's files found or did, per file (#1139):
    /// - before restoring: `ours` (it holds exactly what Claude's last edit of it left), `changed`
    /// (something else changed it since, or the edit's result was never seen), `unobserved` (Claude
    /// Code would put it back, but Orrery saw no edit of it);
    /// - after: `restored` (it holds what it held before the step's first edit of it, or is gone
    /// again if the step created it), `unconfirmed` (it does not, or could not be read).
    pub enum FileRestoreStatus {
        Ours = "ours",
        Changed = "changed",
        Unobserved = "unobserved",
        Restored = "restored",
        Unconfirmed = "unconfirmed",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRestoreFile {
    pub path: String,
    pub status: FileRestoreStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotRestoredCall {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub title: String,
    /// The command, for a shell call that recorded one, cut to 200 characters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

impl NotRestoredCall {
    /// The fields without a default. The others have theirs.
    pub fn new(title: String) -> Self {
        Self {
            tool_call_id: None,
            title,
            command: None,
        }
    }
}

orrery_schema::string_enum! {
    /// How a restore ended (#1139). `restored`: every file Claude Code put back holds what it held
    /// before the step (which says nothing of an edit made during the restore and overwritten). `partial`: some do not (`unconfirmed`). `uncertain`: Claude Code's answer was
    /// lost or it failed, and the files could not all be confirmed either way. `failed`: Claude Code
    /// refused the rewind, and the files were checked untouched. `withdrawn`: a file changed after
    /// the restore was recorded as started and before Claude Code was asked, so it was not asked; a
    /// later restore may be tried. `refused` (never recorded: nothing was written): Orrery did not ask,
    /// because a file changed since, the operator did not say the files were theirs alone, or there
    /// was nothing to restore.
    pub enum FileRestoreOutcome {
        Restored = "restored",
        Partial = "partial",
        Uncertain = "uncertain",
        Failed = "failed",
        Withdrawn = "withdrawn",
        Refused = "refused",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileRestore {
    pub outcome: FileRestoreOutcome,
    pub checkpoint: FileCheckpoint,
    pub files: Vec<FileRestoreFile>,
    /// Files Claude Code reported it left alone because a link or other non-regular file stood there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped_links: Option<i64>,
    /// The step's calls of other tools (a shell command, an MCP tool): no checkpoint holds their changes.
    pub not_restored: Vec<NotRestoredCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl FileRestore {
    /// The fields without a default. The others have theirs.
    pub fn new(outcome: FileRestoreOutcome, checkpoint: FileCheckpoint) -> Self {
        Self {
            outcome,
            checkpoint,
            files: Vec::new(),
            skipped_links: None,
            not_restored: Vec::new(),
            reason: None,
        }
    }
}

/// The step attempt of another run a reused step stands for (#357).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepOrigin {
    pub run_id: String,
    pub step_run_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunOrigin {
    pub workspace_id: String,
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
}

impl RunOrigin {
    /// The fields without a default. The others have theirs.
    pub fn new(workspace_id: String, run_id: String) -> Self {
        Self {
            workspace_id,
            run_id,
            step_run_id: None,
        }
    }
}

/// What a caller states about the coordinator a run is admitted through (#1893, protocol 2.87): the
/// workspace of the daemon whose coordinator proposed it, the thread and the approved action. The
/// `coordinator` field `runs.admit` and the operator admission and Request commands take. A caller
/// never states whether it is verified: that is the daemon's to record (`RunCoordinatorSchema`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunCoordinatorStatement {
    pub workspace_id: String,
    pub thread_id: String,
    pub action_id: String,
}

orrery_schema::string_enum! {
    pub enum RunCoordinatorAttribution {
        Verified = "verified",
        CallerReported = "caller-reported",
    }
}

/// The coordinator a run was admitted through, as the admitting daemon records it on `run.created`
/// (#1893, protocol 2.87): the statement and its `attribution`, which only the daemon sets. It is a
/// record, never authority: it grants nothing. A `verified` start may name the configuration from
/// before a restart when nothing recorded changed (#2677); it changes no other check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunCoordinator {
    pub workspace_id: String,
    pub thread_id: String,
    pub action_id: String,
    pub attribution: RunCoordinatorAttribution,
}

/// The parent's collaboration group a delegated run joins (#376, protocol 2.102; experimental flag
/// `peer-collaboration`): `runs.admit`'s `collaboration` field, recorded on the delegated run's
/// `run.created` by a daemon whose `hello.admitFields` lists it. The parent daemon's group for the
/// delegated step, its workspace (the origin every mirror it registers on this daemon must carry)
/// and its scope (an attribute only). The remote serves its delegation bridge (`peers.bridge.*`) for
/// that run, that group and that workspace only. A record of what the parent bridges, never a grant:
/// the run's own agent nodes still join the group only by their own `collaboration` selection, under
/// this daemon's configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunCollaboration {
    pub group: String,
    pub workspace_id: String,
    pub scope_id: String,
}

/// A dry run (#183): a simulation of one exact definition with deterministic fixtures in place of
/// agent turns, gate answers and every executor that could reach outside Orrery. Recorded on the
/// `run.created` of the simulated run and of every child it spawns, so each of its events is
/// known to be simulated from the run it belongs to, and nothing reads a dry run as work. A
/// simulated success says the routing does what was meant with these fixtures; it says nothing
/// about live agents or integrations.
///
/// The identity it is bound to stays with it: a later edit to the draft makes the result stale,
/// which a reader sees by comparing `definitionRevision` (and `draftRevision`) with the draft's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DryRun {
    /// `workflowRevision` of the exact definition simulated.
    pub definition_revision: String,
    /// The draft revision it was taken from (#180), when it was a draft.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_revision: Option<i64>,
    /// The configuration generation its agents, templates and capabilities resolved under.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_generation: Option<String>,
    /// Digest of the fixtures and simulated choices it was given (empty ones included).
    pub fixtures: String,
    /// Digest of every agent step's resolved, redacted capability manifest (#335).
    pub capabilities: String,
}

impl DryRun {
    /// The fields without a default. The others have theirs.
    pub fn new(definition_revision: String, fixtures: String, capabilities: String) -> Self {
        Self {
            definition_revision,
            draft_revision: None,
            config_generation: None,
            fixtures,
            capabilities,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DryRunAgentFixture {
    /// What the step delivers, by artifact name: a produces entry's `name`, else its `kind`; or for
    /// its `output`, `review` or `command`, that one's `name`, else the node id (#1809). A typed
    /// result is JSON of `output.schema`; a command's is JSON `{ exitCode?, stdout?, stderr? }`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifacts: Option<IndexMap<String, String>>,
    /// Fail this visit instead, as an agent that did not deliver would.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fail: Option<String>,
}

/// The fixtures and simulated choices of a dry run (#183), keyed by node id - or by the qualified
/// id of a node in a nested graph (`loop::build`), which wins over the plain id. A list gives one
/// entry per visit, in order; the last one repeats.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DryRunFixtures {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents: Option<IndexMap<String, DryRunFixturesAgents>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choices: Option<IndexMap<String, DryRunFixturesChoices>>,
}

/// What a dry run did (#183), traced from its tree's logs: the choices made and by whom, the
/// options, edges and nodes it never reached, what it assumed, and what failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DryRunReport {
    pub run_id: String,
    pub status: RunStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<RunOutcome>,
    pub dry_run: DryRun,
    /// Every run of the tree, the root first.
    pub runs: Vec<DryRunReportRuns>,
    /// Each choice made, by whom: live evaluation, a fixture, or a documented default.
    pub choices: Vec<DryRunReportChoices>,
    /// Options of a gate or decision that no visit in that run chose.
    pub untaken_options: Vec<DryRunReportUntakenOptions>,
    /// Edges out of a node the run reached that it never followed.
    pub untaken_edges: Vec<DryRunReportUntakenEdges>,
    /// Nodes of a run's graph that no step of that run reached.
    pub unreached_nodes: Vec<DryRunReportUnreachedNodes>,
    /// What was assumed in place of an agent, a person or the plan.
    pub assumptions: Vec<DryRunReportAssumptions>,
    /// Steps that failed, unsupported nodes and invalid fixtures among them.
    pub failures: Vec<DryRunReportFailures>,
    /// Read this before trusting a simulated success.
    pub limits: String,
}

impl DryRunReport {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        run_id: String,
        status: RunStatus,
        dry_run: DryRun,
        runs: Vec<DryRunReportRuns>,
        choices: Vec<DryRunReportChoices>,
        untaken_options: Vec<DryRunReportUntakenOptions>,
        untaken_edges: Vec<DryRunReportUntakenEdges>,
        unreached_nodes: Vec<DryRunReportUnreachedNodes>,
        assumptions: Vec<DryRunReportAssumptions>,
        failures: Vec<DryRunReportFailures>,
        limits: String,
    ) -> Self {
        Self {
            run_id,
            status,
            outcome: None,
            dry_run,
            runs,
            choices,
            untaken_options,
            untaken_edges,
            unreached_nodes,
            assumptions,
            failures,
            limits,
        }
    }
}

/// The prompt each agent step visit of a dry run would have sent (#1380), composed as a live turn
/// composes it, in the order the visits rendered. Request-scoped: collected in memory by the
/// simulation and returned only to the caller that started it - never written to the event log,
/// the report or a run view, which keep `promptHash` alone. Bounded in wire bytes: a text whose
/// JSON encoding passes `DRY_RUN_MAX_PROMPT_BYTES` is cut at a character boundary (`truncated`),
/// and a visit that would take the whole value past `DRY_RUN_MAX_PROMPTS_BYTES` is counted in
/// `omitted` instead of returned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DryRunSimulatedPrompts {
    pub prompts: Vec<DryRunSimulatedPromptsPrompts>,
    pub omitted: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepRun {
    pub id: String,
    pub run_id: String,
    pub node_id: String,
    pub node_type: String,
    pub attempt: i64,
    pub status: StepStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<String>,
    /// `step.waiting.detail` of that wait, when the engine recorded one (an agent slot's limit and use, #873).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iteration: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,
    pub input_artifact_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<StepResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
    pub child_run_ids: Vec<String>,
    /// Same children as `childRunIds`, with their branch key and last known status.
    pub children: Vec<ChildRunLink>,
    /// A reused step's children (#357), as the run that ran it recorded them. History for display
    /// only: they belong to that run, so nothing here cancels, leases, resumes or answers them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reused_children: Option<Vec<ChildRunLink>>,
    /// Fan-out branches of this step that never became child runs.
    pub skipped_branches: Vec<SkippedBranch>,
    pub scheduled_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    /// The run paused on this attempt on purpose (a person to answer, a child run to finish), so
    /// resume re-attempts it by design. An attempt that stopped without this was interrupted (#357).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub parked: bool,
    /// This attempt sent at least one turn to an agent: `agent.turn.started`, appended before the
    /// prompt is sent. A pooled session opens no new session for the step, so this, not
    /// `agentSessionId`, is what shows an agent may have acted for it (#357).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dispatched: bool,
    /// Reused by a checkpoint attempt from this attempt of another run; it did not run here (#357).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reused_from: Option<StepOrigin>,
    /// This attempt's session branched the session of an earlier step of the run (#1140): that
    /// step run, and which end of it (absent on a log written before the end was recorded).
    /// `empty`: that step began with no history, so this one started fresh in its own checkout.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<StepRunForkedFrom>,
    /// The executor reported this failed attempt did nothing outside Orrery (`step.failed.effect`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_effect: bool,
    /// Claude Code's file checkpoint at this attempt's first turn (#1139), when it kept one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_checkpoint: Option<FileCheckpoint>,
    /// Restoring this attempt's files (#1139): `started` from the moment Orrery asked Claude Code to
    /// wind them back until the outcome is recorded. A `started` that never got its outcome stays
    /// `started`, and no second restore is made for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files_restore: Option<StepRunFilesRestore>,
    /// An operator's side-effect review of this attempt (#357): `step.effect.reviewed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effect_review: Option<StepRunEffectReview>,
}

impl StepRun {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        run_id: String,
        node_id: String,
        node_type: String,
        attempt: i64,
        status: StepStatus,
        scheduled_at: String,
    ) -> Self {
        Self {
            id,
            run_id,
            node_id,
            node_type,
            attempt,
            status,
            waiting_on: None,
            waiting_detail: None,
            iteration: None,
            agent_session_id: None,
            input_artifact_ids: Vec::new(),
            result: None,
            error: None,
            child_run_ids: Vec::new(),
            children: Vec::new(),
            reused_children: None,
            skipped_branches: Vec::new(),
            scheduled_at,
            started_at: None,
            completed_at: None,
            parked: false,
            dispatched: false,
            reused_from: None,
            forked_from: None,
            no_effect: false,
            file_checkpoint: None,
            files_restore: None,
            effect_review: None,
        }
    }
}

/// Per-run selection: which agent fills a role, which model an agent uses, which workflow a
/// program runs per item and which template pack renders prompts. Recorded in `run.created`
/// so a replay resolves the same agents the live run did; a log without it means no overrides.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunOverrides {
    /// role -> agent id; consulted before the config's role mapping.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roles: Option<IndexMap<String, String>>,
    /// One model id for the only agent in play, or agent id -> model id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<RunOverridesModel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_workflow: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template_pack: Option<String>,
}

/// A step a checkpoint attempt reuses (#357): the source attempt's recorded result, under a new
/// step run id of this run. It did not run here and asks nobody; only its result carries over.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReusedStep {
    pub step_run_id: String,
    pub from: StepOrigin,
    pub node_id: String,
    pub node_type: String,
    pub attempt: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iteration: Option<i64>,
    pub result: StepResult,
    /// The source's child runs of a reused container step, so their artifacts stay readable.
    pub children: Vec<ChildRunLink>,
    /// When the source attempt completed.
    pub completed_at: String,
}

impl ReusedStep {
    /// The fields without a default. The others have theirs.
    pub fn new(
        step_run_id: String,
        from: StepOrigin,
        node_id: String,
        node_type: String,
        attempt: i64,
        result: StepResult,
        completed_at: String,
    ) -> Self {
        Self {
            step_run_id,
            from,
            node_id,
            node_type,
            attempt,
            iteration: None,
            result,
            children: Vec::new(),
            completed_at,
        }
    }
}

/// What a checkpoint attempt starts from (#357), recorded in its `run.created`: the source run
/// and checkpoint, the steps it reuses in history order (the checkpoint last), the artifact
/// records those steps produced, and the run's vars as they were when the checkpoint completed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunCheckpoint {
    pub run_id: String,
    pub step_run_id: String,
    pub steps: Vec<ReusedStep>,
    pub artifacts: Vec<Artifact>,
    pub vars: IndexMap<String, Value>,
}

impl RunCheckpoint {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, step_run_id: String, steps: Vec<ReusedStep>, vars: IndexMap<String, Value>) -> Self {
        Self {
            run_id,
            step_run_id,
            steps,
            artifacts: Vec::new(),
            vars,
        }
    }
}

/// Who did something to a run, as its public log and views say it (#365): a verified principal
/// id, never a credential id or secret. Absent where nobody authenticated did it - a run the
/// CLI started in process, an answer given there - rather than a guessed name. `via` names the
/// coordinator thread and action when the daemon made the call for an approved coordinator action
/// (#1885); the principal is still the person who approved it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunActor {
    pub principal_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<ActorVia>,
}

impl RunActor {
    /// The fields without a default. The others have theirs.
    pub fn new(principal_id: String) -> Self {
        Self {
            principal_id,
            via: None,
        }
    }
}

/// Which eval experiment a run is one trial of (#2465, incubating flag `evals`): the case it runs,
/// the variant it runs it with, and which repeat it is, from 1. Set only by the daemon's own
/// experiment runner, on the trial's root run; every run below it carries the same. A trial is a
/// real run, left out of run lists unless asked for. `trialId` is not unique among runs: a trial
/// that never ran properly may be tried again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalTrial {
    pub experiment_id: String,
    pub trial_id: String,
    pub case_id: String,
    pub variant_id: String,
    pub repeat: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: String,
    pub workflow_id: String,
    pub workflow_version: String,
    pub status: RunStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<RunOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_step_run_id: Option<String>,
    pub workspace: Workspace,
    pub vars: IndexMap<String, Value>,
    /// The run's selection overrides, from `run.created`; absent on runs that had none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overrides: Option<RunOverrides>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<RunProvenance>,
    /// A checkpoint attempt's source run and checkpoint step (#357).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<StepOrigin>,
    /// A delegated run's parent workspace, run and step (#883).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<RunOrigin>,
    /// The coordinator thread and action the run was admitted through (#1893).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator: Option<RunCoordinator>,
    /// The parent's collaboration group a delegated run was admitted into (#376).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collaboration: Option<RunCollaboration>,
    /// A simulated run (#183): never work, whatever its status says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<DryRun>,
    /// The eval trial this run is, or runs under (#2465).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eval_trial: Option<EvalTrial>,
    /// A one-off workflow's root run (#2444): its graph is no saved workflow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub one_off: Option<RunOneOff>,
    /// The most agent turns this run and the runs below it may take (#2443). Root runs only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_limit: Option<RunTurnLimit>,
    /// The verified principal that started the run, from `run.created.actor` (#365).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_by: Option<RunActor>,
    /// The verified principal that cancelled the run, from `run.cancelled.actor` (#365).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cancelled_by: Option<RunActor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
}

impl Run {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        workflow_id: String,
        workflow_version: String,
        status: RunStatus,
        workspace: Workspace,
        created_at: String,
    ) -> Self {
        Self {
            id,
            workflow_id,
            workflow_version,
            status,
            outcome: None,
            request_id: None,
            work_item_id: None,
            parent_run_id: None,
            parent_step_run_id: None,
            workspace,
            vars: IndexMap::new(),
            overrides: None,
            provenance: None,
            checkpoint: None,
            origin: None,
            coordinator: None,
            collaboration: None,
            dry_run: None,
            eval_trial: None,
            one_off: None,
            turn_limit: None,
            started_by: None,
            cancelled_by: None,
            error: None,
            created_at,
            started_at: None,
            completed_at: None,
        }
    }
}

/// The cheap projection of a run: what a listing needs (`orrery runs`), without
/// the steps, artifacts and agent chatter. Rebuilt from a handful of lifecycle
/// events rather than the whole log - see reduceRunSummary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub id: String,
    pub workflow_id: String,
    pub workflow_version: String,
    pub status: RunStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<RunOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    /// The run's selection overrides, from `run.created`; absent on runs that had none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overrides: Option<RunOverrides>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<RunProvenance>,
    /// A checkpoint attempt's source run and checkpoint step (#357).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<StepOrigin>,
    /// A delegated run's parent workspace, run and step (#883).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<RunOrigin>,
    /// The coordinator thread and action the run was admitted through (#1893).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator: Option<RunCoordinator>,
    /// The parent's collaboration group a delegated run was admitted into (#376).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collaboration: Option<RunCollaboration>,
    /// A simulated run (#183): never work, whatever its status says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<DryRun>,
    /// The eval trial this run is, or runs under (#2465).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eval_trial: Option<EvalTrial>,
    /// A one-off workflow's root run (#2444): its graph is no saved workflow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub one_off: Option<RunOneOff>,
    /// The most agent turns this run and the runs below it may take (#2443). Root runs only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_limit: Option<RunTurnLimit>,
    /// The verified principal that started the run, from `run.created.actor` (#365).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_by: Option<RunActor>,
    /// The verified principal that cancelled the run, from `run.cancelled.actor` (#365).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cancelled_by: Option<RunActor>,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
}

impl RunSummary {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        workflow_id: String,
        workflow_version: String,
        status: RunStatus,
        created_at: String,
    ) -> Self {
        Self {
            id,
            workflow_id,
            workflow_version,
            status,
            outcome: None,
            request_id: None,
            work_item_id: None,
            parent_run_id: None,
            overrides: None,
            provenance: None,
            checkpoint: None,
            origin: None,
            coordinator: None,
            collaboration: None,
            dry_run: None,
            eval_trial: None,
            one_off: None,
            turn_limit: None,
            started_by: None,
            cancelled_by: None,
            created_at,
            started_at: None,
            completed_at: None,
        }
    }
}

/// One option a gate, a decision or an agent `ask` offers a person.
///
/// `id` is the contract: it is what `human.answered.answer` carries and what a
/// client sends back, so a label can be reworded - translated, shortened for a
/// card, given a verb - without invalidating an answer already in a log. `label`
/// is the words shown; `consequence` is the clause that says what choosing it
/// does; `destructive` marks the one a UI must not make easy to hit by accident
/// (docs/design/20-attention-and-gates.md).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateOption {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consequence: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destructive: Option<bool>,
}

impl GateOption {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, label: String) -> Self {
        Self {
            id,
            label,
            consequence: None,
            destructive: None,
        }
    }
}

/// Runtime correlation only; these four identifiers survive protected public projection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HumanInputLiveIdentity {
    pub instance_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub invocation_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HumanInputRequest {
    pub id: String,
    pub run_id: String,
    pub step_run_id: String,
    pub kind: HumanInputRequestKind,
    pub question: String,
    pub options: Vec<GateOption>,
    pub context: IndexMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_decision: Option<HumanInputLiveIdentity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    pub requested_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<String>,
    /// The verified principal that answered, from `human.answered.actor` (#365).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answered_by: Option<RunActor>,
}

impl HumanInputRequest {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        run_id: String,
        step_run_id: String,
        kind: HumanInputRequestKind,
        question: String,
        requested_at: String,
    ) -> Self {
        Self {
            id,
            run_id,
            step_run_id,
            kind,
            question,
            options: Vec::new(),
            context: IndexMap::new(),
            live_decision: None,
            answer: None,
            requested_at,
            answered_at: None,
            answered_by: None,
        }
    }
}

/// Full read model for one run, rebuilt from its events.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunState {
    pub run: Run,
    pub steps: IndexMap<String, StepRun>,
    /// Step runs in scheduling order.
    pub step_order: Vec<String>,
    pub artifacts: IndexMap<String, Artifact>,
    pub human_inputs: IndexMap<String, HumanInputRequest>,
    pub last_seq: i64,
}

/// Built-in owned root identity, inherited unchanged by children.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRootProvisioning {
    pub run_id: String,
    pub base_commit: String,
    /// The named git ref the run was given (#883); `baseCommit` is the commit it named.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#ref: Option<String>,
    /// The object `ref` named when its admission checked it (an annotated tag's tag object, else `baseCommit`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ref_object: Option<String>,
}

impl WorkspaceRootProvisioning {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, base_commit: String) -> Self {
        Self {
            run_id,
            base_commit,
            r#ref: None,
            ref_object: None,
        }
    }
}

/// A file's content as Orrery saw it beside one of Claude's edits (#1139): `sha256:\<hex>` of its
/// bytes, `absent` (no file), `other` (a link, a directory or another non-regular file) or
/// `unreadable`. Only two equal `sha256:` digests say two contents are the same.
pub type FileDigest = String;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DryRunFixturesAgents {
    DryRunAgentFixture(DryRunAgentFixture),
    List(Vec<DryRunAgentFixture>),
}

impl<'de> Deserialize<'de> for DryRunFixturesAgents {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(&value, &["artifacts", "fail"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::DryRunAgentFixture(inner));
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("DryRunFixturesAgents"))
    }
}

impl From<DryRunAgentFixture> for DryRunFixturesAgents {
    fn from(value: DryRunAgentFixture) -> Self {
        Self::DryRunAgentFixture(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum DryRunFixturesChoices {
    String(String),
    List(Vec<String>),
}

impl<'de> Deserialize<'de> for DryRunFixturesChoices {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string() {
            return types::read(value).map(Self::String);
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("DryRunFixturesChoices"))
    }
}

/// Every run of the tree, the root first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DryRunReportRuns {
    pub run_id: String,
    pub workflow_id: String,
    pub status: RunStatus,
}

/// Each choice made, by whom: live evaluation, a fixture, or a documented default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DryRunReportChoices {
    pub run_id: String,
    pub node_id: String,
    pub choice: String,
    pub source: String,
}

/// Options of a gate or decision that no visit in that run chose.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DryRunReportUntakenOptions {
    pub run_id: String,
    pub node_id: String,
    pub options: Vec<String>,
}

/// Edges out of a node the run reached that it never followed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DryRunReportUntakenEdges {
    pub run_id: String,
    pub from: String,
    pub to: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl DryRunReportUntakenEdges {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, from: String, to: String) -> Self {
        Self {
            run_id,
            from,
            to,
            label: None,
        }
    }
}

/// Nodes of a run's graph that no step of that run reached.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DryRunReportUnreachedNodes {
    pub run_id: String,
    pub node_ids: Vec<String>,
}

/// What was assumed in place of an agent, a person or the plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DryRunReportAssumptions {
    pub run_id: String,
    pub node_id: String,
    pub assumption: String,
    pub detail: String,
}

/// Steps that failed, unsupported nodes and invalid fixtures among them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DryRunReportFailures {
    pub run_id: String,
    pub node_id: String,
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DryRunSimulatedPromptsPrompts {
    pub run_id: String,
    pub node_id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

impl DryRunSimulatedPromptsPrompts {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, node_id: String, text: String) -> Self {
        Self {
            run_id,
            node_id,
            text,
            truncated: false,
        }
    }
}

/// This attempt's session branched the session of an earlier step of the run (#1140): that
/// step run, and which end of it (absent on a log written before the end was recorded).
/// `empty`: that step began with no history, so this one started fresh in its own checkout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepRunForkedFrom {
    pub step_run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub point: Option<StepRunForkedFromPoint>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub empty: bool,
}

impl StepRunForkedFrom {
    /// The fields without a default. The others have theirs.
    pub fn new(step_run_id: String) -> Self {
        Self {
            step_run_id,
            point: None,
            empty: false,
        }
    }
}

orrery_schema::string_enum! {
    pub enum StepRunForkedFromPoint {
        Start = "start",
        End = "end",
    }
}

/// Restoring this attempt's files (#1139): `started` from the moment Orrery asked Claude Code to
/// wind them back until the outcome is recorded. A `started` that never got its outcome stays
/// `started`, and no second restore is made for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum StepRunFilesRestore {
    Started(StepRunFilesRestoreStarted),
    Ended(StepRunFilesRestoreEnded),
}

impl<'de> Deserialize<'de> for StepRunFilesRestore {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("started") => types::read(value).map(Self::Started),
            Some("ended") => types::read(value).map(Self::Ended),
            _ => Err(types::unknown_tag("StepRunFilesRestore", "state", &value)),
        }
    }
}

impl StepRunFilesRestore {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Started(_) => "started",
            Self::Ended(_) => "ended",
        }
    }

    pub fn at(&self) -> &str {
        match self {
            Self::Started(inner) => &inner.at,
            Self::Ended(inner) => &inner.at,
        }
    }
}

impl From<StepRunFilesRestoreStarted> for StepRunFilesRestore {
    fn from(value: StepRunFilesRestoreStarted) -> Self {
        Self::Started(value)
    }
}

impl From<StepRunFilesRestoreEnded> for StepRunFilesRestore {
    fn from(value: StepRunFilesRestoreEnded) -> Self {
        Self::Ended(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct StepRunFilesRestoreStarted {
    pub at: String,
    pub files: Vec<String>,
}

impl Serialize for StepRunFilesRestoreStarted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "started")?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("files", &self.files)?;
        map.end()
    }
}

impl StepRunFilesRestoreStarted {
    pub const STATE: &'static str = "started";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepRunFilesRestoreEnded {
    pub outcome: FileRestoreOutcome,
    pub checkpoint: FileCheckpoint,
    pub files: Vec<FileRestoreFile>,
    /// Files Claude Code reported it left alone because a link or other non-regular file stood there.
    pub skipped_links: Option<i64>,
    /// The step's calls of other tools (a shell command, an MCP tool): no checkpoint holds their changes.
    pub not_restored: Vec<NotRestoredCall>,
    pub reason: Option<String>,
    pub at: String,
}

impl Serialize for StepRunFilesRestoreEnded {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("outcome", &self.outcome)?;
        map.serialize_entry("checkpoint", &self.checkpoint)?;
        map.serialize_entry("files", &self.files)?;
        if let Some(value) = &self.skipped_links {
            map.serialize_entry("skippedLinks", value)?;
        }
        map.serialize_entry("notRestored", &self.not_restored)?;
        if let Some(value) = &self.reason {
            map.serialize_entry("reason", value)?;
        }
        map.serialize_entry("state", "ended")?;
        map.serialize_entry("at", &self.at)?;
        map.end()
    }
}

impl StepRunFilesRestoreEnded {
    pub const STATE: &'static str = "ended";
}

impl StepRunFilesRestoreEnded {
    /// The fields without a default. The others have theirs.
    pub fn new(outcome: FileRestoreOutcome, checkpoint: FileCheckpoint, at: String) -> Self {
        Self {
            outcome,
            checkpoint,
            files: Vec::new(),
            skipped_links: None,
            not_restored: Vec::new(),
            reason: None,
            at,
        }
    }
}

/// An operator's side-effect review of this attempt (#357): `step.effect.reviewed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepRunEffectReview {
    pub decision: EffectReviewDecision,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<StepRunEffectReviewActor>,
}

impl StepRunEffectReview {
    /// The fields without a default. The others have theirs.
    pub fn new(decision: EffectReviewDecision, at: String) -> Self {
        Self {
            decision,
            at,
            note: None,
            actor: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepRunEffectReviewActor {
    pub principal_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
}

impl StepRunEffectReviewActor {
    /// The fields without a default. The others have theirs.
    pub fn new(principal_id: String) -> Self {
        Self {
            principal_id,
            credential_id: None,
        }
    }
}

/// One model id for the only agent in play, or agent id -> model id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RunOverridesModel {
    String(String),
    Map(IndexMap<String, String>),
}

impl<'de> Deserialize<'de> for RunOverridesModel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string() {
            return types::read(value).map(Self::String);
        }
        if value.is_object()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Map(inner));
        }
        Err(types::no_variant("RunOverridesModel"))
    }
}

orrery_schema::string_enum! {
    pub enum HumanInputRequestKind {
        Decision = "decision",
        Permission = "permission",
        Question = "question",
    }
}

/// `RunStatusSchema`
pub static RUN_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 643);
/// `StepStatusSchema`
pub static STEP_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 644);
/// `RunOutcomeSchema`
pub static RUN_OUTCOME_SCHEMA: Schema = Schema::at(&super::GRAPH, 645);
/// `WorkspaceSchema`
pub static WORKSPACE_SCHEMA: Schema = Schema::at(&super::GRAPH, 648);
/// `StepResultSchema`
pub static STEP_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 650);
/// `ErrorInfoSchema`
pub static ERROR_INFO_SCHEMA: Schema = Schema::at(&super::GRAPH, 652);
/// `ChildRunLinkSchema`
pub static CHILD_RUN_LINK_SCHEMA: Schema = Schema::at(&super::GRAPH, 654);
/// `BranchSkipReasonSchema`
pub static BRANCH_SKIP_REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 655);
/// `SkippedBranchSchema`
pub static SKIPPED_BRANCH_SCHEMA: Schema = Schema::at(&super::GRAPH, 656);
/// `EffectReviewDecisionSchema`
pub static EFFECT_REVIEW_DECISION_SCHEMA: Schema = Schema::at(&super::GRAPH, 657);
/// `FileCheckpointSchema`
pub static FILE_CHECKPOINT_SCHEMA: Schema = Schema::at(&super::GRAPH, 658);
/// `FileDigestSchema`
pub static FILE_DIGEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 659);
/// `FileRestoreStatusSchema`
pub static FILE_RESTORE_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 660);
/// `FileRestoreFileSchema`
pub static FILE_RESTORE_FILE_SCHEMA: Schema = Schema::at(&super::GRAPH, 661);
/// `NotRestoredCallSchema`
pub static NOT_RESTORED_CALL_SCHEMA: Schema = Schema::at(&super::GRAPH, 662);
/// `FileRestoreOutcomeSchema`
pub static FILE_RESTORE_OUTCOME_SCHEMA: Schema = Schema::at(&super::GRAPH, 663);
/// `FileRestoreSchema`
pub static FILE_RESTORE_SCHEMA: Schema = Schema::at(&super::GRAPH, 670);
/// `StepOriginSchema`
pub static STEP_ORIGIN_SCHEMA: Schema = Schema::at(&super::GRAPH, 671);
/// `RunOriginSchema`
pub static RUN_ORIGIN_SCHEMA: Schema = Schema::at(&super::GRAPH, 676);
/// `RunCoordinatorStatementSchema`
pub static RUN_COORDINATOR_STATEMENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 677);
/// `RunCoordinatorAttributionSchema`
pub static RUN_COORDINATOR_ATTRIBUTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 678);
/// `RunCoordinatorSchema`
pub static RUN_COORDINATOR_SCHEMA: Schema = Schema::at(&super::GRAPH, 679);
/// `RunCollaborationSchema`
pub static RUN_COLLABORATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 681);
/// `DryRunSchema`
pub static DRY_RUN_SCHEMA: Schema = Schema::at(&super::GRAPH, 682);
/// `DryRunAgentFixtureSchema`
pub static DRY_RUN_AGENT_FIXTURE_SCHEMA: Schema = Schema::at(&super::GRAPH, 687);
/// `DryRunFixturesSchema`
pub static DRY_RUN_FIXTURES_SCHEMA: Schema = Schema::at(&super::GRAPH, 697);
/// `DryRunReportSchema`
pub static DRY_RUN_REPORT_SCHEMA: Schema = Schema::at(&super::GRAPH, 712);
/// `DryRunSimulatedPromptsSchema`
pub static DRY_RUN_SIMULATED_PROMPTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 715);
/// `StepRunSchema`
pub static STEP_RUN_SCHEMA: Schema = Schema::at(&super::GRAPH, 739);
/// `RunOverridesSchema`
pub static RUN_OVERRIDES_SCHEMA: Schema = Schema::at(&super::GRAPH, 744);
/// `ReusedStepSchema`
pub static REUSED_STEP_SCHEMA: Schema = Schema::at(&super::GRAPH, 745);
/// `RunCheckpointSchema`
pub static RUN_CHECKPOINT_SCHEMA: Schema = Schema::at(&super::GRAPH, 749);
/// `RunActorSchema`
pub static RUN_ACTOR_SCHEMA: Schema = Schema::at(&super::GRAPH, 751);
/// `EvalIdText`
pub static EVAL_ID_TEXT_SCHEMA: Schema = Schema::at(&super::GRAPH, 752);
/// `EvalTrialSchema`
pub static EVAL_TRIAL_SCHEMA: Schema = Schema::at(&super::GRAPH, 753);
/// `RunSchema`
pub static RUN_SCHEMA: Schema = Schema::at(&super::GRAPH, 764);
/// `RunSummarySchema`
pub static RUN_SUMMARY_SCHEMA: Schema = Schema::at(&super::GRAPH, 765);
/// `GateOptionObjectSchema`
pub static GATE_OPTION_OBJECT_SCHEMA: Schema = Schema::at(&super::GRAPH, 766);
/// `GateOptionSchema`
pub static GATE_OPTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 769);
/// `HumanInputLiveIdentitySchema`
pub static HUMAN_INPUT_LIVE_IDENTITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 770);
/// `HumanInputRequestSchema`
pub static HUMAN_INPUT_REQUEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 775);
/// `RunStateSchema`
pub static RUN_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 779);
orrery_schema::parsed!(Workspace, WORKSPACE_SCHEMA);
orrery_schema::parsed!(StepResult, STEP_RESULT_SCHEMA);
orrery_schema::parsed!(ErrorInfo, ERROR_INFO_SCHEMA);
orrery_schema::parsed!(ChildRunLink, CHILD_RUN_LINK_SCHEMA);
orrery_schema::parsed!(SkippedBranch, SKIPPED_BRANCH_SCHEMA);
orrery_schema::parsed!(FileCheckpoint, FILE_CHECKPOINT_SCHEMA);
orrery_schema::parsed!(FileRestoreFile, FILE_RESTORE_FILE_SCHEMA);
orrery_schema::parsed!(NotRestoredCall, NOT_RESTORED_CALL_SCHEMA);
orrery_schema::parsed!(FileRestore, FILE_RESTORE_SCHEMA);
orrery_schema::parsed!(StepOrigin, STEP_ORIGIN_SCHEMA);
orrery_schema::parsed!(RunOrigin, RUN_ORIGIN_SCHEMA);
orrery_schema::parsed!(RunCoordinatorStatement, RUN_COORDINATOR_STATEMENT_SCHEMA);
orrery_schema::parsed!(RunCoordinator, RUN_COORDINATOR_SCHEMA);
orrery_schema::parsed!(RunCollaboration, RUN_COLLABORATION_SCHEMA);
orrery_schema::parsed!(DryRun, DRY_RUN_SCHEMA);
orrery_schema::parsed!(DryRunAgentFixture, DRY_RUN_AGENT_FIXTURE_SCHEMA);
orrery_schema::parsed!(DryRunFixtures, DRY_RUN_FIXTURES_SCHEMA);
orrery_schema::parsed!(DryRunReport, DRY_RUN_REPORT_SCHEMA);
orrery_schema::parsed!(DryRunSimulatedPrompts, DRY_RUN_SIMULATED_PROMPTS_SCHEMA);
orrery_schema::parsed!(StepRun, STEP_RUN_SCHEMA);
orrery_schema::parsed!(RunOverrides, RUN_OVERRIDES_SCHEMA);
orrery_schema::parsed!(ReusedStep, REUSED_STEP_SCHEMA);
orrery_schema::parsed!(RunCheckpoint, RUN_CHECKPOINT_SCHEMA);
orrery_schema::parsed!(RunActor, RUN_ACTOR_SCHEMA);
orrery_schema::parsed!(EvalTrial, EVAL_TRIAL_SCHEMA);
orrery_schema::parsed!(Run, RUN_SCHEMA);
orrery_schema::parsed!(RunSummary, RUN_SUMMARY_SCHEMA);
orrery_schema::parsed!(HumanInputLiveIdentity, HUMAN_INPUT_LIVE_IDENTITY_SCHEMA);
orrery_schema::parsed!(HumanInputRequest, HUMAN_INPUT_REQUEST_SCHEMA);
orrery_schema::parsed!(RunState, RUN_STATE_SCHEMA);
