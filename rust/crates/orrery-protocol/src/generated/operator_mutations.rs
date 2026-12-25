//! Generated from packages/protocol/src/operator-mutations.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::SchemaTable;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::continuation_admission::ContinuationCommand;
use super::live_input::LiveDecisionTarget;
use super::operator_reads::OperatorTarget;
use super::revision_input::RevisionCommand;
use orrery_model::generated::model_request::RequestSource;
use orrery_model::generated::model_run::RunOverrides;

/// Characters in an operator answer. An agent question's encoded answer may be longer
/// (`ELICITATION_LIMITS.answer`); such an answer is given in the app (#1133).
pub const OPERATOR_ANSWER_CHARS: i64 = 16_384;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Retry {
    pub idempotency_key: String,
}

/// The operator admission and Request commands: the public contract `start_workflow` and
/// `submit_request` publish over MCP. Neither takes the coordinator admit field (#1893): a caller never
/// attaches provenance here, and the strict schemas refuse a `coordinator` key. A call this daemon's
/// coordinator makes for an approved action is recorded `verified` by the daemon itself, from the
/// guard-bound `via`, after these schemas have checked the input; caller-reported attribution is only
/// on the daemon-to-daemon `runs.admit`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorDirectCommand {
    pub workflow_id: String,
    /// Merged over the workflow's own `vars`, exactly as `orrery run --var` merges them.
    pub vars: IndexMap<String, Value>,
    pub workflow_version: String,
    pub expected_config_generation: String,
    pub expected_workflow_revision: String,
    /// Recorded on `run.created` and carried into the `run.changed` notification, so a client
    /// that started the run can find it. **No request document is written or read** - see the
    /// block above for why that is still true now that the store is multi-process safe (#196).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// The same, for a work item. No work-item document is written or read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
}

