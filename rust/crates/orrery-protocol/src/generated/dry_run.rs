//! Generated from packages/protocol/src/dry-run.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

use super::runs::RunSummaryView;
use orrery_model::generated::model_run::{DryRunFixtures, DryRunReport, DryRunSimulatedPrompts};

pub const WORKFLOW_DRAFTS_DRY_RUN_METHOD: &str = "workflowDrafts.dryRun";

pub const RUNS_DRY_RUN_REPORT_METHOD: &str = "runs.dryRunReport";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDraftDryRunParams {
    pub workflow_id: String,
    /// The draft revision to simulate; a later edit is `CONFIG_STALE`, as for every draft write.
    pub expected_revision: i64,
    /// Launch inputs, validated as a live launch validates them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vars: Option<IndexMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixtures: Option<DryRunFixtures>,
    /// Most steps across the whole tree; 500 when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_steps: Option<i64>,
}

impl WorkflowDraftDryRunParams {
    /// The fields without a default. The others have theirs.
    pub fn new(workflow_id: String, expected_revision: i64) -> Self {
        Self {
            workflow_id,
            expected_revision,
            vars: None,
            fixtures: None,
            max_steps: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDraftDryRunResult {
    pub run_id: String,
    /// The root's row, marked `dryRun`.
    pub run: RunSummaryView,
    pub report: DryRunReport,
    /// Protocol 2.32 (#1380): what each agent visit would have sent, for this caller only. Not part
    /// of the report, which `runs.dryRunReport` reads again from the log: the rendered text is never
    /// persisted, so a later read has the hashes alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub simulated_prompts: Option<DryRunSimulatedPrompts>,
    pub as_of: String,
}

impl WorkflowDraftDryRunResult {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, run: RunSummaryView, report: DryRunReport, as_of: String) -> Self {
        Self {
            run_id,
            run,
            report,
            simulated_prompts: None,
            as_of,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsDryRunReportParams {
    pub run_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunsDryRunReportResult {
    pub report: DryRunReport,
    pub as_of: String,
}

/// `WorkflowDraftDryRunParamsSchema`
pub static WORKFLOW_DRAFT_DRY_RUN_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1662);
/// `WorkflowDraftDryRunResultSchema`
pub static WORKFLOW_DRAFT_DRY_RUN_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1664);
/// `RunsDryRunReportParamsSchema`
pub static RUNS_DRY_RUN_REPORT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1665);
/// `RunsDryRunReportResultSchema`
pub static RUNS_DRY_RUN_REPORT_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1666);
orrery_schema::parsed!(WorkflowDraftDryRunParams, WORKFLOW_DRAFT_DRY_RUN_PARAMS_SCHEMA);
orrery_schema::parsed!(WorkflowDraftDryRunResult, WORKFLOW_DRAFT_DRY_RUN_RESULT_SCHEMA);
orrery_schema::parsed!(RunsDryRunReportParams, RUNS_DRY_RUN_REPORT_PARAMS_SCHEMA);
orrery_schema::parsed!(RunsDryRunReportResult, RUNS_DRY_RUN_REPORT_RESULT_SCHEMA);
