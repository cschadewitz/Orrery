//! Generated from packages/protocol/src/operator-boundary-projection.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use super::live_input::LiveInputView;
use super::operator_reads::{OperatorPageParams, OperatorRow, OperatorRowOptions, OperatorTarget};
use super::revision_input::RevisionBoundaryView;
use orrery_model::generated::model_elicitation::ElicitationForm;

orrery_schema::string_enum! {
    pub enum State {
        Available = "available",
        Unsupported = "unsupported",
        Unavailable = "unavailable",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorBoundaryRow {
    /// `here`, or the `remotes\[]` id.
    pub id: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_generation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub child_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template_pack: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<OperatorRowOptions>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live: Option<LiveInputView>,
    /// A durable gate's presentation revision (2.125, #474), as `OpenInputView.presentationRevision`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presentation_revision: Option<String>,
    /// An agent's question (#1133): the form its live answer must fit, as the run recorded it.
    /// The answer is `encodeElicitationAnswer`'s JSON, sent as `operator.answer`'s `optionId`.
    /// A daemon from before this field sends none, and an older client strips it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub form: Option<ElicitationForm>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_boundary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    /// A work item's slug, or a plan's, decision's or risk's key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    /// The host an agent is spawned on: `local`, or a configured host's id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    /// Where the scheduler put a work item: `ready`, `running`, `waiting`, `held`, `unschedulable`, `done`, `failed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub classification: Option<String>,
    /// A work item's open-risk exposure, or a risk's own level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk_level: Option<String>,
    /// Work items the row names: those a work item depends on, those a decision blocks, those a
    /// risk affects. At most 100; past that `omitted` says `more-work-items`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_ids: Option<Vec<String>>,
    /// Named counts: a plan's items per classification, an agent's or the daemon's sessions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counts: Option<IndexMap<String, i64>>,
    /// The scheduler's own lines for why a work item is where it is (untrusted plan text).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasons: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omitted: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub continuation_state: Option<State>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision_state: Option<State>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<RevisionBoundaryView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision_action_id: Option<String>,
}

impl OperatorBoundaryRow {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, kind: String) -> Self {
        Self {
            id,
            kind,
            run_id: None,
            step_run_id: None,
            node_id: None,
            workflow_id: None,
            workflow_version: None,
            workflow_revision: None,
            config_generation: None,
            parent_run_id: None,
            child_run_id: None,
            request_id: None,
            work_item_id: None,
            artifact_id: None,
            agent_id: None,
            model_id: None,
            template_id: None,
            template_pack: None,
            source: None,
            from: None,
            to: None,
            seq: None,
            attempt: None,
            status: None,
            error_code: None,
            at: None,
            text: None,
            options: None,
            live: None,
            presentation_revision: None,
            form: None,
            version: None,
            media_type: None,
            size: None,
            content_hash: None,
            expected_boundary: None,
            plan_id: None,
            slug: None,
            host_id: None,
            classification: None,
            risk_level: None,
            work_item_ids: None,
            counts: None,
            reasons: None,
            omitted: None,
            continuation_state: None,
            revision_state: None,
            revision: None,
            revision_action_id: None,
        }
    }
}

/// Internal trusted composition validation, never RPC params or proof of authorization.
/// declaredRevisionActionId comes from the pinned declaration, not the requested row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorBoundaryProjection {
    pub params: OperatorPageParams,
    pub before: OperatorRow,
    pub after: OperatorBoundaryRow,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declared_revision_action_id: Option<String>,
}

impl OperatorBoundaryProjection {
    /// The fields without a default. The others have theirs.
    pub fn new(params: OperatorPageParams, before: OperatorRow, after: OperatorBoundaryRow) -> Self {
        Self {
            params,
            before,
            after,
            declared_revision_action_id: None,
        }
    }
}

/// Consumers opt into this result only when real authorized enrichment is mounted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperatorBoundaryPageResult {
    /// The store the bundled daemon serves, from its `hello` identity on the app's own connection.
    pub target: OperatorTarget,
    pub items: Vec<OperatorBoundaryRow>,
    pub as_of: String,
    pub revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub truncated: bool,
    pub restart_required: bool,
}

impl OperatorBoundaryPageResult {
    /// The fields without a default. The others have theirs.
    pub fn new(
        target: OperatorTarget,
        items: Vec<OperatorBoundaryRow>,
        as_of: String,
        revision: String,
        truncated: bool,
        restart_required: bool,
    ) -> Self {
        Self {
            target,
            items,
            as_of,
            revision,
            next_cursor: None,
            truncated,
            restart_required,
        }
    }
}

/// `state`
pub static STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2213);
/// `OperatorBoundaryRowSchema`
pub static OPERATOR_BOUNDARY_ROW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2216);
/// `OperatorBoundaryProjectionSchema`
pub static OPERATOR_BOUNDARY_PROJECTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2218);
/// `OperatorBoundaryPageResultSchema`
pub static OPERATOR_BOUNDARY_PAGE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2220);
orrery_schema::parsed!(OperatorBoundaryRow, OPERATOR_BOUNDARY_ROW_SCHEMA);
orrery_schema::parsed!(OperatorBoundaryProjection, OPERATOR_BOUNDARY_PROJECTION_SCHEMA);
orrery_schema::parsed!(OperatorBoundaryPageResult, OPERATOR_BOUNDARY_PAGE_RESULT_SCHEMA);
