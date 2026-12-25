//! Generated from packages/protocol/src/admission-retry.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use orrery_model::generated::model_request::RequestSource;
use orrery_model::generated::model_run::{RunCollaboration, RunCoordinatorStatement, RunOrigin, RunOverrides};

pub const ADMISSIONS_FIND_METHOD: &str = "admissions.find";

pub const ADMISSIONS_FENCE_METHOD: &str = "admissions.fence";

pub const RUNS_ADMIT_METHOD: &str = "runs.admit";

pub const ADMISSIONS_GET_METHOD: &str = "admissions.get";

pub const ADMISSIONS_RECONCILE_METHOD: &str = "admissions.reconcile";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryRequestsSubmitParams {
    pub title: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<RequestSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_workflow_revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_config_generation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vars: Option<IndexMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overrides: Option<RunOverrides>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}

impl RetryRequestsSubmitParams {
    /// The fields without a default. The others have theirs.
    pub fn new(title: String, body: String) -> Self {
        Self {
            title,
            body,
            source: None,
            labels: None,
            workflow_id: None,
            workflow_version: None,
            expected_workflow_revision: None,
            expected_config_generation: None,
            vars: None,
            overrides: None,
            idempotency_key: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmissionExpectedScope {
    pub principal_id: String,
    pub workspace_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsAdmitParams {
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_scope: Option<AdmissionExpectedScope>,
    /// Recorded on the run (not in the audit log); the admitting principal's statement, not authority.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<RunOrigin>,
    /// Protocol 2.87 (#1893, incubating flag `coordinator`): the coordinator workspace, thread and
    /// action this admission comes through, recorded on the run. Listed in `hello.admitFields` as
    /// `coordinator`; a caller sends it only to a daemon that lists it. A caller's statement, never
    /// authority: it grants and widens nothing. The daemon's own coordinator path must state exactly the
    /// thread and action it executes for and is recorded `verified`; any other caller's statement is
    /// recorded `caller-reported`, and may not name this daemon's workspace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator: Option<RunCoordinatorStatement>,
    /// Protocol 2.102 (#376, experimental flag `peer-collaboration`): the parent daemon's collaboration
    /// group for the delegated step, its workspace and its scope. Listed in `hello.admitFields` as
    /// `collaboration` only by a daemon that bridges it (the flag on, a peer service and control); a
    /// parent sends it only to a daemon that lists it, never by protocol minor. Recorded on the run:
    /// the daemon then serves `peers.bridge.*` for that run, that group and mirrors from that workspace
    /// only. A record, never a grant: the run's agents join the group by their own nodes' selection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collaboration: Option<RunCollaboration>,
    /// Protocol 2.7 (#883): a named git ref (a fully qualified branch or tag) the run works from. The
    /// daemon's workspace checks it before admitting and fetches it into the run's own checkout.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    /// Protocol 2.78 (#1852): the object `gitRef` must name, a full lowercase hex object id (for an
    /// annotated tag, the tag object). The admission ends with the final refusal `GIT_REF_MOVED`
    /// unless the ref names exactly this object when the daemon checks it, even if it moves back
    /// later. Only with `gitRef`. Listed in `hello.admitFields` as `expectedGitRefObject`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_git_ref_object: Option<String>,
    /// Protocol 2.11 (#363): launch vars to protect as if the workflow declared them `sensitive`:
    /// kept in the encrypted execution store and redacted from run views, notifications and logs.
    /// Listed in `hello.admitFields` as `sensitiveVars`. A delegating daemon names its prompt
    /// variable here when the task holds a value its own run protects.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensitive_vars: Option<Vec<String>>,
    /// Protocol 2.11 (#363): values the daemon redacts wherever they appear in the run, as it would
    /// a sensitive input's value, and keeps only in the encrypted execution store. A delegating
    /// daemon sends the original protected values its task holds, so each is redacted on its own
    /// and not only as part of the whole task. Listed in `hello.admitFields` as `protectedValues`.
    /// Strict like the rest of these params: a daemon that does not know the field refuses the
    /// admission rather than admitting the task as ordinary vars.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protected_values: Option<Vec<String>>,
}

impl RunsAdmitParams {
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
            expected_scope: None,
            origin: None,
            coordinator: None,
            collaboration: None,
            git_ref: None,
            expected_git_ref_object: None,
            sensitive_vars: None,
            protected_values: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmissionsGetParams {
    pub operation_id: String,
    /// Protocol 2.4 (#883): refuse unless the daemon is this workspace and principal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_scope: Option<AdmissionExpectedScope>,
}

impl AdmissionsGetParams {
    /// The fields without a default. The others have theirs.
    pub fn new(operation_id: String) -> Self {
        Self {
            operation_id,
            expected_scope: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmissionsReconcileParams {
    pub operation_id: String,
    /// Protocol 2.4 (#883): refuse unless the daemon is this workspace and principal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_scope: Option<AdmissionExpectedScope>,
    /// Protocol 2.5 (#357): reconcile only a receipt of this kind. The daemon reads the receipt's
    /// kind before anything that could create or drive work and refuses another kind, so a client
    /// finishing a checkpoint attempt can never reconcile some other admission by mistake.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<AdmissionsReconcileParamsKind>,
}

impl AdmissionsReconcileParams {
    /// The fields without a default. The others have theirs.
    pub fn new(operation_id: String) -> Self {
        Self {
            operation_id,
            expected_scope: None,
            kind: None,
        }
    }
}

/// `admissions.find` (#883): a direct admission's receipt by its idempotency key, without
/// claiming the key. Listed in `hello.methods`, not as a capability. `absent` holds only for
/// the moment it was read: a submission still in flight may claim the key afterwards.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmissionsFindParams {
    pub idempotency_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_scope: Option<AdmissionExpectedScope>,
}

impl AdmissionsFindParams {
    /// The fields without a default. The others have theirs.
    pub fn new(idempotency_key: String) -> Self {
        Self {
            idempotency_key,
            expected_scope: None,
        }
    }
}

/// `admissions.fence` (#883): claim a direct admission's idempotency key so no later
/// `runs.admit` under it admits a run. Answers the admission already under the key, if any;
/// else a resolved receipt whose result is `{ state: "fenced" }`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmissionsFenceParams {
    pub idempotency_key: String,
    pub workflow_id: String,
    /// Required: a fence lands only in the workspace and principal the caller enrolled.
    pub expected_scope: AdmissionExpectedScope,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RunsAdmitResult {
    Prepared(RunsAdmitResultPrepared),
    Accepted(RunsAdmitResultAccepted),
    RecoverableFailure(RunsAdmitResultRecoverableFailure),
}

impl<'de> Deserialize<'de> for RunsAdmitResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("prepared") => types::read(value).map(Self::Prepared),
            Some("accepted") => types::read(value).map(Self::Accepted),
            Some("recoverable-failure") => types::read(value).map(Self::RecoverableFailure),
            _ => Err(types::unknown_tag("RunsAdmitResult", "state", &value)),
        }
    }
}

impl RunsAdmitResult {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Prepared(_) => "prepared",
            Self::Accepted(_) => "accepted",
            Self::RecoverableFailure(_) => "recoverable-failure",
        }
    }

    pub fn operation_id(&self) -> &str {
        match self {
            Self::Prepared(inner) => &inner.operation_id,
            Self::Accepted(inner) => &inner.operation_id,
            Self::RecoverableFailure(inner) => &inner.operation_id,
        }
    }

    pub fn admission_id(&self) -> &str {
        match self {
            Self::Prepared(inner) => &inner.admission_id,
            Self::Accepted(inner) => &inner.admission_id,
            Self::RecoverableFailure(inner) => &inner.admission_id,
        }
    }
}

impl From<RunsAdmitResultPrepared> for RunsAdmitResult {
    fn from(value: RunsAdmitResultPrepared) -> Self {
        Self::Prepared(value)
    }
}

impl From<RunsAdmitResultAccepted> for RunsAdmitResult {
    fn from(value: RunsAdmitResultAccepted) -> Self {
        Self::Accepted(value)
    }
}

impl From<RunsAdmitResultRecoverableFailure> for RunsAdmitResult {
    fn from(value: RunsAdmitResultRecoverableFailure) -> Self {
        Self::RecoverableFailure(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmissionInProgress {
    pub operation_id: String,
}

impl Serialize for AdmissionInProgress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "in-progress")?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("recovery", "inspect-or-retry")?;
        map.end()
    }
}

impl AdmissionInProgress {
    pub const STATE: &'static str = "in-progress";
    pub const RECOVERY: &'static str = "inspect-or-retry";
}

/// Recovery preserves the outer envelope; callers validate its nested result by retained kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum AdmissionRetryResult {
    InProgress(AdmissionInProgress),
    Resolved(AdmissionRetryResultResolved),
}

impl<'de> Deserialize<'de> for AdmissionRetryResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("in-progress") => types::read(value).map(Self::InProgress),
            Some("resolved") => types::read(value).map(Self::Resolved),
            _ => Err(types::unknown_tag("AdmissionRetryResult", "state", &value)),
        }
    }
}

