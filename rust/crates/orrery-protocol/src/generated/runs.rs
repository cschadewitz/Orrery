//! Generated from packages/protocol/src/runs.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::status::DisplayStatus;
use super::version::ProtocolVersion;
use super::views::{ArtifactView, ViewError, WorkItemView};
use orrery_model::generated::events_events::OrreryEvent;
use orrery_model::generated::model_actor_via::ActorVia;
use orrery_model::generated::model_one_off::{RunOneOff, RunTurnLimit};
use orrery_model::generated::model_run::{EvalTrial, RunOutcome, Workspace};
use orrery_model::generated::model_run_provenance::RunProvenance;

pub const RUNS_LIST_METHOD: &str = "runs.list";

pub const RUNS_GET_METHOD: &str = "runs.get";

pub const RUNS_EVENTS_METHOD: &str = "runs.events";

/// A facet the daemon can not answer for one run yet. It says so, with why, rather than
/// sending a zero a screen would draw as "idle" or "free" (#340).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UnavailableFacet {
    /// `not-collected`: nothing in this daemon measures it per run today.
    pub reason: UnavailableFacetReason,
}

impl Serialize for UnavailableFacet {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "unavailable")?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl UnavailableFacet {
    pub const STATE: &'static str = "unavailable";
}

/// Step attempts of one run by where they stand, counted from the log (#340). Honest counts,
/// never a percentage: a workflow can branch, loop and fan out, so how many steps are still to
/// come is not known until the run has taken them, and nothing here pretends otherwise.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunProgressView {
    /// Every step attempt the run has scheduled so far.
    pub attempts: i64,
    pub completed: i64,
    /// Failed attempts, retried or not.
    pub failed: i64,
    /// Scheduled or running.
    pub active: i64,
    pub waiting: i64,
    /// Skipped or cancelled.
    pub skipped: i64,
}

/// The tokens a run's agents reported using (2.185, #345), summed over its own sessions. Models do not
/// count or price tokens alike, so a sum over different agents compares with nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunTokensView {
    /// Every input token, cached ones included.
    pub input: i64,
    /// The part of `input` read from a provider's cache.
    pub cached_input: i64,
    /// The part of `input` written to one, over the sessions whose agent says. Absent when none did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<i64>,
    pub output: i64,
    /// How many of the run's `sessions` are in these sums, at least one. The rest did not report.
    pub counted: i64,
    /// How many of those said their own totals leave work out (a Codex session's subagents).
    pub partial: i64,
}

impl RunTokensView {
    /// The fields without a default. The others have theirs.
    pub fn new(input: i64, cached_input: i64, output: i64, counted: i64, partial: i64) -> Self {
        Self {
            input,
            cached_input,
            cache_write: None,
            output,
            counted,
            partial,
        }
    }
}

/// What a run's agents reported spending (2.165, #1820). Every figure is an agent's own estimate
/// for its session, never a bill, and only the run's own sessions are in it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunUsageView {
    /// The reported costs summed per currency. Empty: none is known, which is not zero.
    pub costs: Vec<RunUsageViewCosts>,
    /// Agent sessions of this run that took a turn.
    pub sessions: i64,
    /// How many of them are in `costs`. Fewer than `sessions`: `costs` is not the whole spend. A
    /// session is left out when it reported nothing, or when it is a fork and how much of its total
    /// its source had already spent is not known.
    pub counted: i64,
    /// Child runs this run started. Their sessions are in their own logs, not in `costs`.
    pub child_runs: i64,
    /// Absent when no session's tokens are known, and from a daemon before 2.185: not zero.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<RunTokensView>,
}

impl RunUsageView {
    /// The fields without a default. The others have theirs.
    pub fn new(costs: Vec<RunUsageViewCosts>, sessions: i64, counted: i64, child_runs: i64) -> Self {
        Self {
            costs,
            sessions,
            counted,
            child_runs,
            tokens: None,
        }
    }
}

