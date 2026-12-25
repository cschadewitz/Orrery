//! Generated from packages/protocol/src/workflows.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

use super::workflow_inputs::WorkflowInputSchemaView;

pub const WORKFLOWS_LIST_METHOD: &str = "workflows.list";

pub const WORKFLOWS_GET_METHOD: &str = "workflows.get";

/// The separator in an inline graph's id: `ai-sdlc::review-loop`, and
/// `program::fanout::analysis` for one named branch of a `parallel`. It is the engine's own
/// spelling (`Orchestrator.resolveDefinition`), published here so a client can build the id
/// of a nested graph it wants to fetch rather than parsing one it was given.
pub const INLINE_WORKFLOW_SEPARATOR: &str = "::";

/// One edge, as the canvas draws it. `when` is Orrery's expression language, shown verbatim.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowEdgeView {
    pub from: String,
    pub to: String,
    /// The condition this edge is taken under; absent means the default edge.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// The author's words for the edge, when they wrote any - the label the canvas prints.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl WorkflowEdgeView {
    /// The fields without a default. The others have theirs.
    pub fn new(from: String, to: String) -> Self {
        Self {
            from,
            to,
            when: None,
            label: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowNodeView {
    pub id: String,
    pub r#type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub fields: IndexMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_attempts: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nested: Option<Vec<WorkflowView>>,
}

impl WorkflowNodeView {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, r#type: String, fields: IndexMap<String, Value>) -> Self {
        Self {
            id,
            r#type,
            name: None,
            description: None,
            fields,
            max_attempts: None,
            nested: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowView {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub start: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inputs: Option<IndexMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<WorkflowInputSchemaView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vars: Option<IndexMap<String, Value>>,
    pub nodes: Vec<WorkflowNodeView>,
    pub edges: Vec<WorkflowEdgeView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub versions: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
}

impl WorkflowView {
    /// The fields without a default. The others have theirs.
    pub fn new(
        id: String,
        name: String,
        version: String,
        start: String,
        nodes: Vec<WorkflowNodeView>,
        edges: Vec<WorkflowEdgeView>,
    ) -> Self {
        Self {
            id,
            name,
            version,
            description: None,
            start,
            inputs: None,
            input_schema: None,
            vars: None,
            nodes,
            edges,
            versions: None,
            pinned: None,
        }
    }
}

/// One workflow as a row: the picker, the viewer's workflow list, and the run-start form's
/// choices (#178).
///
/// There is deliberately no "shipped or user-defined" flag. A daemon loads every workflow
/// from the glob in `orrery.config.yaml` into one registry, which keeps the id, the name and
/// the graph and not the path it came from - so the daemon cannot tell the two apart, and a
/// field that guessed would be wrong for anyone who copied `ai-sdlc.yaml` into their own
/// workspace and edited it. It is an omission, not an oversight.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowSummaryView {
    pub id: String,
    pub name: String,
    /// The version on disk right now. `versions` on `workflows.get` says which others have run.
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// How many nodes the top-level graph has. Nodes inside a nested graph are not counted.
    pub node_count: i64,
    pub edge_count: i64,
    /// The node a run enters at.
    pub start: String,
}

impl WorkflowSummaryView {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, name: String, version: String, node_count: i64, edge_count: i64, start: String) -> Self {
        Self {
            id,
            name,
            version,
            description: None,
            node_count,
            edge_count,
            start,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowsListParams {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowsListResult {
    /// Every workflow the daemon has registered, by id.
    pub workflows: Vec<WorkflowSummaryView>,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowsGetParams {
    /// A registered workflow's id, or an inline graph's `parent::node` (`parent::node::branch`
    /// for a named `parallel` branch).
    pub id: String,
    /// The version to return: the one on disk, or one kept in the workflow-version store (#179).
    /// Anything else answers `WORKFLOW_VERSION_NOT_FOUND`, with the versions that exist in the
    /// details, rather than a graph that is not the one asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

impl WorkflowsGetParams {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String) -> Self {
        Self { id, version: None }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowsGetResult {
    pub workflow: WorkflowView,
    pub as_of: String,
}

/// `WorkflowEdgeViewSchema`
pub static WORKFLOW_EDGE_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1305);
/// `WorkflowNodeViewSchema`
pub static WORKFLOW_NODE_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1306);
/// `WorkflowViewSchema`
pub static WORKFLOW_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1307);
/// `WorkflowSummaryViewSchema`
pub static WORKFLOW_SUMMARY_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 1308);
/// `WorkflowsListParamsSchema`
pub static WORKFLOWS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1309);
/// `WorkflowsListResultSchema`
pub static WORKFLOWS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1311);
/// `WorkflowsGetParamsSchema`
pub static WORKFLOWS_GET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1312);
/// `WorkflowsGetResultSchema`
pub static WORKFLOWS_GET_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1313);
orrery_schema::parsed!(WorkflowEdgeView, WORKFLOW_EDGE_VIEW_SCHEMA);
orrery_schema::parsed!(WorkflowNodeView, WORKFLOW_NODE_VIEW_SCHEMA);
orrery_schema::parsed!(WorkflowView, WORKFLOW_VIEW_SCHEMA);
orrery_schema::parsed!(WorkflowSummaryView, WORKFLOW_SUMMARY_VIEW_SCHEMA);
orrery_schema::parsed!(WorkflowsListParams, WORKFLOWS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(WorkflowsListResult, WORKFLOWS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(WorkflowsGetParams, WORKFLOWS_GET_PARAMS_SCHEMA);
orrery_schema::parsed!(WorkflowsGetResult, WORKFLOWS_GET_RESULT_SCHEMA);
