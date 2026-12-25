//! Generated from packages/protocol/src/continuation-admission.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::admission_retry::RetryOptions;

pub const RUNS_CONTINUE_METHOD: &str = "runs.continue";

pub const CONTINUATIONS_GET_METHOD: &str = "continuations.get";

pub const CONTINUATIONS_RECONCILE_METHOD: &str = "continuations.reconcile";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuationCommand {
    pub run_id: String,
    pub expected_boundary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<ContinuationCommandDecision>,
}

impl ContinuationCommand {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, expected_boundary: String) -> Self {
        Self {
            run_id,
            expected_boundary,
            decision: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunsContinueParams {
    pub command: ContinuationCommand,
    pub retry: RetryOptions,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuationsGetParams {
    pub continuation_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuationReceipt {
    pub operation_id: String,
    pub continuation_id: String,
    pub run_id: String,
    pub expected_boundary: String,
    pub state: ContinuationReceiptState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<ContinuationReceiptBlockedReason>,
}

impl ContinuationReceipt {
    /// The fields without a default. The others have theirs.
    pub fn new(
        operation_id: String,
        continuation_id: String,
        run_id: String,
        expected_boundary: String,
        state: ContinuationReceiptState,
    ) -> Self {
        Self {
            operation_id,
            continuation_id,
            run_id,
            expected_boundary,
            state,
            blocked_reason: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RunsContinueResult {
    Resolved(RunsContinueResultResolved),
    InProgress(RunsContinueResultInProgress),
}

impl<'de> Deserialize<'de> for RunsContinueResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("resolved") => types::read(value).map(Self::Resolved),
            Some("in-progress") => types::read(value).map(Self::InProgress),
            _ => Err(types::unknown_tag("RunsContinueResult", "state", &value)),
        }
    }
}

impl RunsContinueResult {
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

impl From<RunsContinueResultResolved> for RunsContinueResult {
    fn from(value: RunsContinueResultResolved) -> Self {
        Self::Resolved(value)
    }
}

impl From<RunsContinueResultInProgress> for RunsContinueResult {
    fn from(value: RunsContinueResultInProgress) -> Self {
        Self::InProgress(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuationCommandDecision {
    pub request_id: String,
    pub option_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl ContinuationCommandDecision {
    /// The fields without a default. The others have theirs.
    pub fn new(request_id: String, option_id: String) -> Self {
        Self {
            request_id,
            option_id,
            note: None,
        }
    }
}

pub type ContinuationsReconcileParams = ContinuationsGetParams;

orrery_schema::string_enum! {
    pub enum ContinuationReceiptState {
        Prepared = "prepared",
        Accepted = "accepted",
        Blocked = "blocked",
        Settled = "settled",
    }
}

orrery_schema::string_enum! {
    pub enum ContinuationReceiptBlockedReason {
        AuthorityUnavailable = "authority-unavailable",
        Leased = "leased",
        UnsafeBoundary = "unsafe-boundary",
        GenerationUnavailable = "generation-unavailable",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsContinueResultResolved {
    pub operation_id: String,
    pub replayed: bool,
    pub result: ContinuationReceipt,
}

impl Serialize for RunsContinueResultResolved {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "resolved")?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("replayed", &self.replayed)?;
        map.serialize_entry("result", &self.result)?;
        map.end()
    }
}

impl RunsContinueResultResolved {
    pub const STATE: &'static str = "resolved";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsContinueResultInProgress {
    pub operation_id: String,
}

impl Serialize for RunsContinueResultInProgress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "in-progress")?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("recovery", "inspect-or-retry")?;
        map.end()
    }
}

impl RunsContinueResultInProgress {
    pub const STATE: &'static str = "in-progress";
    pub const RECOVERY: &'static str = "inspect-or-retry";
}

/// `id`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 701);
/// `ContinuationCommandSchema`
pub static CONTINUATION_COMMAND_SCHEMA: Schema = Schema::at(&super::GRAPH, 707);
/// `RunsContinueParamsSchema`
pub static RUNS_CONTINUE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 709);
/// `ContinuationsGetParamsSchema`
pub static CONTINUATIONS_GET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 711);
/// `ContinuationsReconcileParamsSchema`
pub static CONTINUATIONS_RECONCILE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 711);
/// `ContinuationReceiptSchema`
pub static CONTINUATION_RECEIPT_SCHEMA: Schema = Schema::at(&super::GRAPH, 715);
/// `RunsContinueResultSchema`
pub static RUNS_CONTINUE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 718);
orrery_schema::parsed!(ContinuationCommand, CONTINUATION_COMMAND_SCHEMA);
orrery_schema::parsed!(RunsContinueParams, RUNS_CONTINUE_PARAMS_SCHEMA);
orrery_schema::parsed!(ContinuationsGetParams, CONTINUATIONS_GET_PARAMS_SCHEMA);
orrery_schema::parsed!(ContinuationReceipt, CONTINUATION_RECEIPT_SCHEMA);
orrery_schema::parsed!(RunsContinueResult, RUNS_CONTINUE_RESULT_SCHEMA);