/// What an operations view needs on top of a row (protocol 2.3, #340). Sent only when the
/// caller asks with `operations: true`, so a plain list costs what it always has.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunOperationsView {
    /// The highest sequence number in the run's log: the cursor this row is current as of.
    pub last_seq: i64,
    /// The timestamp of that last event, agent output included.
    pub last_activity_at: String,
    pub progress: RunProgressView,
    /// Who holds the run's lease, when anyone does. Absent: no process has claimed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<RunOperationsViewOwner>,
    /// `runs.get` only: what the run's agents reported spending, current as of `lastSeq` (2.165,
    /// #1820). A row of `runs.list` leaves it out, because it is read from the agent output a list
    /// never reads. Absent from an older daemon, and for a run with more reports than the daemon
    /// reads: never a partial figure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<RunUsageView>,
    /// Per-run host load and usage the daemon measures itself: none, so never a zero. `usage` here
    /// keeps its one 2.3 value, which an older client parses closed; what agents report is `usage` above.
    pub facets: RunOperationsViewFacets,
}

impl RunOperationsView {
    /// The fields without a default. The others have theirs.
    pub fn new(
        last_seq: i64,
        last_activity_at: String,
        progress: RunProgressView,
        facets: RunOperationsViewFacets,
    ) -> Self {
        Self {
            last_seq,
            last_activity_at,
            progress,
            owner: None,
            usage: None,
            facets,
        }
    }
}

/// One run as a row: the run list, the child rows of a run tree, an attention card's origin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummaryView {
    pub id: String,
    /// What to call this run in a list. The work item's title when it has one, else the
    /// request's title, else the workflow id - never an id alone when something better exists,
    /// and never invented.
    pub name: String,
    pub workflow_id: String,
    pub workflow_version: String,
    /// `runs.get` only: a version of the run's workflow is on disk and it is not the recorded
    /// `workflowVersion`, so the run runs (and resumes) on the stored definition it started with
    /// (#179). False when the workflow is not registered at all. Absent on `runs.list`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_pinned: Option<bool>,
    pub status: DisplayStatus,
    /// Present once the run has finished; `status` already accounts for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<RunOutcome>,
    /// `step.waiting.on` of the step the run is parked on (`human-input`, `dependencies`, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<String>,
    /// Free-text detail of that wait, when the engine recorded one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_detail: Option<String>,
    /// When the run entered the wait it is in now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_since: Option<String>,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    /// Finished runs: start to finish. Live runs: start to `asOf` of the result carrying this.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_step_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item: Option<WorkItemView>,
    /// The agent of the most recently opened session in this run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ViewError>,
    /// Protocol 2.3: present only when `runs.list` or `runs.get` was asked for `operations`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operations: Option<RunOperationsView>,
    /// A checkpoint attempt (#357, protocol 2.5): the failed run and the completed step it started after.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<RunSummaryViewCheckpoint>,
    /// A delegated run (#883, protocol 2.6): the parent workspace, run and step it was started for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<RunSummaryViewOrigin>,
    /// Protocol 2.87 (#1893, flag `coordinator`): the coordinator workspace, thread and action this run
    /// was admitted through, from its `run.created`, with how this daemon knows it. `verified`: this
    /// daemon's own coordinator made the call for an approved action. `caller-reported`: the admitting
    /// caller (a linked daemon's coordinator) stated it and nothing has verified it; a client shows it
    /// as that caller's report, never as a run started through the coordinator. Never authority.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator: Option<RunSummaryViewCoordinator>,
    /// A dry run (#183, protocol 2.8): simulated with fixtures, never work. The exact definition
    /// and draft revision it simulated, so a client can tell when later edits made it stale.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<RunSummaryViewDryRun>,
    /// Protocol 2.173 (#2465, incubating flag `evals`): the eval trial this run is, or runs under. A
    /// real run, listed only when asked for (`runs.list` `evalTrials`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eval_trial: Option<EvalTrial>,
    /// Protocol 2.179 (#2440, incubating flag `one-off-workflows`): the root run of a one-off workflow,
    /// with the task it was written for and its graph's digest. Its `workflowId` names no saved
    /// workflow, and nothing but a new approval starts it again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub one_off: Option<RunOneOff>,
    /// Protocol 2.179 (#2443): the most agent turns this run and the runs below it may take.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_limit: Option<RunTurnLimit>,
    /// Protocol 2.14 (#365): the verified principal that started this run, from its
    /// `run.created`. Absent when nobody authenticated started it (a run the CLI ran in process,
    /// a child run, a log from before 2.14) - never a guess. A principal id, never a credential.
    /// Protocol 2.85 (#1885): `via` names the coordinator thread and action when the daemon made the
    /// call for an approved coordinator action; the principal is the person who approved it.
    /// Protocol 2.135 (#1943, experimental flag `hooks`): or `{ hook, delivery }`, an `orrery` hook's
    /// call; the principal is the one that trusted the hook. Sent only to a client at 2.135 or later
    /// (`actorViaFor`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_by: Option<RunSummaryViewStartedBy>,
    /// Protocol 2.14 (#365): the verified principal that cancelled this run, likewise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cancelled_by: Option<RunSummaryViewCancelledBy>,
    /// Protocol 2.81 (#1852, flag `feedback-triggers`): the feedback batch this run was admitted
    /// for, from the dispatch intent that recorded its run id. Never read from the run's own vars or
    /// its principal's name, so a run that merely looks like one carries none. Ids only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger: Option<RunSummaryViewTrigger>,
}