impl OperatorDirectCommand {
    /// The fields without a default. The others have theirs.
    pub fn new(
        workflow_id: String,
        workflow_version: String,
        expected_config_generation: String,
        expected_workflow_revision: String,
    ) -> Self {
        Self {
            workflow_id,
            vars: IndexMap::new(),
            workflow_version,
            expected_config_generation,
            expected_workflow_revision,
            request_id: None,
            work_item_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorRequestCommand {
    pub title: String,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<RequestSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    pub workflow_id: String,
    pub workflow_version: String,
    pub expected_workflow_revision: String,
    pub expected_config_generation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vars: Option<IndexMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overrides: Option<RunOverrides>,
}

impl OperatorRequestCommand {
    /// The fields without a default. The others have theirs.
    pub fn new(
        title: String,
        body: String,
        workflow_id: String,
        workflow_version: String,
        expected_workflow_revision: String,
        expected_config_generation: String,
    ) -> Self {
        Self {
            title,
            body,
            source: None,
            labels: None,
            workflow_id,
            workflow_version,
            expected_workflow_revision,
            expected_config_generation,
            vars: None,
            overrides: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Failure {
    pub code: String,
}

impl Serialize for Failure {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("code", &self.code)?;
        map.serialize_entry("recovery", "reconcile")?;
        map.end()
    }
}

impl Failure {
    pub const RECOVERY: &'static str = "reconcile";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Direct {
    Prepared(DirectPrepared),
    Accepted(DirectAccepted),
    RecoverableFailure(DirectRecoverableFailure),
}

impl<'de> Deserialize<'de> for Direct {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("prepared") => types::read(value).map(Self::Prepared),
            Some("accepted") => types::read(value).map(Self::Accepted),
            Some("recoverable-failure") => types::read(value).map(Self::RecoverableFailure),
            _ => Err(types::unknown_tag("Direct", "state", &value)),
        }
    }
}

impl Direct {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Prepared(_) => "prepared",
            Self::Accepted(_) => "accepted",
            Self::RecoverableFailure(_) => "recoverable-failure",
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

impl From<DirectPrepared> for Direct {
    fn from(value: DirectPrepared) -> Self {
        Self::Prepared(value)
    }
}

impl From<DirectAccepted> for Direct {
    fn from(value: DirectAccepted) -> Self {
        Self::Accepted(value)
    }
}

impl From<DirectRecoverableFailure> for Direct {
    fn from(value: DirectRecoverableFailure) -> Self {
        Self::RecoverableFailure(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Request {
    Prepared(RequestPrepared),
    Accepted(RequestAccepted),
    RecoverableFailure(RequestRecoverableFailure),
}

impl<'de> Deserialize<'de> for Request {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("prepared") => types::read(value).map(Self::Prepared),
            Some("accepted") => types::read(value).map(Self::Accepted),
            Some("recoverable-failure") => types::read(value).map(Self::RecoverableFailure),
            _ => Err(types::unknown_tag("Request", "state", &value)),
        }
    }
}

impl Request {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Prepared(_) => "prepared",
            Self::Accepted(_) => "accepted",
            Self::RecoverableFailure(_) => "recoverable-failure",
        }
    }

    pub fn admission_id(&self) -> &str {
        match self {
            Self::Prepared(inner) => &inner.admission_id,
            Self::Accepted(inner) => &inner.admission_id,
            Self::RecoverableFailure(inner) => &inner.admission_id,
        }
    }

    pub fn request_id(&self) -> &str {
        match self {
            Self::Prepared(inner) => &inner.request_id,
            Self::Accepted(inner) => &inner.request_id,
            Self::RecoverableFailure(inner) => &inner.request_id,
        }
    }
}

impl From<RequestPrepared> for Request {
    fn from(value: RequestPrepared) -> Self {
        Self::Prepared(value)
    }
}

impl From<RequestAccepted> for Request {
    fn from(value: RequestAccepted) -> Self {
        Self::Accepted(value)
    }
}

impl From<RequestRecoverableFailure> for Request {
    fn from(value: RequestRecoverableFailure) -> Self {
        Self::RecoverableFailure(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Decision {
    Durable(DecisionDurable),
    Live(DecisionLive),
}

impl<'de> Deserialize<'de> for Decision {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("lifetime").and_then(Value::as_str) {
            Some("durable") => types::read(value).map(Self::Durable),
            Some("live") => types::read(value).map(Self::Live),
            _ => Err(types::unknown_tag("Decision", "lifetime", &value)),
        }
    }
}

impl Decision {
    pub fn lifetime(&self) -> &'static str {
        match self {
            Self::Durable(_) => "durable",
            Self::Live(_) => "live",
        }
    }

    pub fn option_id(&self) -> &str {
        match self {
            Self::Durable(inner) => &inner.option_id,
            Self::Live(inner) => &inner.option_id,
        }
    }

    pub fn note(&self) -> Option<&str> {
        match self {
            Self::Durable(inner) => inner.note.as_deref(),
            Self::Live(inner) => inner.note.as_deref(),
        }
    }
}

impl From<DecisionDurable> for Decision {
    fn from(value: DecisionDurable) -> Self {
        Self::Durable(value)
    }
}

impl From<DecisionLive> for Decision {
    fn from(value: DecisionLive) -> Self {
        Self::Live(value)
    }
}

/// What a keyed `operator.answer` or `operator.cancel` did (#474), as its retry journal receipt
/// keeps it. `recorded`: the durable answer is in the run's log (the run is not resumed).
/// `cancelled`: the run's log has the `run.cancelled` this command recorded (its operation id is
/// on the event). `requested`: the cancellation was delivered to a run being driven, and the run
/// had not ended when the command finished. `ended`: the first attempt found the run already
/// ended (`status` says how), or it ended by something else while this command was applied, so
/// this command did not end it. `unknown`: a retry after an interrupted attempt found the run
/// ended without this command's marker; whether that attempt had any effect cannot be read from
/// the log, so no outcome is inferred and nothing is cancelled again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorCommandOutcome {
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub outcome: OperatorCommandOutcomeOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

impl OperatorCommandOutcome {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, outcome: OperatorCommandOutcomeOutcome) -> Self {
        Self {
            run_id,
            request_id: None,
            outcome,
            status: None,
        }
    }
}

/// The answer and cancel receipt. Without a retry key it is `runId`, `requestId` and `asOf`, as
/// before 2.125. With one it adds the journal `operationId`, whether it is a `replayed` receipt,
/// and the `outcome` (and `status`) above.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub as_of: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replayed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<OperatorCommandOutcomeOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

impl Receipt {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, as_of: String) -> Self {
        Self {
            run_id,
            request_id: None,
            as_of,
            operation_id: None,
            replayed: None,
            outcome: None,
            status: None,
        }
    }
}

/// A command's lookup by the client's retry key (#474). Never claims, writes, repairs or resumes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorCommandStatusParams {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub command: OperatorCommandStatusParamsCommand,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum OperatorCommandStatusResult {
    Absent(OperatorCommandStatusResultAbsent),
    InProgress(OperatorCommandStatusResultInProgress),
    Resolved(OperatorCommandStatusResultResolved),
}

impl<'de> Deserialize<'de> for OperatorCommandStatusResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("absent") => types::read(value).map(Self::Absent),
            Some("in-progress") => types::read(value).map(Self::InProgress),
            Some("resolved") => types::read(value).map(Self::Resolved),
            _ => Err(types::unknown_tag("OperatorCommandStatusResult", "state", &value)),
        }
    }
}

