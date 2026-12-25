//! Generated from packages/protocol/src/control.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

use super::live_input::LiveDecisionTarget;
use super::runs::RunSummaryView;
use orrery_model::generated::model_agent::PermissionRule;

pub const INPUTS_ANSWER_METHOD: &str = "inputs.answer";

pub const RUNS_RESUME_METHOD: &str = "runs.resume";

pub const RUNS_CANCEL_METHOD: &str = "runs.cancel";

pub const RUNS_START_METHOD: &str = "runs.start";

/// What an "always" answer means, said by the client rather than derived from an option id.
/// `allow` and `deny` are the two rule decisions a sidecar can hold; `ask` is what a rule
/// produces, never what one records.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlwaysDecision {
    pub decision: AlwaysDecisionDecision,
    /// How long the standing rule lasts, in milliseconds from when the daemon writes it
    /// (protocol 2.8, #702). Absent: until somebody removes it. A duration rather than an
    /// instant so the client's clock never decides when a grant ends; the daemon stamps the
    /// rule's `expiresAt` from its own. Capped at `MAX_PERMISSION_RULE_LIFETIME_MS` (90 days).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    /// The `ref` of the `OpenInputView.standing` preview the person reviewed for this direction
    /// (protocol 2.8, #702). Required by a 2.8 daemon: it saves the rule that preview showed or
    /// nothing, refusing with `CONFIG_STALE` when the rule changed so the person reviews again.
    /// Optional in the schema only so a 2.7 client's answer parses and is refused by name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_ref: Option<String>,
}