impl RunSummaryView {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        name: String,
        workflow_id: String,
        workflow_version: String,
        status: DisplayStatus,
        created_at: String,
    ) -> Self {
        Self {
            id,
            name,
            workflow_id,
            workflow_version,
            workflow_pinned: None,
            status,
            outcome: None,
            waiting_on: None,
            waiting_detail: None,
            waiting_since: None,
            created_at,
            started_at: None,
            finished_at: None,
            duration_ms: None,
            parent_run_id: None,
            parent_step_run_id: None,
            request_id: None,
            work_item: None,
            agent_id: None,
            error: None,
            operations: None,
            checkpoint: None,
            origin: None,
            coordinator: None,
            dry_run: None,
            eval_trial: None,
            one_off: None,
            turn_limit: None,
            started_by: None,
            cancelled_by: None,
            trigger: None,
        }
    }
}

orrery_schema::string_enum! {
    /// Whether a list shows the runs of eval trials (protocol 2.173, #2465). `only` shows nothing else.
    pub enum EvalTrialsFilter {
        Exclude = "exclude",
        Include = "include",
        Only = "only",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsListParams {
    /// Keep only these display statuses. Empty or absent means all of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<DisplayStatus>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
    /// Only the children of this run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    /// Only runs with no parent - the top level of the run list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roots: Option<bool>,
    /// Protocol 2.3: keep only finished runs with one of these outcomes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Vec<RunOutcome>>,
    /// Protocol 2.3: only runs of this workflow, and of this version of it when given.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_version: Option<String>,
    /// Protocol 2.3: only runs created at or after this instant (ISO 8601).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_from: Option<String>,
    /// Protocol 2.3: only runs created before this instant (ISO 8601).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_to: Option<String>,
    /// Protocol 2.3: add `operations` to every returned row (#340).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operations: Option<bool>,
    /// Protocol 2.3: only these runs. A page over a known set - the rows a client already decided
    /// to show - rather than a search; ids that match nothing are simply absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_ids: Option<Vec<String>>,
    /// Protocol 2.8: continue after this row (#340). The `nextCursor` of the page before, or
    /// `runsListCursor(row)` of the last row a client holds. Unlike `offset` it names a place in
    /// the order rather than a count, so runs created while a person pages back through history
    /// do not shift the next page onto rows already shown. `offset` still applies after it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Protocol 2.9 (#183): whether dry runs are listed. `exclude` unless the call names its runs
    /// (`runIds`) or a parent (`parentRunId`), where it is `include`; `only` lists nothing else.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dry_runs: Option<RunsListParamsDryRuns>,
    /// Protocol 2.173 (#2465): whether the runs of eval trials are listed, with the same defaults as
    /// `dryRuns`: `exclude`, or `include` when the call names its runs or a parent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eval_trials: Option<EvalTrialsFilter>,
    /// Newest first, from `offset`.
    pub limit: i64,
    pub offset: i64,
}

impl Default for RunsListParams {
    fn default() -> Self {
        Self {
            status: None,
            request_id: None,
            work_item_id: None,
            parent_run_id: None,
            roots: None,
            outcome: None,
            workflow_id: None,
            workflow_version: None,
            created_from: None,
            created_to: None,
            operations: None,
            run_ids: None,
            cursor: None,
            dry_runs: None,
            eval_trials: None,
            limit: 100,
            offset: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsListResult {
    /// Newest first (by creation), the `limit` runs after `offset`.
    pub runs: Vec<RunSummaryView>,
    /// How many runs match the filter, so a client can page without asking again.
    pub total: i64,
    /// Protocol 2.8: the `cursor` for the next page, present when more rows follow this one. A
    /// cursor counts nothing, so `total` stays the whole filter's count, before and after it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// The daemon's clock when it answered; the base for every elapsed time in the result.
    pub as_of: String,
}

impl RunsListResult {
    /// The fields without a default. The others have theirs.
    pub fn new(runs: Vec<RunSummaryView>, total: i64, as_of: String) -> Self {
        Self {
            runs,
            total,
            next_cursor: None,
            as_of,
        }
    }
}

/// A child run hanging off a container step, with enough to draw its row without a second call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildRunView {
    pub run_id: String,
    pub name: String,
    pub status: DisplayStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<RunOutcome>,
    /// Loop index, branch name or work-item slug - the key the container fanned out on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
    /// True when a resumed attempt re-attached to a child an interrupted attempt had spawned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resumed: Option<bool>,
}

impl ChildRunView {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, name: String, status: DisplayStatus) -> Self {
        Self {
            run_id,
            name,
            status,
            outcome: None,
            branch: None,
            work_item_id: None,
            resumed: None,
        }
    }
}

/// A fan-out branch that never became a child run. Part of the tree: the whole fan-out is shown, not just the part that ran.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedBranchView {
    pub branch: String,
    pub reason: SkippedBranchViewReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
}

impl SkippedBranchView {
    /// The fields without a default. The others have theirs.
    pub fn new(branch: String, reason: SkippedBranchViewReason) -> Self {
        Self {
            branch,
            reason,
            work_item_id: None,
        }
    }
}

/// One step run - that is, one *attempt* at one node. A re-attempted node has one of these
/// per attempt, all with the same `nodeId` and ascending `attempt`; the tree groups them by
/// `nodeId` (and `iteration`, inside a loop) and shows the highest attempt by default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepView {
    pub id: String,
    pub run_id: String,
    pub node_id: String,
    pub node_type: String,
    pub attempt: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iteration: Option<i64>,
    pub status: DisplayStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<String>,
    pub scheduled_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    /// Start to finish, or start to `asOf` while the step is still going.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// The model the step's session was opened on, when the log records one (v0.6.0 on).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,
    pub input_artifact_ids: Vec<String>,
    pub output_artifact_ids: Vec<String>,
    /// What a decision or gate settled on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
    /// Closing message of a terminal step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ViewError>,
    pub children: Vec<ChildRunView>,
    pub skipped_branches: Vec<SkippedBranchView>,
    /// Protocol 2.5 (#357): this step was reused by a checkpoint attempt from that attempt of
    /// another run. It did not run here; its result is the one recorded there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reused_from: Option<StepViewReusedFrom>,
    /// Protocol 2.66 (#1140): this attempt's agent session is a fork of the session of an earlier
    /// step run of the same run, kept up to that step's `start` or `end` (absent when the log did
    /// not record which). `empty`: that step began with no history, so this one started fresh.
    /// The app shows such a step as a sibling attempt of the step it forked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<StepViewForkedFrom>,
    /// The children the reused step had where it ran. History only: this run owns none of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reused_children: Option<Vec<ChildRunView>>,
    /// Protocol 2.5 (#357): an operator's review of this attempt's possible effects outside Orrery.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effect_review: Option<StepViewEffectReview>,
}

impl StepView {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        run_id: String,
        node_id: String,
        node_type: String,
        attempt: i64,
        status: DisplayStatus,
        scheduled_at: String,
        input_artifact_ids: Vec<String>,
        output_artifact_ids: Vec<String>,
        children: Vec<ChildRunView>,
        skipped_branches: Vec<SkippedBranchView>,
    ) -> Self {
        Self {
            id,
            run_id,
            node_id,
            node_type,
            attempt,
            iteration: None,
            status,
            waiting_on: None,
            scheduled_at,
            started_at: None,
            finished_at: None,
            duration_ms: None,
            agent_id: None,
            model: None,
            agent_session_id: None,
            input_artifact_ids,
            output_artifact_ids,
            choice: None,
            message: None,
            error: None,
            children,
            skipped_branches,
            reused_from: None,
            forked_from: None,
            reused_children: None,
            effect_review: None,
        }
    }
}