impl OperatorCommandStatusResult {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Absent(_) => "absent",
            Self::InProgress(_) => "in-progress",
            Self::Resolved(_) => "resolved",
        }
    }

    pub fn as_of(&self) -> &str {
        match self {
            Self::Absent(inner) => &inner.as_of,
            Self::InProgress(inner) => &inner.as_of,
            Self::Resolved(inner) => &inner.as_of,
        }
    }
}

impl From<OperatorCommandStatusResultAbsent> for OperatorCommandStatusResult {
    fn from(value: OperatorCommandStatusResultAbsent) -> Self {
        Self::Absent(value)
    }
}

impl From<OperatorCommandStatusResultInProgress> for OperatorCommandStatusResult {
    fn from(value: OperatorCommandStatusResultInProgress) -> Self {
        Self::InProgress(value)
    }
}

impl From<OperatorCommandStatusResultResolved> for OperatorCommandStatusResult {
    fn from(value: OperatorCommandStatusResultResolved) -> Self {
        Self::Resolved(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lookup {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub operation_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuationLookup {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub continuation_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Admitted {
    Resolved(AdmittedResolved),
    InProgress(AdmittedInProgress),
}

impl<'de> Deserialize<'de> for Admitted {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("resolved") => types::read(value).map(Self::Resolved),
            Some("in-progress") => types::read(value).map(Self::InProgress),
            _ => Err(types::unknown_tag("Admitted", "state", &value)),
        }
    }
}

impl Admitted {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Resolved(_) => "resolved",
            Self::InProgress(_) => "in-progress",
        }
    }

    pub fn operation_id(&self) -> &str {
        match self {
            Self::Resolved(inner) => &inner.operation_id,
            Self::InProgress(inner) => &inner.operation_id,
        }
    }
}

impl From<AdmittedResolved> for Admitted {
    fn from(value: AdmittedResolved) -> Self {
        Self::Resolved(value)
    }
}

impl From<AdmittedInProgress> for Admitted {
    fn from(value: AdmittedInProgress) -> Self {
        Self::InProgress(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorMutationOperatorSubmitRequestParams {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub command: OperatorRequestCommand,
    pub retry: Retry,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum OperatorMutationOperatorSubmitRequestResult {
    Resolved(OperatorMutationOperatorSubmitRequestResultResolved),
    InProgress(OperatorMutationOperatorSubmitRequestResultInProgress),
}

impl<'de> Deserialize<'de> for OperatorMutationOperatorSubmitRequestResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("resolved") => types::read(value).map(Self::Resolved),
            Some("in-progress") => types::read(value).map(Self::InProgress),
            _ => Err(types::unknown_tag(
                "OperatorMutationOperatorSubmitRequestResult",
                "state",
                &value,
            )),
        }
    }
}

impl OperatorMutationOperatorSubmitRequestResult {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Resolved(_) => "resolved",
            Self::InProgress(_) => "in-progress",
        }
    }

    pub fn operation_id(&self) -> &str {
        match self {
            Self::Resolved(inner) => &inner.operation_id,
            Self::InProgress(inner) => &inner.operation_id,
        }
    }
}

impl From<OperatorMutationOperatorSubmitRequestResultResolved> for OperatorMutationOperatorSubmitRequestResult {
    fn from(value: OperatorMutationOperatorSubmitRequestResultResolved) -> Self {
        Self::Resolved(value)
    }
}