impl AdmissionRetryResult {
    pub fn state(&self) -> &'static str {
        match self {
            Self::InProgress(_) => "in-progress",
            Self::Resolved(_) => "resolved",
        }
    }

    pub fn operation_id(&self) -> &str {
        match self {
            Self::InProgress(inner) => &inner.operation_id,
            Self::Resolved(inner) => &inner.operation_id,
        }
    }
}

impl From<AdmissionInProgress> for AdmissionRetryResult {
    fn from(value: AdmissionInProgress) -> Self {
        Self::InProgress(value)
    }
}

impl From<AdmissionRetryResultResolved> for AdmissionRetryResult {
    fn from(value: AdmissionRetryResultResolved) -> Self {
        Self::Resolved(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum AdmissionsFindResult {
    Absent(AdmissionsFindResultAbsent),
    AdmissionRetryResult(AdmissionRetryResult),
}

impl<'de> Deserialize<'de> for AdmissionsFindResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("absent") => types::read(value).map(Self::Absent),
            Some("in-progress") | Some("resolved") => types::read(value).map(Self::AdmissionRetryResult),
            _ => Err(types::unknown_tag("AdmissionsFindResult", "state", &value)),
        }
    }
}

impl AdmissionsFindResult {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Absent(_) => "absent",
            Self::AdmissionRetryResult(inner) => inner.state(),
        }
    }
}

