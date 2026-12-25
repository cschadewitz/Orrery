//! Generated from packages/protocol/src/agent-ui-catalog.ts by rust/schema-export. Do not edit.

use orrery_js::regexp::RegExp;
use orrery_schema::Schema;
use orrery_schema::SchemaTable;
use serde::Deserialize;
use serde::Serialize;
use std::sync::LazyLock;

use super::agent_ui_limits::{UiTimeField, UiTimeWindow, UiWindow};
use super::inputs::InputKind;
use super::plan::ItemClassification;
use super::status::DisplayStatus;
use orrery_model::generated::model_plan::DependencyStatus;
use orrery_model::generated::model_request::WorkItemStatus;
use orrery_model::generated::model_run::RunOutcome;

/// What a field of a data source is. The type, never the spec, decides how a value is drawn:
/// machine text is mono, a name is sans, a status is a glyph and a word.
///
/// - `id`: a typed id the daemon returned, with the object's name when it has one.
/// - `status`: one of the eight run statuses.
/// - `health`: an agent's health state.
/// - `schedule`: a plan item's schedule class.
/// - `time`: an instant (ISO 8601). `duration`: milliseconds. `count`: a whole number.
/// - `machine`: an id-like word the engine wrote (a workflow id, an error code, a host).
/// - `text`: a name or sentence the engine recorded, cut to a bound, drawn as inert text.
pub const UI_FIELD_TYPES: &[&str] = &[
    "id", "status", "health", "schedule", "time", "duration", "count", "machine", "text",
];

/// How a column or value may ask for a field to be presented (`as`).
pub const UI_PRESENTATIONS: &[&str] = &[
    "text", "machine", "object", "status", "health", "schedule", "time", "duration", "count",
];

/// The kinds of object a typed id may name. A row links to its object from this and the id.
pub const UI_ID_KINDS: &[&str] = &["run", "step", "gate", "workItem", "plan", "agent", "workflow"];

pub const UI_DATA_SHAPES: &[&str] = &["rows", "record", "groups"];

pub const UI_DATA_SOURCE_IDS: &[&str] = &[
    "runs.list",
    "runs.countByStatus",
    "runs.countByWorkflow",
    "run.steps",
    "inputs.list",
    "agents.list",
    "agents.sessionSlots",
    "claims.list",
    "plans.list",
    "plan.items",
    "plan.schedule",
    "workflows.list",
    "runs.countByTime",
    "plan.dependencies",
    "workflow.nodes",
    "workflow.edges",
];

pub const UI_COMPONENT_KINDS: &[&str] = &[
    "stack",
    "grid",
    "section",
    "note",
    "stat",
    "status-counts",
    "bar-list",
    "table",
    "list",
    "key-value",
    "timeline",
    "workflow-graph",
    "dependency-graph",
];

/// What a `kind` looks like, known or not: how a reader recognises a kind from a newer minor.
pub static UI_KIND_PATTERN: LazyLock<&RegExp> = LazyLock::new(|| orrery_js::regexp!(r"^[a-z][a-z0-9-]{0,39}$", ""));

/// What a source id looks like, known or not.
pub static UI_SOURCE_PATTERN: LazyLock<&RegExp> =
    LazyLock::new(|| orrery_js::regexp!(r"^[a-z][A-Za-z0-9]{0,39}(?:\.[a-z][A-Za-z0-9]{0,39}){0,3}$", ""));

/// The field types a `list`'s `status` slot may show.
pub const UI_LIST_STATUS_TYPES: &[&str] = &["status", "health", "schedule"];

orrery_schema::string_enum! {
    pub enum UiFieldType {
        Id = "id",
        Status = "status",
        Health = "health",
        Schedule = "schedule",
        Time = "time",
        Duration = "duration",
        Count = "count",
        Machine = "machine",
        Text = "text",
    }
}

orrery_schema::string_enum! {
    pub enum UiPresentation {
        Text = "text",
        Machine = "machine",
        Object = "object",
        Status = "status",
        Health = "health",
        Schedule = "schedule",
        Time = "time",
        Duration = "duration",
        Count = "count",
    }
}

orrery_schema::string_enum! {
    pub enum UiIdKind {
        Run = "run",
        Step = "step",
        Gate = "gate",
        WorkItem = "workItem",
        Plan = "plan",
        Agent = "agent",
        Workflow = "workflow",
    }
}

orrery_schema::string_enum! {
    pub enum UiDataShape {
        Rows = "rows",
        Record = "record",
        Groups = "groups",
    }
}

/// One bucket of `runs.countByTime` (spec 1.1), as its resolver counts it: the read model its
/// rows project. A bucket is `\[start, end)`; every count is of the caller's own rows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiTimeBucket {
    pub start: String,
    pub end: String,
    pub total: i64,
    pub running: i64,
    pub waiting: i64,
    pub succeeded: i64,
    pub failed: i64,
    pub cancelled: i64,
    pub blocked: i64,
    pub held: i64,
    pub stale: i64,
}