impl From<OperatorMutationOperatorSubmitRequestResultInProgress> for OperatorMutationOperatorSubmitRequestResult {
    fn from(value: OperatorMutationOperatorSubmitRequestResultInProgress) -> Self {
        Self::InProgress(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorMutationOperatorAdmitRunParams {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    /// The approved call's command, as `start_workflow` took it.
    pub command: OperatorDirectCommand,
    pub retry: Retry,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum OperatorMutationOperatorAdmitRunResult {
    Resolved(OperatorMutationOperatorAdmitRunResultResolved),
    InProgress(OperatorMutationOperatorAdmitRunResultInProgress),
}

impl<'de> Deserialize<'de> for OperatorMutationOperatorAdmitRunResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("resolved") => types::read(value).map(Self::Resolved),
            Some("in-progress") => types::read(value).map(Self::InProgress),
            _ => Err(types::unknown_tag(
                "OperatorMutationOperatorAdmitRunResult",
                "state",
                &value,
            )),
        }
    }
}

impl OperatorMutationOperatorAdmitRunResult {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Resolved(_) => "resolved",
            Self::InProgress(_) => "in-progress",
        }
    }

    pub fn operation_id(&self) -> &str {
        match self {
            Self::Resolved(inner) => &inner.operation_id,
            Self::InProgress(inner) => &inner.operation_id,
        }
    }
}

impl From<OperatorMutationOperatorAdmitRunResultResolved> for OperatorMutationOperatorAdmitRunResult {
    fn from(value: OperatorMutationOperatorAdmitRunResultResolved) -> Self {
        Self::Resolved(value)
    }
}

impl From<OperatorMutationOperatorAdmitRunResultInProgress> for OperatorMutationOperatorAdmitRunResult {
    fn from(value: OperatorMutationOperatorAdmitRunResultInProgress) -> Self {
        Self::InProgress(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorMutationOperatorCancelParams {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry: Option<Retry>,
}

impl OperatorMutationOperatorCancelParams {
    /// The fields without a default. The others have theirs.
    pub fn new(target: OperatorTarget, run_id: String) -> Self {
        Self {
            target,
            run_id,
            reason: None,
            retry: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorMutationOperatorAnswerParams {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub decision: Decision,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry: Option<Retry>,
}

impl OperatorMutationOperatorAnswerParams {
    /// The fields without a default. The others have theirs.
    pub fn new(target: OperatorTarget, decision: Decision) -> Self {
        Self {
            target,
            decision,
            retry: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorMutationOperatorContinueRunParams {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub command: ContinuationCommand,
    pub retry: Retry,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorMutationOperatorReviseParams {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub command: RevisionCommand,
    pub retry: Retry,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectPrepared {
    pub admission_id: String,
}

impl Serialize for DirectPrepared {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "prepared")?;
        map.serialize_entry("admissionId", &self.admission_id)?;
        map.end()
    }
}

impl DirectPrepared {
    pub const STATE: &'static str = "prepared";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectAccepted {
    pub admission_id: String,
    pub run_id: String,
}

impl Serialize for DirectAccepted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "accepted")?;
        map.serialize_entry("admissionId", &self.admission_id)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.end()
    }
}

impl DirectAccepted {
    pub const STATE: &'static str = "accepted";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectRecoverableFailure {
    pub admission_id: String,
    pub run_id: Option<String>,
    pub failure: Failure,
}

impl Serialize for DirectRecoverableFailure {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "recoverable-failure")?;
        map.serialize_entry("admissionId", &self.admission_id)?;
        if let Some(value) = &self.run_id {
            map.serialize_entry("runId", value)?;
        }
        map.serialize_entry("failure", &self.failure)?;
        map.end()
    }
}

impl DirectRecoverableFailure {
    pub const STATE: &'static str = "recoverable-failure";
}

impl DirectRecoverableFailure {
    /// The fields without a default. The others have theirs.
    pub fn new(admission_id: String, failure: Failure) -> Self {
        Self {
            admission_id,
            run_id: None,
            failure,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestPrepared {
    pub admission_id: String,
    pub request_id: String,
}

impl Serialize for RequestPrepared {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "prepared")?;
        map.serialize_entry("admissionId", &self.admission_id)?;
        map.serialize_entry("requestId", &self.request_id)?;
        map.end()
    }
}

impl RequestPrepared {
    pub const STATE: &'static str = "prepared";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestAccepted {
    pub admission_id: String,
    pub request_id: String,
    pub run_id: String,
}

impl Serialize for RequestAccepted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "accepted")?;
        map.serialize_entry("admissionId", &self.admission_id)?;
        map.serialize_entry("requestId", &self.request_id)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.end()
    }
}

impl RequestAccepted {
    pub const STATE: &'static str = "accepted";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestRecoverableFailure {
    pub admission_id: String,
    pub request_id: String,
    pub run_id: Option<String>,
    pub failure: Failure,
}

impl Serialize for RequestRecoverableFailure {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "recoverable-failure")?;
        map.serialize_entry("admissionId", &self.admission_id)?;
        map.serialize_entry("requestId", &self.request_id)?;
        if let Some(value) = &self.run_id {
            map.serialize_entry("runId", value)?;
        }
        map.serialize_entry("failure", &self.failure)?;
        map.end()
    }
}