impl From<AdmissionsFindResultAbsent> for AdmissionsFindResult {
    fn from(value: AdmissionsFindResultAbsent) -> Self {
        Self::Absent(value)
    }
}

impl From<AdmissionRetryResult> for AdmissionsFindResult {
    fn from(value: AdmissionRetryResult) -> Self {
        Self::AdmissionRetryResult(value)
    }
}

pub type RetryKey = String;

/// Protocol 2.6 (#883): the parent workspace, run and step a delegated run is started for.
pub type RunOriginParams = RunOrigin;

/// Protocol 2.87 (#1893): the coordinator workspace, thread and action a caller states a run is
/// admitted through. The caller never states its `attribution`: the daemon records that.
pub type RunCoordinatorParams = RunCoordinatorStatement;

orrery_schema::string_enum! {
    /// Protocol 2.5 (#357): reconcile only a receipt of this kind. The daemon reads the receipt's
    /// kind before anything that could create or drive work and refuses another kind, so a client
    /// finishing a checkpoint attempt can never reconcile some other admission by mistake.
    pub enum AdmissionsReconcileParamsKind {
        RunRecover = "run.recover",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsAdmitResultPrepared {
    pub operation_id: String,
    pub admission_id: String,
}

impl Serialize for RunsAdmitResultPrepared {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("admissionId", &self.admission_id)?;
        map.serialize_entry("state", "prepared")?;
        map.end()
    }
}

impl RunsAdmitResultPrepared {
    pub const STATE: &'static str = "prepared";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsAdmitResultAccepted {
    pub operation_id: String,
    pub admission_id: String,
    pub run_id: String,
}

impl Serialize for RunsAdmitResultAccepted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("admissionId", &self.admission_id)?;
        map.serialize_entry("state", "accepted")?;
        map.serialize_entry("runId", &self.run_id)?;
        map.end()
    }
}

impl RunsAdmitResultAccepted {
    pub const STATE: &'static str = "accepted";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsAdmitResultRecoverableFailure {
    pub operation_id: String,
    pub admission_id: String,
    pub run_id: Option<String>,
    pub failure: RunsAdmitResultRecoverableFailureFailure,
}

impl Serialize for RunsAdmitResultRecoverableFailure {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("admissionId", &self.admission_id)?;
        map.serialize_entry("state", "recoverable-failure")?;
        if let Some(value) = &self.run_id {
            map.serialize_entry("runId", value)?;
        }
        map.serialize_entry("failure", &self.failure)?;
        map.end()
    }
}

impl RunsAdmitResultRecoverableFailure {
    pub const STATE: &'static str = "recoverable-failure";
}

