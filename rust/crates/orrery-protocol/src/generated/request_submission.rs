//! Generated from packages/protocol/src/request-submission.ts by rust/schema-export. Do not edit.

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
use orrery_model::generated::model_run::RunOverrides;

pub const REQUESTS_SUBMIT_METHOD: &str = "requests.submit";

pub const REQUESTS_RECONCILE_METHOD: &str = "requests.reconcile";

pub const REQUESTS_ADMISSION_METHOD: &str = "requests.admission";

pub const REQUESTS_ADMISSIONS_METHOD: &str = "requests.admissions";

/// `coordinator` (#1893) is the operator Request command's alone: `requests.submit` never takes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestsSubmitParams {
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

impl RequestsSubmitParams {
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
pub struct RequestsAdmissionParams {
    pub admission_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestsAdmissionsParams {}

/// Runtime receipt validation for app clients; preserves Request identity on every state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RequestsSubmitResult {
    Prepared(RequestsSubmitResultPrepared),
    Accepted(RequestsSubmitResultAccepted),
    RecoverableFailure(RequestsSubmitResultRecoverableFailure),
}

impl<'de> Deserialize<'de> for RequestsSubmitResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("prepared") => types::read(value).map(Self::Prepared),
            Some("accepted") => types::read(value).map(Self::Accepted),
            Some("recoverable-failure") => types::read(value).map(Self::RecoverableFailure),
            _ => Err(types::unknown_tag("RequestsSubmitResult", "state", &value)),
        }
    }
}

impl RequestsSubmitResult {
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

impl From<RequestsSubmitResultPrepared> for RequestsSubmitResult {
    fn from(value: RequestsSubmitResultPrepared) -> Self {
        Self::Prepared(value)
    }
}

impl From<RequestsSubmitResultAccepted> for RequestsSubmitResult {
    fn from(value: RequestsSubmitResultAccepted) -> Self {
        Self::Accepted(value)
    }
}

impl From<RequestsSubmitResultRecoverableFailure> for RequestsSubmitResult {
    fn from(value: RequestsSubmitResultRecoverableFailure) -> Self {
        Self::RecoverableFailure(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestsSubmitResultPrepared {
    pub admission_id: String,
    pub request_id: String,
}

impl Serialize for RequestsSubmitResultPrepared {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "prepared")?;
        map.serialize_entry("admissionId", &self.admission_id)?;
        map.serialize_entry("requestId", &self.request_id)?;
        map.end()
    }
}

impl RequestsSubmitResultPrepared {
    pub const STATE: &'static str = "prepared";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestsSubmitResultAccepted {
    pub admission_id: String,
    pub request_id: String,
    pub run_id: String,
}

impl Serialize for RequestsSubmitResultAccepted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", "accepted")?;
        map.serialize_entry("admissionId", &self.admission_id)?;
        map.serialize_entry("requestId", &self.request_id)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.end()
    }
}

impl RequestsSubmitResultAccepted {
    pub const STATE: &'static str = "accepted";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestsSubmitResultRecoverableFailure {
    pub admission_id: String,
    pub request_id: String,
    pub run_id: Option<String>,
    pub failure: RequestsSubmitResultRecoverableFailureFailure,
}

impl Serialize for RequestsSubmitResultRecoverableFailure {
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

impl RequestsSubmitResultRecoverableFailure {
    pub const STATE: &'static str = "recoverable-failure";
}

impl RequestsSubmitResultRecoverableFailure {
    /// The fields without a default. The others have theirs.
    pub fn new(
        admission_id: String,
        request_id: String,
        failure: RequestsSubmitResultRecoverableFailureFailure,
    ) -> Self {
        Self {
            admission_id,
            request_id,
            run_id: None,
            failure,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RequestsSubmitResultRecoverableFailureFailure {
    pub code: Value,
    pub message: String,
}

impl Serialize for RequestsSubmitResultRecoverableFailureFailure {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("code", &self.code)?;
        map.serialize_entry("message", &self.message)?;
        map.serialize_entry("recovery", "reconcile")?;
        map.end()
    }
}

impl RequestsSubmitResultRecoverableFailureFailure {
    pub const RECOVERY: &'static str = "reconcile";
}

/// `RequestsSubmitParamsSchema`
pub static REQUESTS_SUBMIT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2227);
/// `RequestsAdmissionParamsSchema`
pub static REQUESTS_ADMISSION_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2228);
/// `RequestsAdmissionsParamsSchema`
pub static REQUESTS_ADMISSIONS_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2229);
/// `RequestsSubmitResultSchema`
pub static REQUESTS_SUBMIT_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2237);
orrery_schema::parsed!(RequestsSubmitParams, REQUESTS_SUBMIT_PARAMS_SCHEMA);
orrery_schema::parsed!(RequestsAdmissionParams, REQUESTS_ADMISSION_PARAMS_SCHEMA);
orrery_schema::parsed!(RequestsAdmissionsParams, REQUESTS_ADMISSIONS_PARAMS_SCHEMA);
orrery_schema::parsed!(RequestsSubmitResult, REQUESTS_SUBMIT_RESULT_SCHEMA);