/// One node of the workflow as this run actually took it - the overlay the workflow viewer
/// draws over the graph (#177), in the order the run visited the nodes.
///
/// It is a projection of `steps` and not a second source: one entry per step run, so a node
/// retried three times is three entries with the same `nodeId` and ascending `attempt`, and a
/// node the run never reached has no entry at all (which is what lets the viewer grey the
/// untaken nodes). Its reason for existing beside `steps` is `viaEdge`: which edge of the
/// *definition* the run came in on, which no step run records and which a client could only
/// recover by holding the workflow and the run side by side and re-deriving it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunTraversalView {
    pub node_id: String,
    /// The step run this visit is - the id `runs.events({ stepRunId })` pages the output of.
    pub step_run_id: String,
    pub attempt: i64,
    pub status: DisplayStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    /// The definition's edge the run arrived on: the edge from the previously visited node to
    /// this one. Absent for the first node, for a visit no edge explains (a retry of the same
    /// node, a run resumed into the middle of a graph), and for a run whose workflow this
    /// daemon no longer has - the edge is read off the definition, and a definition that is not
    /// registered yields no edge rather than an invented one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via_edge: Option<RunTraversalViewViaEdge>,
    /// The child runs this visit spawned, when it is a container node (`loop`, `parallel`,
    /// `subworkflow`): `child.spawned` records them, so expanding a subworkflow on the canvas
    /// is a link and not a search. Absent when the visit spawned none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub child_run_ids: Option<Vec<String>>,
}