impl RequestRecoverableFailure {
    pub const STATE: &'static str = "recoverable-failure";
}

impl RequestRecoverableFailure {
    /// The fields without a default. The others have theirs.
    pub fn new(admission_id: String, request_id: String, failure: Failure) -> Self {
        Self {
            admission_id,
            request_id,
            run_id: None,
            failure,
        }
    }
}

/// The server-issued revision of a pending input as it was shown (#474): `inputs.list`'s
/// `OpenInputView.presentationRevision` and an `operator.page` input row's. Opaque. A durable
/// `operator.answer` that carries it is refused with `INPUT_STALE` unless it still names the
/// request as it is now, checked under the run's writer lease immediately before the answer is
/// recorded. A guard, never authority.
pub type PresentationRevision = String;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionDurable {
    pub run_id: String,
    pub step_run_id: String,
    pub request_id: String,
    pub option_id: String,
    pub note: Option<String>,
    pub presentation_revision: Option<String>,
}

impl Serialize for DecisionDurable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("lifetime", "durable")?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("stepRunId", &self.step_run_id)?;
        map.serialize_entry("requestId", &self.request_id)?;
        map.serialize_entry("optionId", &self.option_id)?;
        if let Some(value) = &self.note {
            map.serialize_entry("note", value)?;
        }
        map.serialize_entry("resume", &false)?;
        if let Some(value) = &self.presentation_revision {
            map.serialize_entry("presentationRevision", value)?;
        }
        map.end()
    }
}

impl DecisionDurable {
    pub const LIFETIME: &'static str = "durable";
    pub const RESUME: bool = false;
}

impl DecisionDurable {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, step_run_id: String, request_id: String, option_id: String) -> Self {
        Self {
            run_id,
            step_run_id,
            request_id,
            option_id,
            note: None,
            presentation_revision: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionLive {
    pub live: LiveDecisionTarget,
    pub option_id: String,
    pub note: Option<String>,
}

impl Serialize for DecisionLive {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("lifetime", "live")?;
        map.serialize_entry("live", &self.live)?;
        map.serialize_entry("optionId", &self.option_id)?;
        if let Some(value) = &self.note {
            map.serialize_entry("note", value)?;
        }
        map.end()
    }
}

impl DecisionLive {
    pub const LIFETIME: &'static str = "live";
}

impl DecisionLive {
    /// The fields without a default. The others have theirs.
    pub fn new(live: LiveDecisionTarget, option_id: String) -> Self {
        Self {
            live,
            option_id,
            note: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum OperatorCommandOutcomeOutcome {
        Recorded = "recorded",
        Cancelled = "cancelled",
        Requested = "requested",
        Ended = "ended",
        Unknown = "unknown",
    }
}

orrery_schema::string_enum! {
    pub enum OperatorCommandStatusParamsCommand {
        Answer = "answer",
        Cancel = "cancel",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorCommandStatusResultAbsent {
    pub as_of: String,
}

impl Serialize for OperatorCommandStatusResultAbsent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "absent")?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.end()
    }
}

impl OperatorCommandStatusResultAbsent {
    pub const STATE: &'static str = "absent";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorCommandStatusResultInProgress {
    pub operation_id: String,
    pub as_of: String,
}

impl Serialize for OperatorCommandStatusResultInProgress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "in-progress")?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("recovery", "inspect-or-retry")?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.end()
    }
}