impl RunsAdmitResultRecoverableFailure {
    /// The fields without a default. The others have theirs.
    pub fn new(operation_id: String, admission_id: String, failure: RunsAdmitResultRecoverableFailureFailure) -> Self {
        Self {
            operation_id,
            admission_id,
            run_id: None,
            failure,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RunsAdmitResultRecoverableFailureFailure {
    pub code: String,
    pub message: String,
}

impl Serialize for RunsAdmitResultRecoverableFailureFailure {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("code", &self.code)?;
        map.serialize_entry("message", &self.message)?;
        map.serialize_entry("recovery", "reconcile")?;
        map.end()
    }
}

impl RunsAdmitResultRecoverableFailureFailure {
    pub const RECOVERY: &'static str = "reconcile";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmissionRetryResultResolved {
    pub operation_id: String,
    pub replayed: bool,
    pub result: Value,
}

impl Serialize for AdmissionRetryResultResolved {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "resolved")?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("replayed", &self.replayed)?;
        map.serialize_entry("result", &self.result)?;
        map.end()
    }
}

impl AdmissionRetryResultResolved {
    pub const STATE: &'static str = "resolved";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct AdmissionsFindResultAbsent {}

impl Serialize for AdmissionsFindResultAbsent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "absent")?;
        map.end()
    }
}

impl AdmissionsFindResultAbsent {
    pub const STATE: &'static str = "absent";
}

/// `RetryKeySchema`
pub static RETRY_KEY_SCHEMA: Schema = Schema::at(&super::GRAPH, 138);
/// `RetryOptionsSchema`
pub static RETRY_OPTIONS_SCHEMA: Schema = Schema::at(&super::GRAPH, 140);
/// `RetryRequestsSubmitParamsSchema`
pub static RETRY_REQUESTS_SUBMIT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 141);
/// `AdmissionExpectedScopeSchema`
pub static ADMISSION_EXPECTED_SCOPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 143);
/// `RunOriginParamsSchema`
pub static RUN_ORIGIN_PARAMS_SCHEMA: Schema = Schema::at(&orrery_model::generated::GRAPH, 664);
/// `RunCoordinatorParamsSchema`
pub static RUN_COORDINATOR_PARAMS_SCHEMA: Schema = Schema::at(&orrery_model::generated::GRAPH, 665);
/// `SensitiveVarNameSchema`
pub static SENSITIVE_VAR_NAME_SCHEMA: Schema = Schema::at(&super::GRAPH, 144);
/// `RunsAdmitParamsSchema`
pub static RUNS_ADMIT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 158);
/// `AdmissionsGetParamsSchema`
pub static ADMISSIONS_GET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 160);
/// `AdmissionsReconcileParamsSchema`
pub static ADMISSIONS_RECONCILE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 163);
/// `AdmissionsFindParamsSchema`
pub static ADMISSIONS_FIND_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 164);
/// `AdmissionsFenceParamsSchema`
pub static ADMISSIONS_FENCE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 165);
/// `RunsAdmitResultSchema`
pub static RUNS_ADMIT_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 174);
/// `AdmissionInProgressSchema`
pub static ADMISSION_IN_PROGRESS_SCHEMA: Schema = Schema::at(&super::GRAPH, 177);
/// `AdmissionRetryResultSchema`
pub static ADMISSION_RETRY_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 180);
/// `AdmissionsFindResultSchema`
pub static ADMISSIONS_FIND_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 183);
orrery_schema::parsed!(RetryOptions, RETRY_OPTIONS_SCHEMA);
orrery_schema::parsed!(RetryRequestsSubmitParams, RETRY_REQUESTS_SUBMIT_PARAMS_SCHEMA);
orrery_schema::parsed!(AdmissionExpectedScope, ADMISSION_EXPECTED_SCOPE_SCHEMA);
orrery_schema::parsed!(RunsAdmitParams, RUNS_ADMIT_PARAMS_SCHEMA);
orrery_schema::parsed!(AdmissionsGetParams, ADMISSIONS_GET_PARAMS_SCHEMA);
orrery_schema::parsed!(AdmissionsReconcileParams, ADMISSIONS_RECONCILE_PARAMS_SCHEMA);
orrery_schema::parsed!(AdmissionsFindParams, ADMISSIONS_FIND_PARAMS_SCHEMA);
orrery_schema::parsed!(AdmissionsFenceParams, ADMISSIONS_FENCE_PARAMS_SCHEMA);
orrery_schema::parsed!(RunsAdmitResult, RUNS_ADMIT_RESULT_SCHEMA);
orrery_schema::parsed!(AdmissionInProgress, ADMISSION_IN_PROGRESS_SCHEMA);
orrery_schema::parsed!(AdmissionRetryResult, ADMISSION_RETRY_RESULT_SCHEMA);
orrery_schema::parsed!(AdmissionsFindResult, ADMISSIONS_FIND_RESULT_SCHEMA);