impl RunTraversalView {
    /// The fields without a default. The others have theirs.
    pub fn new(node_id: String, step_run_id: String, attempt: i64, status: DisplayStatus) -> Self {
        Self {
            node_id,
            step_run_id,
            attempt,
            status,
            started_at: None,
            ended_at: None,
            via_edge: None,
            child_run_ids: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsGetParams {
    pub run_id: String,
    /// Protocol 2.3: add `operations` to `run` (#340).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operations: Option<bool>,
}

impl RunsGetParams {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String) -> Self {
        Self {
            run_id,
            operations: None,
        }
    }
}

/// Evidence about an admitted first execution, never a promise of current attachment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmissionExecutionView {
    pub state: AdmissionExecutionViewState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<AdmissionExecutionViewReason>,
}

impl AdmissionExecutionView {
    /// The fields without a default. The others have theirs.
    pub fn new(state: AdmissionExecutionViewState) -> Self {
        Self { state, reason: None }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsGetResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admission_execution: Option<AdmissionExecutionView>,
    /// Opaque server-issued CAS guard for a supported durable boundary; never an authorization grant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub continuation: Option<RunsGetResultContinuation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<RunProvenance>,
    pub run: RunSummaryView,
    pub workspace: Workspace,
    /// The run's variables, as the run detail panel shows them.
    pub vars: IndexMap<String, Value>,
    /// Every step run, in scheduling order.
    pub steps: Vec<StepView>,
    /// The path this run took through its workflow, in node order (protocol 1.7, #174).
    /// Optional on the wire: a daemon older than 1.7 does not send it, and a viewer that has
    /// not got it draws the graph without an overlay rather than failing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub traversal: Option<Vec<RunTraversalView>>,
    /// Every artifact the run recorded, newest last.
    pub artifacts: Vec<ArtifactView>,
    /// The sequence number this projection is current as of - the timeline's cursor.
    pub last_seq: i64,
    pub as_of: String,
}

impl RunsGetResult {
    /// The fields without a default. The others have theirs.
    pub fn new(
        run: RunSummaryView,
        workspace: Workspace,
        vars: IndexMap<String, Value>,
        steps: Vec<StepView>,
        artifacts: Vec<ArtifactView>,
        last_seq: i64,
        as_of: String,
    ) -> Self {
        Self {
            admission_execution: None,
            continuation: None,
            provenance: None,
            run,
            workspace,
            vars,
            steps,
            traversal: None,
            artifacts,
            last_seq,
            as_of,
        }
    }
}

/// One page of a run's event log, by sequence number, in either direction: `after` walks
/// forward (the live timeline tailing a run), `before` walks backward (scrolling up through
/// a long history). Giving both is an error - a page has one anchor.
///
/// `stepRunId` is how a step's output pane reads: a step's output is its `agent.update`
/// events, so it is a filter on this log rather than a method of its own. One method means
/// one cursor semantics, which is what lets "load earlier output" and "tail the run" be the
/// same paging code (#158).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsEventsParams {
    pub run_id: String,
    /// Events with `seq` greater than this, oldest first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<i64>,
    /// Events with `seq` less than this: the `limit` events *immediately* before it, still oldest first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<i64>,
    /// Only these event types. An unknown type matches nothing rather than failing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub types: Option<Vec<String>>,
    /// Only events about this step run - which is what a step's output *is*: the
    /// `agent.update` events it appended, in the run's own sequence. Run-level events
    /// (`run.*`, `vars.set`) are about no step and so match nothing. Composes with `types`
    /// as an AND, and an unknown step run matches nothing rather than failing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    /// Protocol 2.5: the protocol this client reads events in. Event types added after it are
    /// withheld (`EVENT_TYPES_SINCE`); absent means 2.0. Cursors are unaffected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProtocolVersion>,
    pub limit: i64,
}

impl RunsEventsParams {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String) -> Self {
        Self {
            run_id,
            after: None,
            before: None,
            types: None,
            step_run_id: None,
            protocol: None,
            limit: 200,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsEventsResult {
    /// Oldest first, whichever direction the page was taken in.
    pub events: Vec<OrreryEvent>,
    /// Pass as `after` for the next page forward; absent when the page is empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<i64>,
    /// Pass as `before` for the next page backward; absent when the page is empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prev_cursor: Option<i64>,
    /// Whether the log continues past this page, in the direction it was taken.
    pub has_more: bool,
    /// The highest sequence number in the run, filter or no filter: the timeline's cursor.
    pub last_seq: i64,
    pub as_of: String,
}

impl RunsEventsResult {
    /// The fields without a default. The others have theirs.
    pub fn new(events: Vec<OrreryEvent>, has_more: bool, last_seq: i64, as_of: String) -> Self {
        Self {
            events,
            next_cursor: None,
            prev_cursor: None,
            has_more,
            last_seq,
            as_of,
        }
    }
}

orrery_schema::string_enum! {
    /// `not-collected`: nothing in this daemon measures it per run today.
    pub enum UnavailableFacetReason {
        NotCollected = "not-collected",
    }
}

/// The reported costs summed per currency. Empty: none is known, which is not zero.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunUsageViewCosts {
    pub currency: String,
    pub amount: f64,
}

/// Who holds the run's lease, when anyone does. Absent: no process has claimed it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunOperationsViewOwner {
    pub holder: String,
    pub host: String,
    pub since: String,
    /// The holder stopped heartbeating; the run's status says `stale` when it matters.
    pub lapsed: bool,
}

/// Per-run host load and usage the daemon measures itself: none, so never a zero. `usage` here
/// keeps its one 2.3 value, which an older client parses closed; what agents report is `usage` above.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunOperationsViewFacets {
    pub host: UnavailableFacet,
    pub usage: UnavailableFacet,
}