impl AlwaysDecision {
    /// The fields without a default. The others have theirs.
    pub fn new(decision: AlwaysDecisionDecision) -> Self {
        Self {
            decision,
            duration_ms: None,
            preview_ref: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputsAnswerParams {
    /// Required for live callbacks; copied exactly from inputs.list, never inferred.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live: Option<LiveDecisionTarget>,
    /// The `OpenInputView.id` being answered.
    pub request_id: String,
    /// Narrows the search to one run and its descendants. Optional: an id is unique either way.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// An option's `id`. For a free-text question (no options) it is the text.
    pub option_id: String,
    /// A free-text note the person added: why this option, not which one. It does not reach the
    /// workflow, which branches on the option id alone.
    ///
    /// It does reach the run's log, as of #238 - `human.answered` carries it beside the answer -
    /// so a client may show it as something the run recorded, because it is. This comment used
    /// to say the opposite and it is worth keeping the reason: the event payload was
    /// `{ stepRunId, requestId, answer }` and had nowhere to put it, so the daemon wrote the
    /// note to the *operator's* log. A person who typed their reasoning into a gate had attached
    /// it to whichever terminal the daemon was logging to, and to nothing that outlived the run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Only meaningful on a `permission` ask: also write the standing rule this answer
    /// justifies into the workspace sidecar. Absent means answer this one call and nothing more,
    /// which is "allow once" / "deny once".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub always: Option<AlwaysDecision>,
    /// Re-drive the run afterwards, under this daemon's lease, and return once it is parked
    /// again or finished. False answers without continuing, which is `orrery answer --no-resume`.
    pub resume: bool,
}

impl InputsAnswerParams {
    /// The fields without a default. The others have theirs.
    pub fn new(request_id: String, option_id: String) -> Self {
        Self {
            live: None,
            request_id,
            run_id: None,
            option_id,
            note: None,
            always: None,
            resume: true,
        }
    }
}

/// What an `always` answer actually wrote - `recordAlwaysDecision`'s own result, verbatim.
/// `added` is the subset this call appended and `refused` is set when nothing could be
/// derived at all, in which case the answer was honoured once and no rule exists. A client
/// that promises "Orrery will not ask again" must read both before saying so.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRecordView {
    /// Absolute path of the sidecar written, so the person can go and read the diff.
    pub file: String,
    pub agent_id: String,
    /// Every rule this answer implies, appended now or already there.
    pub rules: Vec<PermissionRule>,
    /// The subset this call appended.
    pub added: Vec<PermissionRule>,
    /// The subset that was already recorded; the file was not rewritten for them.
    pub already_present: Vec<PermissionRule>,
    /// Set when nothing could be derived: the answer held for this one call only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<PermissionRecordViewRefused>,
}

impl PermissionRecordView {
    /// The fields without a default. The others have theirs.
    pub fn new(
        file: String,
        agent_id: String,
        rules: Vec<PermissionRule>,
        added: Vec<PermissionRule>,
        already_present: Vec<PermissionRule>,
    ) -> Self {
        Self {
            file,
            agent_id,
            rules,
            added,
            already_present,
            refused: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputsAnswerResult {
    pub request_id: String,
    pub run_id: String,
    /// What was recorded in the log - the option id, or the free text.
    pub answer: String,
    /// Present exactly when `always` was asked for and the request was a permission ask.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission: Option<PermissionRecordView>,
    /// The run as it stands now. Present when `resume` was true: the call returns once the run
    /// is parked again or finished, so this is a settled status and not a snapshot mid-flight.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<RunSummaryView>,
    pub as_of: String,
}

impl InputsAnswerResult {
    /// The fields without a default. The others have theirs.
    pub fn new(request_id: String, run_id: String, answer: String, as_of: String) -> Self {
        Self {
            request_id,
            run_id,
            answer,
            permission: None,
            run: None,
            as_of,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsResumeParams {
    pub run_id: String,
}

/// The run once it has stopped again. `runs.resume` re-drives it in this process under the
/// lease and answers when it parks or finishes, so this is never "resuming" - a client that
/// wants the steps in between watches the notification stream while the call is open.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsResumeResult {
    /// The root's row, marked `dryRun`.
    pub run: RunSummaryView,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsCancelParams {
    pub run_id: String,
    /// Recorded on `run.cancelled`, and shown wherever the run's ending is explained.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl RunsCancelParams {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String) -> Self {
        Self { run_id, reason: None }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsCancelResult {
    /// The root's row, marked `dryRun`.
    pub run: RunSummaryView,
    pub as_of: String,
}

/// Explicit workflow launch, independent of Request submission. No Request is created.
/// Optional Request/work-item associations must exist and agree before admission; the
/// daemon authorizes those workspace resources before their validation diagnostics.
/// `requests.submit` is the separate program/decomposition admission operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsStartParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    pub workflow_id: String,
    /// Merged over the workflow's own `vars`, exactly as `orrery run --var` merges them.
    pub vars: IndexMap<String, Value>,
    /// Exact version and revision returned by workflows.validateInputs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_config_generation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_workflow_revision: Option<String>,
    /// Recorded on `run.created` and carried into the `run.changed` notification, so a client
    /// that started the run can find it. **No request document is written or read** - see the
    /// block above for why that is still true now that the store is multi-process safe (#196).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// The same, for a work item. No work-item document is written or read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
}

impl RunsStartParams {
    /// The fields without a default. The others have theirs.
    pub fn new(workflow_id: String) -> Self {
        Self {
            idempotency_key: None,
            workflow_id,
            vars: IndexMap::new(),
            workflow_version: None,
            expected_config_generation: None,
            expected_workflow_revision: None,
            request_id: None,
            work_item_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsStartResult {
    pub run_id: String,
    /// The root's row, marked `dryRun`.
    pub run: RunSummaryView,
    pub as_of: String,
}

orrery_schema::string_enum! {
    pub enum AlwaysDecisionDecision {
        Allow = "allow",
        Deny = "deny",
    }
}

/// Set when nothing could be derived: the answer held for this one call only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRecordViewRefused {
    pub reason: String,
    pub detail: String,
}

/// `AlwaysDecisionSchema`
pub static ALWAYS_DECISION_SCHEMA: Schema = Schema::at(&super::GRAPH, 119);
/// `InputsAnswerParamsSchema`
pub static INPUTS_ANSWER_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 123);
/// `PermissionRecordViewSchema`
pub static PERMISSION_RECORD_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 127);
/// `InputsAnswerResultSchema`
pub static INPUTS_ANSWER_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 130);
/// `RunsResumeParamsSchema`
pub static RUNS_RESUME_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 131);
/// `RunsResumeResultSchema`
pub static RUNS_RESUME_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 132);
/// `RunsCancelParamsSchema`
pub static RUNS_CANCEL_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 133);
/// `RunsCancelResultSchema`
pub static RUNS_CANCEL_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 134);
/// `RunsStartParamsSchema`
pub static RUNS_START_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 136);
/// `RunsStartResultSchema`
pub static RUNS_START_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 137);
orrery_schema::parsed!(AlwaysDecision, ALWAYS_DECISION_SCHEMA);
orrery_schema::parsed!(InputsAnswerParams, INPUTS_ANSWER_PARAMS_SCHEMA);
orrery_schema::parsed!(PermissionRecordView, PERMISSION_RECORD_VIEW_SCHEMA);
orrery_schema::parsed!(InputsAnswerResult, INPUTS_ANSWER_RESULT_SCHEMA);
orrery_schema::parsed!(RunsResumeParams, RUNS_RESUME_PARAMS_SCHEMA);
orrery_schema::parsed!(RunsResumeResult, RUNS_RESUME_RESULT_SCHEMA);
orrery_schema::parsed!(RunsCancelParams, RUNS_CANCEL_PARAMS_SCHEMA);
orrery_schema::parsed!(RunsCancelResult, RUNS_CANCEL_RESULT_SCHEMA);
orrery_schema::parsed!(RunsStartParams, RUNS_START_PARAMS_SCHEMA);
orrery_schema::parsed!(RunsStartResult, RUNS_START_RESULT_SCHEMA);