/// The part of a `WorkflowNodeView` a view may read (spec 1.1): which node, what type, and the
/// author's name for it. Never `fields` (prompts, questions, vars, commands), a description or a
/// nested graph.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiWorkflowNodeHead {
    pub id: String,
    pub r#type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl UiWorkflowNodeHead {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, r#type: String) -> Self {
        Self { id, r#type, name: None }
    }
}

/// A value of one binding: `{ "data": "slots", "field": "inUse" }`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiValueRef {
    pub data: String,
    pub field: String,
}

/// A field of the binding the component is bound to, and how to present it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiFieldRef {
    pub field: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#as: Option<UiPresentation>,
}

impl UiFieldRef {
    /// The fields without a default. The others have theirs.
    pub fn new(field: String) -> Self {
        Self { field, r#as: None }
    }
}

/// A labelled field: a table column, a key-value pair.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiLabelledField {
    pub field: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#as: Option<UiPresentation>,
}

impl UiLabelledField {
    /// The fields without a default. The others have theirs.
    pub fn new(field: String, label: String) -> Self {
        Self {
            field,
            label,
            r#as: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDataSourcesRunsListParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<DisplayStatus>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Vec<RunOutcome>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roots: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_within: Option<UiWindow>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDataSourcesRunsCountByStatusParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Vec<RunOutcome>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roots: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_within: Option<UiWindow>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDataSourcesRunsCountByWorkflowParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<DisplayStatus>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Vec<RunOutcome>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roots: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_within: Option<UiWindow>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDataSourcesRunStepsParams {
    pub run_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDataSourcesInputsListParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<Vec<InputKind>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiDataSourcesAgentsListParams {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiDataSourcesAgentsSessionSlotsParams {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDataSourcesClaimsListParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiDataSourcesPlansListParams {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDataSourcesPlanItemsParams {
    pub plan_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<WorkItemStatus>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub classification: Option<Vec<ItemClassification>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

impl UiDataSourcesPlanItemsParams {
    /// The fields without a default. The others have theirs.
    pub fn new(plan_id: String) -> Self {
        Self {
            plan_id,
            status: None,
            classification: None,
            request_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDataSourcesPlanScheduleParams {
    pub plan_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiDataSourcesWorkflowsListParams {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDataSourcesRunsCountByTimeParams {
    /// The window counted, ending at the end of the daemon's current clock hour: P1D by the hour, P7D and P30D by the day.
    pub window: UiTimeWindow,
    /// Which instant puts a run in a bucket: when it was created (the default) or when it finished.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<UiTimeField>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Vec<RunOutcome>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roots: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
}

impl UiDataSourcesRunsCountByTimeParams {
    /// The fields without a default. The others have theirs.
    pub fn new(window: UiTimeWindow) -> Self {
        Self {
            window,
            by: None,
            outcome: None,
            workflow_id: None,
            roots: None,
            parent_run_id: None,
            request_id: None,
            work_item_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDataSourcesPlanDependenciesParams {
    pub plan_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<DependencyStatus>>,
}

impl UiDataSourcesPlanDependenciesParams {
    /// The fields without a default. The others have theirs.
    pub fn new(plan_id: String) -> Self {
        Self { plan_id, status: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDataSourcesWorkflowNodesParams {
    pub workflow_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiComponentsStackProps {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiComponentsGridProps {
    pub columns: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiComponentsSectionProps {
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiComponentsNoteProps {
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiComponentsStatProps {
    pub label: String,
    pub value: UiValueRef,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub of: Option<UiValueRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub noun: Option<String>,
}

impl UiComponentsStatProps {
    /// The fields without a default. The others have theirs.
    pub fn new(label: String, value: UiValueRef) -> Self {
        Self {
            label,
            value,
            of: None,
            noun: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiComponentsStatusCountsProps {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub data: String,
}

impl UiComponentsStatusCountsProps {
    /// The fields without a default. The others have theirs.
    pub fn new(data: String) -> Self {
        Self { label: None, data }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiComponentsBarListProps {
    pub data: String,
    pub label: UiFieldRef,
    pub value: UiComponentsBarListPropsValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub noun: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub empty: Option<String>,
}

impl UiComponentsBarListProps {
    /// The fields without a default. The others have theirs.
    pub fn new(data: String, label: UiFieldRef, value: UiComponentsBarListPropsValue) -> Self {
        Self {
            data,
            label,
            value,
            noun: None,
            empty: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiComponentsTableProps {
    pub data: String,
    pub columns: Vec<UiLabelledField>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub empty: Option<String>,
}

impl UiComponentsTableProps {
    /// The fields without a default. The others have theirs.
    pub fn new(data: String, columns: Vec<UiLabelledField>) -> Self {
        Self {
            data,
            columns,
            empty: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiComponentsListProps {
    pub data: String,
    pub primary: UiFieldRef,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<UiFieldRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta: Option<UiFieldRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub empty: Option<String>,
}

impl UiComponentsListProps {
    /// The fields without a default. The others have theirs.
    pub fn new(data: String, primary: UiFieldRef) -> Self {
        Self {
            data,
            primary,
            status: None,
            meta: None,
            empty: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiComponentsKeyValueProps {
    pub data: String,
    pub pairs: Vec<UiLabelledField>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiComponentsTimelineProps {
    pub data: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub noun: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub empty: Option<String>,
}

impl UiComponentsTimelineProps {
    /// The fields without a default. The others have theirs.
    pub fn new(data: String) -> Self {
        Self {
            data,
            label: None,
            noun: None,
            empty: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiComponentsWorkflowGraphProps {
    pub nodes: String,
    pub edges: String,
    /// A `run.steps` binding: each node is drawn with the status of its latest step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub empty: Option<String>,
}

impl UiComponentsWorkflowGraphProps {
    /// The fields without a default. The others have theirs.
    pub fn new(nodes: String, edges: String) -> Self {
        Self {
            nodes,
            edges,
            steps: None,
            label: None,
            empty: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiComponentsDependencyGraphProps {
    pub items: String,
    pub edges: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub empty: Option<String>,
}

impl UiComponentsDependencyGraphProps {
    /// The fields without a default. The others have theirs.
    pub fn new(items: String, edges: String) -> Self {
        Self {
            items,
            edges,
            label: None,
            empty: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiComponentsBarListPropsValue {
    pub field: String,
}

/// `UiFieldTypeSchema`
pub static UI_FIELD_TYPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1320);
/// `UiPresentationSchema`
pub static UI_PRESENTATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 1321);
/// `UiIdKindSchema`
pub static UI_ID_KIND_SCHEMA: Schema = Schema::at(&super::GRAPH, 1322);
/// `UiDataShapeSchema`
pub static UI_DATA_SHAPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1323);
/// `bucketCount`
pub static BUCKET_COUNT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1324);
/// `UiTimeBucketSchema`
pub static UI_TIME_BUCKET_SCHEMA: Schema = Schema::at(&super::GRAPH, 1325);
/// `UiWorkflowNodeHeadSchema`
pub static UI_WORKFLOW_NODE_HEAD_SCHEMA: Schema = Schema::at(&super::GRAPH, 1326);
/// `UiValueRefSchema`
pub static UI_VALUE_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 1358);
/// `UiFieldRefSchema`
pub static UI_FIELD_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 1360);
/// `UiLabelledFieldSchema`
pub static UI_LABELLED_FIELD_SCHEMA: Schema = Schema::at(&super::GRAPH, 1362);
/// `label`
pub static LABEL_SCHEMA: Schema = Schema::at(&super::GRAPH, 1363);
/// `noun`
pub static NOUN_SCHEMA: Schema = Schema::at(&super::GRAPH, 1364);
/// `empty`
pub static EMPTY_SCHEMA: Schema = Schema::at(&super::GRAPH, 1365);
/// `UI_DATA_SOURCES`
pub static UI_DATA_SOURCES: SchemaTable = SchemaTable::new(&[
    ("runs.list/params", &super::GRAPH, 1333),
    ("runs.countByStatus/params", &super::GRAPH, 1334),
    ("runs.countByWorkflow/params", &super::GRAPH, 1335),
    ("run.steps/params", &super::GRAPH, 1336),
    ("inputs.list/params", &super::GRAPH, 1339),
    ("agents.list/params", &super::GRAPH, 1340),
    ("agents.sessionSlots/params", &super::GRAPH, 1341),
    ("claims.list/params", &super::GRAPH, 1342),
    ("plans.list/params", &super::GRAPH, 1343),
    ("plan.items/params", &super::GRAPH, 1348),
    ("plan.schedule/params", &super::GRAPH, 1349),
    ("workflows.list/params", &super::GRAPH, 1350),
    ("runs.countByTime/params", &super::GRAPH, 1352),
    ("plan.dependencies/params", &super::GRAPH, 1355),
    ("workflow.nodes/params", &super::GRAPH, 1356),
    ("workflow.edges/params", &super::GRAPH, 1357),
]);
/// `UI_COMPONENTS`
pub static UI_COMPONENTS: SchemaTable = SchemaTable::new(&[
    ("stack/props", &super::GRAPH, 1366),
    ("grid/props", &super::GRAPH, 1368),
    ("section/props", &super::GRAPH, 1369),
    ("note/props", &super::GRAPH, 1371),
    ("stat/props", &super::GRAPH, 1374),
    ("status-counts/props", &super::GRAPH, 1376),
    ("bar-list/props", &super::GRAPH, 1379),
    ("table/props", &super::GRAPH, 1381),
    ("list/props", &super::GRAPH, 1383),
    ("key-value/props", &super::GRAPH, 1385),
    ("timeline/props", &super::GRAPH, 1386),
    ("workflow-graph/props", &super::GRAPH, 1388),
    ("dependency-graph/props", &super::GRAPH, 1389),
]);
orrery_schema::parsed!(UiTimeBucket, UI_TIME_BUCKET_SCHEMA);
orrery_schema::parsed!(UiWorkflowNodeHead, UI_WORKFLOW_NODE_HEAD_SCHEMA);
orrery_schema::parsed!(UiValueRef, UI_VALUE_REF_SCHEMA);
orrery_schema::parsed!(UiFieldRef, UI_FIELD_REF_SCHEMA);
orrery_schema::parsed!(UiLabelledField, UI_LABELLED_FIELD_SCHEMA);