/// A checkpoint attempt (#357, protocol 2.5): the failed run and the completed step it started after.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummaryViewCheckpoint {
    pub run_id: String,
    pub step_run_id: String,
}

/// A delegated run (#883, protocol 2.6): the parent workspace, run and step it was started for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummaryViewOrigin {
    pub workspace_id: String,
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
}

impl RunSummaryViewOrigin {
    /// The fields without a default. The others have theirs.
    pub fn new(workspace_id: String, run_id: String) -> Self {
        Self {
            workspace_id,
            run_id,
            step_run_id: None,
        }
    }
}

/// Protocol 2.87 (#1893, flag `coordinator`): the coordinator workspace, thread and action this run
/// was admitted through, from its `run.created`, with how this daemon knows it. `verified`: this
/// daemon's own coordinator made the call for an approved action. `caller-reported`: the admitting
/// caller (a linked daemon's coordinator) stated it and nothing has verified it; a client shows it
/// as that caller's report, never as a run started through the coordinator. Never authority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummaryViewCoordinator {
    pub workspace_id: String,
    pub thread_id: String,
    pub action_id: String,
    pub attribution: RunSummaryViewCoordinatorAttribution,
}

orrery_schema::string_enum! {
    pub enum RunSummaryViewCoordinatorAttribution {
        Verified = "verified",
        CallerReported = "caller-reported",
    }
}

