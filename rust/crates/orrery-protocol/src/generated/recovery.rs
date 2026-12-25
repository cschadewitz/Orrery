//! Generated from packages/protocol/src/recovery.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::admission_retry::{AdmissionExpectedScope, AdmissionInProgress};
use super::runs::RunSummaryView;
use orrery_model::generated::model_recovery::RecoveryAssessment;
use orrery_model::generated::model_run::{EffectReviewDecision, FileRestoreOutcome, FileRestoreStatus};

pub const RUNS_RECOVERY_METHOD: &str = "runs.recovery";

pub const RUNS_REVIEW_EFFECT_METHOD: &str = "runs.reviewEffect";

pub const RUNS_RECOVER_METHOD: &str = "runs.recover";

pub const RUNS_RESTORE_FILES_METHOD: &str = "runs.restoreFiles";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsRecoveryParams {
    pub run_id: String,
    /// One checkpoint, by step run id or by a node id that names exactly one: its detail and readiness.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<String>,
}

impl RunsRecoveryParams {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String) -> Self {
        Self {
            run_id,
            checkpoint: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsRecoveryResult {
    pub assessment: RecoveryAssessment,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsReviewEffectParams {
    pub run_id: String,
    /// The step attempt reviewed: an uncertain step from `runs.recovery`.
    pub step_run_id: String,
    pub decision: EffectReviewDecision,
    /// Why: recorded on `step.effect.reviewed` and shown with the review.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl RunsReviewEffectParams {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, step_run_id: String, decision: EffectReviewDecision) -> Self {
        Self {
            run_id,
            step_run_id,
            decision,
            note: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsReviewEffectResult {
    /// The root's row, marked `dryRun`.
    pub run: RunSummaryView,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsRestoreFilesParams {
    pub run_id: String,
    /// An uncertain step whose `fileCheckpoint` is set, from `runs.recovery`.
    pub step_run_id: String,
    /// The operator states that nothing else writes the step's files until the restore ends.
    /// Claude Code puts them back in place and Orrery cannot keep other writers out of a workspace,
    /// so without it nothing is restored (`refused`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclusive: Option<bool>,
}

impl RunsRestoreFilesParams {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, step_run_id: String) -> Self {
        Self {
            run_id,
            step_run_id,
            exclusive: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsRestoreFilesResult {
    /// The root's row, marked `dryRun`.
    pub run: RunSummaryView,
    pub as_of: String,
    /// How it went. `refused`: nothing was written or recorded, and `files` says which files were
    /// not Claude's (`changed`, `unobserved`). Otherwise the outcome is in the run log
    /// (`step.files.restored`), and each file is `restored` or `unconfirmed`. `notRestored` counts
    /// the step's calls no checkpoint covers (shell commands, MCP tools); the log names them.
    pub restore: RunsRestoreFilesResultRestore,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsRecoverParams {
    /// The failed run to recover.
    pub run_id: String,
    /// The checkpoint. The latest one that is not blocked when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<String>,
    /// The same key returns the same attempt; the same key for a different run or checkpoint conflicts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    /// A client guard, never authority: refuse unless the caller is this principal in this workspace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_scope: Option<AdmissionExpectedScope>,
}

impl RunsRecoverParams {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String) -> Self {
        Self {
            run_id,
            checkpoint: None,
            idempotency_key: None,
            expected_scope: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RunsRecoverReceipt {
    Accepted(RunsRecoverReceiptAccepted),
    RecoverableFailure(RunsRecoverReceiptRecoverableFailure),
}

impl<'de> Deserialize<'de> for RunsRecoverReceipt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("accepted") => types::read(value).map(Self::Accepted),
            Some("recoverable-failure") => types::read(value).map(Self::RecoverableFailure),
            _ => Err(types::unknown_tag("RunsRecoverReceipt", "state", &value)),
        }
    }
}

impl RunsRecoverReceipt {
    pub fn state(&self) -> &'static str {
        match self {
            Self::Accepted(_) => "accepted",
            Self::RecoverableFailure(_) => "recoverable-failure",
        }
    }

    pub fn operation_id(&self) -> &str {
        match self {
            Self::Accepted(inner) => &inner.operation_id,
            Self::RecoverableFailure(inner) => &inner.operation_id,
        }
    }

    pub fn admission_id(&self) -> &str {
        match self {
            Self::Accepted(inner) => &inner.admission_id,
            Self::RecoverableFailure(inner) => &inner.admission_id,
        }
    }
}

impl From<RunsRecoverReceiptAccepted> for RunsRecoverReceipt {
    fn from(value: RunsRecoverReceiptAccepted) -> Self {
        Self::Accepted(value)
    }
}

impl From<RunsRecoverReceiptRecoverableFailure> for RunsRecoverReceipt {
    fn from(value: RunsRecoverReceiptRecoverableFailure) -> Self {
        Self::RecoverableFailure(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RunsRecoverResult {
    RunsRecoverReceipt(RunsRecoverReceipt),
    InProgress(AdmissionInProgress),
}

impl<'de> Deserialize<'de> for RunsRecoverResult {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("state").and_then(Value::as_str) {
            Some("accepted") | Some("recoverable-failure") => types::read(value).map(Self::RunsRecoverReceipt),
            Some("in-progress") => types::read(value).map(Self::InProgress),
            _ => Err(types::unknown_tag("RunsRecoverResult", "state", &value)),
        }
    }
}

impl RunsRecoverResult {
    pub fn state(&self) -> &'static str {
        match self {
            Self::RunsRecoverReceipt(inner) => inner.state(),
            Self::InProgress(_) => "in-progress",
        }
    }
}

impl From<RunsRecoverReceipt> for RunsRecoverResult {
    fn from(value: RunsRecoverReceipt) -> Self {
        Self::RunsRecoverReceipt(value)
    }
}

impl From<AdmissionInProgress> for RunsRecoverResult {
    fn from(value: AdmissionInProgress) -> Self {
        Self::InProgress(value)
    }
}

/// How it went. `refused`: nothing was written or recorded, and `files` says which files were
/// not Claude's (`changed`, `unobserved`). Otherwise the outcome is in the run log
/// (`step.files.restored`), and each file is `restored` or `unconfirmed`. `notRestored` counts
/// the step's calls no checkpoint covers (shell commands, MCP tools); the log names them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsRestoreFilesResultRestore {
    pub outcome: FileRestoreOutcome,
    pub files: Vec<RunsRestoreFilesResultRestoreFiles>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped_links: Option<i64>,
    pub not_restored: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl RunsRestoreFilesResultRestore {
    /// The fields without a default. The others have theirs.
    pub fn new(outcome: FileRestoreOutcome, files: Vec<RunsRestoreFilesResultRestoreFiles>, not_restored: i64) -> Self {
        Self {
            outcome,
            files,
            skipped_links: None,
            not_restored,
            reason: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunsRestoreFilesResultRestoreFiles {
    pub path: String,
    pub status: FileRestoreStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsRecoverReceiptAccepted {
    pub operation_id: String,
    pub admission_id: String,
    /// The attempt: a new run, driven by the daemon from here.
    pub run_id: String,
    pub source_run_id: String,
}

impl Serialize for RunsRecoverReceiptAccepted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("operationId", &self.operation_id)?;
        map.serialize_entry("admissionId", &self.admission_id)?;
        map.serialize_entry("state", "accepted")?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("sourceRunId", &self.source_run_id)?;
        map.end()
    }
}

impl RunsRecoverReceiptAccepted {
    pub const STATE: &'static str = "accepted";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsRecoverReceiptRecoverableFailure {
    pub operation_id: String,
    pub admission_id: String,
    pub run_id: Option<String>,
    pub failure: RunsRecoverReceiptRecoverableFailureFailure,
}

impl Serialize for RunsRecoverReceiptRecoverableFailure {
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

impl RunsRecoverReceiptRecoverableFailure {
    pub const STATE: &'static str = "recoverable-failure";
}

impl RunsRecoverReceiptRecoverableFailure {
    /// The fields without a default. The others have theirs.
    pub fn new(
        operation_id: String,
        admission_id: String,
        failure: RunsRecoverReceiptRecoverableFailureFailure,
    ) -> Self {
        Self {
            operation_id,
            admission_id,
            run_id: None,
            failure,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RunsRecoverReceiptRecoverableFailureFailure {
    pub code: String,
    pub message: String,
}

impl Serialize for RunsRecoverReceiptRecoverableFailureFailure {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("code", &self.code)?;
        map.serialize_entry("message", &self.message)?;
        map.serialize_entry("recovery", "reconcile")?;
        map.end()
    }
}

impl RunsRecoverReceiptRecoverableFailureFailure {
    pub const RECOVERY: &'static str = "reconcile";
}

/// `RunsRecoveryParamsSchema`
pub static RUNS_RECOVERY_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1807);
/// `RunsRecoveryResultSchema`
pub static RUNS_RECOVERY_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1808);
/// `RunsReviewEffectParamsSchema`
pub static RUNS_REVIEW_EFFECT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1809);
/// `RunsReviewEffectResultSchema`
pub static RUNS_REVIEW_EFFECT_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1810);
/// `RunsRestoreFilesParamsSchema`
pub static RUNS_RESTORE_FILES_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1811);
/// `RunsRestoreFilesResultSchema`
pub static RUNS_RESTORE_FILES_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1815);
/// `RunsRecoverParamsSchema`
pub static RUNS_RECOVER_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1816);
/// `RunsRecoverReceiptSchema`
pub static RUNS_RECOVER_RECEIPT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1818);
/// `RunsRecoverResultSchema`
pub static RUNS_RECOVER_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1819);
orrery_schema::parsed!(RunsRecoveryParams, RUNS_RECOVERY_PARAMS_SCHEMA);
orrery_schema::parsed!(RunsRecoveryResult, RUNS_RECOVERY_RESULT_SCHEMA);
orrery_schema::parsed!(RunsReviewEffectParams, RUNS_REVIEW_EFFECT_PARAMS_SCHEMA);
orrery_schema::parsed!(RunsReviewEffectResult, RUNS_REVIEW_EFFECT_RESULT_SCHEMA);
orrery_schema::parsed!(RunsRestoreFilesParams, RUNS_RESTORE_FILES_PARAMS_SCHEMA);
orrery_schema::parsed!(RunsRestoreFilesResult, RUNS_RESTORE_FILES_RESULT_SCHEMA);
orrery_schema::parsed!(RunsRecoverParams, RUNS_RECOVER_PARAMS_SCHEMA);
orrery_schema::parsed!(RunsRecoverReceipt, RUNS_RECOVER_RECEIPT_SCHEMA);
orrery_schema::parsed!(RunsRecoverResult, RUNS_RECOVER_RESULT_SCHEMA);