impl OperatorCommandStatusResultInProgress {
    pub const STATE: &'static str = "in-progress";
    pub const RECOVERY: &'static str = "inspect-or-retry";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorCommandStatusResultResolved {
    pub operation_id: String,
    pub result: OperatorCommandOutcome,
    pub as_of: String,
}

impl Serialize for OperatorCommandStatusResultResolved {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "resolved")?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("result", &self.result)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.end()
    }
}

impl OperatorCommandStatusResultResolved {
    pub const STATE: &'static str = "resolved";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmittedResolved {
    pub operation_id: String,
    pub replayed: bool,
    pub result: AdmittedResolvedResult,
}

impl Serialize for AdmittedResolved {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "resolved")?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("replayed", &self.replayed)?;
        map.serialize_entry("result", &self.result)?;
        map.end()
    }
}

impl AdmittedResolved {
    pub const STATE: &'static str = "resolved";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum AdmittedResolvedResult {
    Request(Request),
    Direct(Direct),
}

impl<'de> Deserialize<'de> for AdmittedResolvedResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_object()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Request(inner));
        }
        if value.is_object()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Direct(inner));
        }
        Err(types::no_variant("AdmittedResolvedResult"))
    }
}

impl From<Request> for AdmittedResolvedResult {
    fn from(value: Request) -> Self {
        Self::Request(value)
    }
}

impl From<Direct> for AdmittedResolvedResult {
    fn from(value: Direct) -> Self {
        Self::Direct(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmittedInProgress {
    pub operation_id: String,
}

impl Serialize for AdmittedInProgress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "in-progress")?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("recovery", "inspect-or-retry")?;
        map.end()
    }
}

impl AdmittedInProgress {
    pub const STATE: &'static str = "in-progress";
    pub const RECOVERY: &'static str = "inspect-or-retry";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorMutationOperatorSubmitRequestResultResolved {
    pub operation_id: String,
    pub replayed: bool,
    pub result: Request,
}

impl Serialize for OperatorMutationOperatorSubmitRequestResultResolved {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "resolved")?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("replayed", &self.replayed)?;
        map.serialize_entry("result", &self.result)?;
        map.end()
    }
}

impl OperatorMutationOperatorSubmitRequestResultResolved {
    pub const STATE: &'static str = "resolved";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorMutationOperatorSubmitRequestResultInProgress {
    pub operation_id: String,
}

impl Serialize for OperatorMutationOperatorSubmitRequestResultInProgress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "in-progress")?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("recovery", "inspect-or-retry")?;
        map.end()
    }
}

impl OperatorMutationOperatorSubmitRequestResultInProgress {
    pub const STATE: &'static str = "in-progress";
    pub const RECOVERY: &'static str = "inspect-or-retry";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorMutationOperatorAdmitRunResultResolved {
    pub operation_id: String,
    pub replayed: bool,
    pub result: Direct,
}

impl Serialize for OperatorMutationOperatorAdmitRunResultResolved {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "resolved")?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("replayed", &self.replayed)?;
        map.serialize_entry("result", &self.result)?;
        map.end()
    }
}

impl OperatorMutationOperatorAdmitRunResultResolved {
    pub const STATE: &'static str = "resolved";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorMutationOperatorAdmitRunResultInProgress {
    pub operation_id: String,
}

impl Serialize for OperatorMutationOperatorAdmitRunResultInProgress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "in-progress")?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("recovery", "inspect-or-retry")?;
        map.end()
    }
}

impl OperatorMutationOperatorAdmitRunResultInProgress {
    pub const STATE: &'static str = "in-progress";
    pub const RECOVERY: &'static str = "inspect-or-retry";
}