/// A dry run (#183, protocol 2.8): simulated with fixtures, never work. The exact definition
/// and draft revision it simulated, so a client can tell when later edits made it stale.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummaryViewDryRun {
    pub definition_revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_revision: Option<i64>,
}

impl RunSummaryViewDryRun {
    /// The fields without a default. The others have theirs.
    pub fn new(definition_revision: String) -> Self {
        Self {
            definition_revision,
            draft_revision: None,
        }
    }
}

/// Protocol 2.14 (#365): the verified principal that started this run, from its
/// `run.created`. Absent when nobody authenticated started it (a run the CLI ran in process,
/// a child run, a log from before 2.14) - never a guess. A principal id, never a credential.
/// Protocol 2.85 (#1885): `via` names the coordinator thread and action when the daemon made the
/// call for an approved coordinator action; the principal is the person who approved it.
/// Protocol 2.135 (#1943, experimental flag `hooks`): or `{ hook, delivery }`, an `orrery` hook's
/// call; the principal is the one that trusted the hook. Sent only to a client at 2.135 or later
/// (`actorViaFor`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummaryViewStartedBy {
    pub principal_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<ActorVia>,
}

impl RunSummaryViewStartedBy {
    /// The fields without a default. The others have theirs.
    pub fn new(principal_id: String) -> Self {
        Self {
            principal_id,
            via: None,
        }
    }
}

/// Protocol 2.14 (#365): the verified principal that cancelled this run, likewise.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummaryViewCancelledBy {
    pub principal_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<ActorVia>,
}

impl RunSummaryViewCancelledBy {
    /// The fields without a default. The others have theirs.
    pub fn new(principal_id: String) -> Self {
        Self {
            principal_id,
            via: None,
        }
    }
}

/// Protocol 2.81 (#1852, flag `feedback-triggers`): the feedback batch this run was admitted
/// for, from the dispatch intent that recorded its run id. Never read from the run's own vars or
/// its principal's name, so a run that merely looks like one carries none. Ids only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummaryViewTrigger {
    pub binding_id: String,
    pub repository_id: i64,
    pub pr_number: i64,
    pub batch_id: String,
}

orrery_schema::string_enum! {
    /// Protocol 2.9 (#183): whether dry runs are listed. `exclude` unless the call names its runs
    /// (`runIds`) or a parent (`parentRunId`), where it is `include`; `only` lists nothing else.
    pub enum RunsListParamsDryRuns {
        Exclude = "exclude",
        Include = "include",
        Only = "only",
    }
}

orrery_schema::string_enum! {
    pub enum SkippedBranchViewReason {
        Dependency = "dependency",
        FailFast = "failFast",
        Claimed = "claimed",
    }
}

/// Protocol 2.5 (#357): this step was reused by a checkpoint attempt from that attempt of
/// another run. It did not run here; its result is the one recorded there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepViewReusedFrom {
    pub run_id: String,
    pub step_run_id: String,
}

/// Protocol 2.66 (#1140): this attempt's agent session is a fork of the session of an earlier
/// step run of the same run, kept up to that step's `start` or `end` (absent when the log did
/// not record which). `empty`: that step began with no history, so this one started fresh.
/// The app shows such a step as a sibling attempt of the step it forked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepViewForkedFrom {
    pub step_run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub point: Option<StepViewForkedFromPoint>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub empty: bool,
}

impl StepViewForkedFrom {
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
    pub enum StepViewForkedFromPoint {
        Start = "start",
        End = "end",
    }
}