/// `id`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 721);
/// `target`
pub static TARGET_SCHEMA: Schema = Schema::at(&super::GRAPH, 629);
/// `retry`
pub static RETRY_SCHEMA: Schema = Schema::at(&super::GRAPH, 722);
/// `OperatorDirectCommandSchema`
pub static OPERATOR_DIRECT_COMMAND_SCHEMA: Schema = Schema::at(&super::GRAPH, 723);
/// `OperatorRequestCommandSchema`
pub static OPERATOR_REQUEST_COMMAND_SCHEMA: Schema = Schema::at(&super::GRAPH, 724);
/// `failure`
pub static FAILURE_SCHEMA: Schema = Schema::at(&super::GRAPH, 725);
/// `direct`
pub static DIRECT_SCHEMA: Schema = Schema::at(&super::GRAPH, 730);
/// `request`
pub static REQUEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 734);
/// `PresentationRevisionSchema`
pub static PRESENTATION_REVISION_SCHEMA: Schema = Schema::at(&super::GRAPH, 735);
/// `decision`
pub static DECISION_SCHEMA: Schema = Schema::at(&super::GRAPH, 742);
/// `OperatorCommandOutcomeSchema`
pub static OPERATOR_COMMAND_OUTCOME_SCHEMA: Schema = Schema::at(&super::GRAPH, 745);
/// `receipt`
pub static RECEIPT_SCHEMA: Schema = Schema::at(&super::GRAPH, 747);
/// `OperatorCommandStatusParamsSchema`
pub static OPERATOR_COMMAND_STATUS_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 749);
/// `OperatorCommandStatusResultSchema`
pub static OPERATOR_COMMAND_STATUS_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 753);
/// `lookup`
pub static LOOKUP_SCHEMA: Schema = Schema::at(&super::GRAPH, 754);
/// `continuationLookup`
pub static CONTINUATION_LOOKUP_SCHEMA: Schema = Schema::at(&super::GRAPH, 755);
/// `admitted`
pub static ADMITTED_SCHEMA: Schema = Schema::at(&super::GRAPH, 759);
/// `OperatorMutationContracts`
pub static OPERATOR_MUTATION_CONTRACTS: SchemaTable = SchemaTable::new(&[
    ("operator.submitRequest/params", &super::GRAPH, 760),
    ("operator.submitRequest/result", &super::GRAPH, 762),
    ("operator.admitRun/params", &super::GRAPH, 763),
    ("operator.admitRun/result", &super::GRAPH, 765),
    ("operator.admission/params", &super::GRAPH, 754),
    ("operator.admission/result", &super::GRAPH, 759),
    ("operator.reconcileAdmission/params", &super::GRAPH, 754),
    ("operator.reconcileAdmission/result", &super::GRAPH, 759),
    ("operator.cancel/params", &super::GRAPH, 767),
    ("operator.cancel/result", &super::GRAPH, 747),
    ("operator.answer/params", &super::GRAPH, 768),
    ("operator.answer/result", &super::GRAPH, 747),
    ("operator.commandStatus/params", &super::GRAPH, 749),
    ("operator.commandStatus/result", &super::GRAPH, 753),
    ("operator.continueRun/params", &super::GRAPH, 769),
    ("operator.continueRun/result", &super::GRAPH, 720),
    ("operator.continuation/params", &super::GRAPH, 755),
    ("operator.continuation/result", &super::GRAPH, 717),
    ("operator.reconcileContinuation/params", &super::GRAPH, 755),
    ("operator.reconcileContinuation/result", &super::GRAPH, 717),
    ("operator.revise/params", &super::GRAPH, 770),
    ("operator.revise/result", &super::GRAPH, 278),
]);
orrery_schema::parsed!(Retry, RETRY_SCHEMA);
orrery_schema::parsed!(OperatorDirectCommand, OPERATOR_DIRECT_COMMAND_SCHEMA);
orrery_schema::parsed!(OperatorRequestCommand, OPERATOR_REQUEST_COMMAND_SCHEMA);
orrery_schema::parsed!(Failure, FAILURE_SCHEMA);
orrery_schema::parsed!(Direct, DIRECT_SCHEMA);
orrery_schema::parsed!(Request, REQUEST_SCHEMA);
orrery_schema::parsed!(Decision, DECISION_SCHEMA);
orrery_schema::parsed!(OperatorCommandOutcome, OPERATOR_COMMAND_OUTCOME_SCHEMA);
orrery_schema::parsed!(Receipt, RECEIPT_SCHEMA);
orrery_schema::parsed!(OperatorCommandStatusParams, OPERATOR_COMMAND_STATUS_PARAMS_SCHEMA);
orrery_schema::parsed!(OperatorCommandStatusResult, OPERATOR_COMMAND_STATUS_RESULT_SCHEMA);
orrery_schema::parsed!(Lookup, LOOKUP_SCHEMA);
orrery_schema::parsed!(ContinuationLookup, CONTINUATION_LOOKUP_SCHEMA);
orrery_schema::parsed!(Admitted, ADMITTED_SCHEMA);