/// Protocol 2.5 (#357): an operator's review of this attempt's possible effects outside Orrery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepViewEffectReview {
    pub decision: StepViewEffectReviewDecision,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl StepViewEffectReview {
    /// The fields without a default. The others have theirs.
    pub fn new(decision: StepViewEffectReviewDecision, at: String) -> Self {
        Self {
            decision,
            at,
            note: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum StepViewEffectReviewDecision {
        RunAgain = "run-again",
        Abandon = "abandon",
    }
}

/// The definition's edge the run arrived on: the edge from the previously visited node to
/// this one. Absent for the first node, for a visit no edge explains (a retry of the same
/// node, a run resumed into the middle of a graph), and for a run whose workflow this
/// daemon no longer has - the edge is read off the definition, and a definition that is not
/// registered yields no edge rather than an invented one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunTraversalViewViaEdge {
    pub from: String,
    pub to: String,
}

orrery_schema::string_enum! {
    pub enum AdmissionExecutionViewState {
        Pending = "pending",
        Started = "started",
        Uncertain = "uncertain",
    }
}

orrery_schema::string_enum! {
    pub enum AdmissionExecutionViewReason {
        LegacyEvidence = "legacy-evidence",
        EvidenceUnavailable = "evidence-unavailable",
    }
}

/// Opaque server-issued CAS guard for a supported durable boundary; never an authorization grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsGetResultContinuation {
    pub expected_boundary: String,
}

/// `UnavailableFacetSchema`
pub static UNAVAILABLE_FACET_SCHEMA: Schema = Schema::at(&super::GRAPH, 17);
/// `RunProgressViewSchema`
pub static RUN_PROGRESS_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 18);
/// `RunTokensViewSchema`
pub static RUN_TOKENS_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 20);
/// `RunUsageViewSchema`
pub static RUN_USAGE_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 25);
/// `RunOperationsViewSchema`
pub static RUN_OPERATIONS_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 31);
/// `RunSummaryViewSchema`
pub static RUN_SUMMARY_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 56);
/// `EvalTrialsFilterSchema`
pub static EVAL_TRIALS_FILTER_SCHEMA: Schema = Schema::at(&super::GRAPH, 57);
/// `RunsListParamsSchema`
pub static RUNS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 75);
/// `RunsListResultSchema`
pub static RUNS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 77);
/// `ChildRunViewSchema`
pub static CHILD_RUN_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 78);
/// `SkippedBranchViewSchema`
pub static SKIPPED_BRANCH_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 80);
/// `StepViewSchema`
pub static STEP_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 94);
/// `RunTraversalViewSchema`
pub static RUN_TRAVERSAL_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 98);
/// `RunsGetParamsSchema`
pub static RUNS_GET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 99);
/// `AdmissionExecutionViewSchema`
pub static ADMISSION_EXECUTION_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 103);
/// `RunsGetResultSchema`
pub static RUNS_GET_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 115);
/// `RunsEventsParamsSchema`
pub static RUNS_EVENTS_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 120);
/// `RunsEventsResultSchema`
pub static RUNS_EVENTS_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 122);
orrery_schema::parsed!(UnavailableFacet, UNAVAILABLE_FACET_SCHEMA);
orrery_schema::parsed!(RunProgressView, RUN_PROGRESS_VIEW_SCHEMA);
orrery_schema::parsed!(RunTokensView, RUN_TOKENS_VIEW_SCHEMA);
orrery_schema::parsed!(RunUsageView, RUN_USAGE_VIEW_SCHEMA);
orrery_schema::parsed!(RunOperationsView, RUN_OPERATIONS_VIEW_SCHEMA);
orrery_schema::parsed!(RunSummaryView, RUN_SUMMARY_VIEW_SCHEMA);
orrery_schema::parsed!(RunsListParams, RUNS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(RunsListResult, RUNS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(ChildRunView, CHILD_RUN_VIEW_SCHEMA);
orrery_schema::parsed!(SkippedBranchView, SKIPPED_BRANCH_VIEW_SCHEMA);
orrery_schema::parsed!(StepView, STEP_VIEW_SCHEMA);
orrery_schema::parsed!(RunTraversalView, RUN_TRAVERSAL_VIEW_SCHEMA);
orrery_schema::parsed!(RunsGetParams, RUNS_GET_PARAMS_SCHEMA);
orrery_schema::parsed!(AdmissionExecutionView, ADMISSION_EXECUTION_VIEW_SCHEMA);
orrery_schema::parsed!(RunsGetResult, RUNS_GET_RESULT_SCHEMA);
orrery_schema::parsed!(RunsEventsParams, RUNS_EVENTS_PARAMS_SCHEMA);
orrery_schema::parsed!(RunsEventsResult, RUNS_EVENTS_RESULT_SCHEMA);
