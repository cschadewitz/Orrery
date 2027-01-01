//! Agent-designed UI: the two closed catalogs of view spec v1, from
//! packages/protocol/src/agent-ui-catalog.ts (#1965, ADR 0016). Spec minor 1.1 (#1976) added four
//! sources and three kinds, each marked `since: 1`: a spec uses one only when it says `spec.minor` 1
//! or later.
//!
//! A view is a tree of components bound by name to data. Both come from here and from nowhere else:
//!
//! - [`UI_COMPONENTS`]: the component kinds. Each has strict props, says whether it takes children and
//!   which data shape it draws.
//! - [`UI_DATA_SOURCES`]: the typed, read-only data sources. Each names the daemon method it reads and
//!   the permission that method needs, its strict params of enumerated values, typed ids and fixed
//!   windows, the shapes it answers with a type for every field, and the notifications that make an
//!   answer stale. Each has exactly one resolver in the daemon.
//!
//! What is deliberately absent: inputs, forms, buttons, links, images, icons, HTML or markdown,
//! dialogs, menus, tabs, a free colour or tone, a styled heading, a chart with chosen axes; and any
//! source over event text, agent output, artifact bodies, configuration, secrets, memory or host
//! telemetry. No field is one the runtime does not have (no percentage, ETA or cost).

use serde_json::{Map, Value, json};

pub use crate::generated::agent_ui_catalog::*;
use crate::generated::agent_ui_limits::{UI_LIMITS, UI_TIME_FIELDS, UI_TIME_WINDOWS, UI_WINDOWS};
use crate::{
    AGENT_CHANGED, AGENTS_LIST_METHOD, CLAIMS_LIST_METHOD, DEPENDENCIES_LIST_METHOD, DISPLAY_STATUSES, INPUT_ANSWERED,
    INPUT_INVALIDATED, INPUT_OPENED, INPUTS_LIST_METHOD, ITEM_CLASSIFICATIONS, ITEMS_LIST_METHOD, PLAN_CHANGED,
    PLANS_LIST_METHOD, RUN_CHANGED, RUNS_GET_METHOD, RUNS_LIST_METHOD, SCHEDULE_GET_METHOD, STEP_CHANGED,
    WORKFLOWS_CHANGED, WORKFLOWS_GET_METHOD, WORKFLOWS_LIST_METHOD,
};

/// What each spec minor added, oldest first. A reader knows the entries up to its own minor.
pub const UI_SPEC_MINORS: &[UiSpecMinor] = &[
    UiSpecMinor {
        minor: 0,
        added: "The ten component kinds and twelve data sources of v1.",
    },
    UiSpecMinor {
        minor: 1,
        added: "Sources runs.countByTime, plan.dependencies, workflow.nodes and workflow.edges; kinds timeline, workflow-graph and dependency-graph.",
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiSpecMinor {
    pub minor: i64,
    pub added: &'static str,
}

impl UiFieldType {
    /// The presentations the field type allows, `UI_PRESENTATIONS_FOR`; the first is what a node gets
    /// when it names none. One each in v1, on purpose: a status is only ever a status chip, an id only
    /// ever an object link. The validator refuses any other pairing (`presentation-not-allowed`).
    pub const fn presentations(self) -> &'static [UiPresentation] {
        match self {
            Self::Id => &[UiPresentation::Object],
            Self::Status => &[UiPresentation::Status],
            Self::Health => &[UiPresentation::Health],
            Self::Schedule => &[UiPresentation::Schedule],
            Self::Time => &[UiPresentation::Time],
            Self::Duration => &[UiPresentation::Duration],
            Self::Count => &[UiPresentation::Count],
            Self::Machine => &[UiPresentation::Machine],
            Self::Text => &[UiPresentation::Text],
        }
    }
}

// ---------------------------------------------------------------- closed schemas

/// The form of one prop or param: the few that the catalog uses.
#[derive(Clone, Copy, Debug)]
pub enum UiPropSchema {
    /// `uiText`: one line unless `multiline`, NFC, trimmed, visible characters only.
    Text {
        max: i64,
        multiline: bool,
    },
    /// The id of a node or a binding, `UiIdSchema`.
    Id,
    /// `UiFieldNameSchema`
    FieldName,
    /// An id a binding's params name, `UiRefIdSchema`: a run, a plan (or its key), a workflow, a
    /// request, a work item.
    RefId,
    Boolean,
    Integer {
        min: i64,
        max: i64,
    },
    OneOf(&'static [&'static str]),
    /// A filter over enumerated values: at least one, no repeats.
    OneOrMore(&'static [&'static str]),
    Array {
        items: &'static UiPropSchema,
        min: i64,
        max: i64,
    },
    /// Strict: a key that is not here is refused.
    Object(&'static [UiProp]),
}

#[derive(Clone, Copy, Debug)]
pub struct UiProp {
    pub name: &'static str,
    pub required: bool,
    pub schema: UiPropSchema,
}

const fn needs(name: &'static str, schema: UiPropSchema) -> UiProp {
    UiProp {
        name,
        required: true,
        schema,
    }
}

const fn may(name: &'static str, schema: UiPropSchema) -> UiProp {
    UiProp {
        name,
        required: false,
        schema,
    }
}

const fn text(max: i64) -> UiPropSchema {
    UiPropSchema::Text { max, multiline: false }
}

pub(crate) const UI_ID_PATTERN: &str = "^[A-Za-z][A-Za-z0-9_-]{0,63}$";
pub(crate) const UI_FIELD_NAME_PATTERN: &str = r"^\$?[A-Za-z][A-Za-z0-9]{0,63}$";
pub(crate) const UI_REF_ID_PATTERN: &str = "^[A-Za-z0-9][A-Za-z0-9._:-]{0,199}$";

/// The JSON Schema of an object of `props`, as `z.toJSONSchema` writes it. Refinements (the text
/// rules) have no JSON Schema form; the validator enforces them.
pub fn ui_props_json_schema(props: &[UiProp]) -> Map<String, Value> {
    let mut schema = Map::new();
    schema.insert("type".into(), json!("object"));
    let properties = props
        .iter()
        .map(|prop| (prop.name.to_owned(), prop.schema.json_schema()));
    schema.insert("properties".into(), Value::Object(properties.collect()));
    let required: Vec<&str> = props
        .iter()
        .filter(|prop| prop.required)
        .map(|prop| prop.name)
        .collect();
    if !required.is_empty() {
        schema.insert("required".into(), json!(required));
    }
    schema.insert("additionalProperties".into(), json!(false));
    schema
}

impl UiPropSchema {
    fn json_schema(&self) -> Value {
        match self {
            Self::Text { max, .. } => json!({ "type": "string", "minLength": 1, "maxLength": max }),
            Self::Id => json!({ "type": "string", "pattern": UI_ID_PATTERN }),
            Self::FieldName => json!({ "type": "string", "pattern": UI_FIELD_NAME_PATTERN }),
            Self::RefId => json!({ "type": "string", "pattern": UI_REF_ID_PATTERN }),
            Self::Boolean => json!({ "type": "boolean" }),
            Self::Integer { min, max } => json!({ "type": "integer", "minimum": min, "maximum": max }),
            Self::OneOf(values) => json!({ "type": "string", "enum": values }),
            Self::OneOrMore(values) => array_schema(1, UI_LIMITS.filter_values, Self::OneOf(values).json_schema()),
            Self::Array { items, min, max } => array_schema(*min, *max, items.json_schema()),
            Self::Object(props) => Value::Object(ui_props_json_schema(props)),
        }
    }
}

fn array_schema(min: i64, max: i64, items: Value) -> Value {
    json!({ "minItems": min, "maxItems": max, "type": "array", "items": items })
}

// ---------------------------------------------------------------- data sources

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiDerive {
    /// The value is how many entries the array at `from` holds.
    Length,
    /// The rows in the group.
    Count,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiFieldDefinition {
    pub name: &'static str,
    pub r#type: UiFieldType,
    /// For an `id`: what it names.
    pub id_kind: Option<UiIdKind>,
    /// One line for whoever designs a view.
    pub description: &'static str,
    /// Where the resolver reads the value on the read model the shape projects: a dotted path
    /// (`risk.level`). Absent for a group's count, which is counted.
    pub from: Option<&'static str>,
    /// For an `id`: the path of the object's display name on the same row.
    pub name_from: Option<&'static str>,
    pub derive: Option<UiDerive>,
}

/// What a data source answers in one shape: some fields of each row (or of the single record) of a
/// read model.
#[derive(Clone, Copy, Debug)]
pub struct UiShapeDefinition {
    /// The allowlist: a value not named here never leaves the daemon through a view.
    pub fields: &'static [UiFieldDefinition],
    /// `rows` and `groups`: the most items one binding answers.
    pub max: Option<i64>,
    /// `rows`: what a binding with no `limit` answers.
    pub default: Option<i64>,
    /// `rows`, when every row belongs to one object the binding names (a run's steps, a workflow's
    /// nodes). It is not a field: no spec can name it.
    pub subject: Option<UiShapeSubject>,
    /// `groups`: the field a group is keyed by.
    pub key: Option<&'static str>,
    /// `groups` made from one record instead of from rows: the model paths whose array lengths are the
    /// counts, in group order. Each is also a value of the key field.
    pub key_paths: Option<&'static [&'static str]>,
}

impl UiShapeDefinition {
    pub fn field(&self, name: &str) -> Option<&'static UiFieldDefinition> {
        self.fields.iter().find(|field| field.name == name)
    }
}

/// What kind of object the rows belong to, and the dotted path of its id on the method's own result. The
/// answer carries it once as `rows.subject` (protocol 2.188), so a renderer can link a row whose own id
/// means something only inside that object.
#[derive(Clone, Copy, Debug)]
pub struct UiShapeSubject {
    pub id_kind: UiIdKind,
    pub from: &'static str,
    /// The path of the workflow a run ran, which `subject` carries beside the run.
    pub workflow_from: Option<&'static str>,
}

#[derive(Clone, Copy, Debug)]
pub struct UiDataSourceDefinition {
    pub id: &'static str,
    /// The spec minor the source arrived in.
    pub since: i64,
    /// One line for whoever designs a view.
    pub summary: &'static str,
    /// The daemon method the resolver calls, through the guarded table, as the viewer.
    pub method: &'static str,
    /// The permission that method needs (a daemon test holds the two equal).
    pub permission: &'static str,
    /// Strict: enumerated values, typed ids, booleans and fixed windows only. Read a binding's with
    /// [`crate::ui_params_fit`].
    pub params: &'static [UiProp],
    /// Rows, record and groups, those it has.
    pub shapes: &'static [(UiDataShape, UiShapeDefinition)],
    /// Notifications after which a client asks again.
    pub refresh_on: &'static [&'static str],
}

impl UiDataSourceDefinition {
    pub fn shape(&self, shape: UiDataShape) -> Option<&'static UiShapeDefinition> {
        self.shapes.iter().find(|(name, _)| *name == shape).map(|(_, of)| of)
    }
}

const fn field(
    name: &'static str,
    r#type: UiFieldType,
    description: &'static str,
    from: &'static str,
) -> UiFieldDefinition {
    UiFieldDefinition {
        name,
        r#type,
        id_kind: None,
        description,
        from: Some(from),
        name_from: None,
        derive: None,
    }
}

const fn length(name: &'static str, description: &'static str, from: &'static str) -> UiFieldDefinition {
    UiFieldDefinition {
        derive: Some(UiDerive::Length),
        ..field(name, UiFieldType::Count, description, from)
    }
}

const fn id_field(
    name: &'static str,
    kind: UiIdKind,
    description: &'static str,
    from: &'static str,
    name_from: Option<&'static str>,
) -> UiFieldDefinition {
    UiFieldDefinition {
        id_kind: Some(kind),
        name_from,
        ..field(name, UiFieldType::Id, description, from)
    }
}

const GROUP_COUNT: UiFieldDefinition = UiFieldDefinition {
    name: "count",
    r#type: UiFieldType::Count,
    id_kind: None,
    description: "How many rows are in the group.",
    from: None,
    name_from: None,
    derive: Some(UiDerive::Count),
};

const fn rows(default: i64, max: i64, fields: &'static [UiFieldDefinition]) -> (UiDataShape, UiShapeDefinition) {
    let shape = UiShapeDefinition {
        fields,
        max: Some(max),
        default: Some(default),
        subject: None,
        key: None,
        key_paths: None,
    };
    (UiDataShape::Rows, shape)
}

/// The same rows, each of one object.
const fn rows_of(
    subject: UiShapeSubject,
    default: i64,
    max: i64,
    fields: &'static [UiFieldDefinition],
) -> (UiDataShape, UiShapeDefinition) {
    let (name, mut shape) = rows(default, max, fields);
    shape.subject = Some(subject);
    (name, shape)
}

const fn record(fields: &'static [UiFieldDefinition]) -> (UiDataShape, UiShapeDefinition) {
    let shape = UiShapeDefinition {
        fields,
        max: None,
        default: None,
        subject: None,
        key: None,
        key_paths: None,
    };
    (UiDataShape::Record, shape)
}

const fn groups(
    key: &'static str,
    key_paths: Option<&'static [&'static str]>,
    max: i64,
    fields: &'static [UiFieldDefinition],
) -> (UiDataShape, UiShapeDefinition) {
    let shape = UiShapeDefinition {
        fields,
        max: Some(max),
        default: None,
        subject: None,
        key: Some(key),
        key_paths,
    };
    (UiDataShape::Groups, shape)
}

const INPUT_KINDS: &[&str] = &["decision", "permission", "question"];
const RUN_OUTCOMES: &[&str] = &["success", "failure", "cancelled"];
const WORK_ITEM_STATUSES: &[&str] = &[
    "pending",
    "ready",
    "in-progress",
    "blocked",
    "done",
    "failed",
    "cancelled",
];
const DEPENDENCY_STATUSES: &[&str] = &["open", "satisfied", "failed", "waived"];

// The run filters `runs.list` and the two run counts share.
/// Finished runs with one of these outcomes.
const OUTCOME: UiProp = may("outcome", UiPropSchema::OneOrMore(RUN_OUTCOMES));
const WORKFLOW_ID: UiProp = may("workflowId", UiPropSchema::RefId);
/// Only runs with no parent.
const ROOTS: UiProp = may("roots", UiPropSchema::Boolean);
const PARENT_RUN_ID: UiProp = may("parentRunId", UiPropSchema::RefId);
const REQUEST_ID: UiProp = may("requestId", UiPropSchema::RefId);
const WORK_ITEM_ID: UiProp = may("workItemId", UiPropSchema::RefId);
/// Only runs created within this window before the query.
const CREATED_WITHIN: UiProp = may("createdWithin", UiPropSchema::OneOf(UI_WINDOWS));

const RUN_FILTERS: &[UiProp] = &[
    OUTCOME,
    WORKFLOW_ID,
    ROOTS,
    PARENT_RUN_ID,
    REQUEST_ID,
    WORK_ITEM_ID,
    CREATED_WITHIN,
];
const RUN_FILTERS_WITH_STATUS: &[UiProp] = &[
    may("status", UiPropSchema::OneOrMore(DISPLAY_STATUSES)),
    OUTCOME,
    WORKFLOW_ID,
    ROOTS,
    PARENT_RUN_ID,
    REQUEST_ID,
    WORK_ITEM_ID,
    CREATED_WITHIN,
];

const RUN_REFRESH: &[&str] = &[RUN_CHANGED];

use UiFieldType::{Count, Duration, Health, Machine, Schedule, Status, Text, Time};

/// The data-source catalog. A binding names one of these ids; nothing else can be queried. Aggregates
/// (`runs.countByStatus`, `runs.countByWorkflow`, `$count`) count the rows the caller can see, never a
/// store-wide total.
pub static UI_DATA_SOURCES: &[UiDataSourceDefinition] = &[
    UiDataSourceDefinition {
        id: "runs.list",
        since: 0,
        summary: "Runs, newest first.",
        method: RUNS_LIST_METHOD,
        permission: "runs.read",
        params: RUN_FILTERS_WITH_STATUS,
        // Projects `RunSummaryView`.
        shapes: &[rows(
            UI_LIMITS.rows_default,
            UI_LIMITS.rows,
            &[
                id_field("run", UiIdKind::Run, "The run, by name.", "id", Some("name")),
                field("status", Status, "The run's status.", "status"),
                field(
                    "outcome",
                    Machine,
                    "How a finished run ended: success, failure or cancelled.",
                    "outcome",
                ),
                field("workflowId", Machine, "The workflow the run runs.", "workflowId"),
                field(
                    "workflowVersion",
                    Machine,
                    "The version of that workflow.",
                    "workflowVersion",
                ),
                field("waitingOn", Machine, "What a parked run is parked on.", "waitingOn"),
                field(
                    "waitingSince",
                    Time,
                    "When the run entered the wait it is in.",
                    "waitingSince",
                ),
                field("createdAt", Time, "When the run was created.", "createdAt"),
                field("startedAt", Time, "When the run started.", "startedAt"),
                field("finishedAt", Time, "When the run finished.", "finishedAt"),
                field(
                    "durationMs",
                    Duration,
                    "Start to finish, or start to now while it runs.",
                    "durationMs",
                ),
                field(
                    "agentId",
                    Machine,
                    "The agent of the run's most recent session.",
                    "agentId",
                ),
                id_field(
                    "workItem",
                    UiIdKind::WorkItem,
                    "The work item the run is about.",
                    "workItem.id",
                    Some("workItem.title"),
                ),
                field("errorCode", Machine, "The error code of a failed run.", "error.code"),
            ],
        )],
        refresh_on: RUN_REFRESH,
    },
    UiDataSourceDefinition {
        id: "runs.countByStatus",
        since: 0,
        summary: "How many runs are in each status.",
        method: RUNS_LIST_METHOD,
        permission: "runs.read",
        params: RUN_FILTERS,
        // Projects `RunSummaryView`.
        shapes: &[groups(
            "status",
            None,
            DISPLAY_STATUSES.len() as i64,
            &[
                field("status", Status, "The status the group counts.", "status"),
                GROUP_COUNT,
            ],
        )],
        refresh_on: RUN_REFRESH,
    },
    UiDataSourceDefinition {
        id: "runs.countByWorkflow",
        since: 0,
        summary: "How many runs each workflow has, largest first; the top twenty.",
        method: RUNS_LIST_METHOD,
        permission: "runs.read",
        params: RUN_FILTERS_WITH_STATUS,
        // Projects `RunSummaryView`.
        shapes: &[groups(
            "workflowId",
            None,
            UI_LIMITS.groups,
            &[
                field("workflowId", Machine, "The workflow the group counts.", "workflowId"),
                GROUP_COUNT,
            ],
        )],
        refresh_on: RUN_REFRESH,
    },
    UiDataSourceDefinition {
        id: "run.steps",
        since: 0,
        summary: "The step attempts of one run, in scheduling order.",
        method: RUNS_GET_METHOD,
        permission: "runs.read",
        params: &[needs("runId", UiPropSchema::RefId)],
        // Projects `StepView`.
        shapes: &[rows_of(
            UiShapeSubject {
                id_kind: UiIdKind::Run,
                from: "run.id",
                workflow_from: Some("run.workflowId"),
            },
            UI_LIMITS.rows_default,
            UI_LIMITS.rows,
            &[
                id_field(
                    "step",
                    UiIdKind::Step,
                    "The step attempt, by its node.",
                    "id",
                    Some("nodeId"),
                ),
                field("nodeId", Machine, "The workflow node the step ran.", "nodeId"),
                field("status", Status, "The step's status.", "status"),
                field("attempt", Count, "Which attempt at the node this is.", "attempt"),
                field("startedAt", Time, "When the step started.", "startedAt"),
                field(
                    "durationMs",
                    Duration,
                    "Start to finish, or start to now while it runs.",
                    "durationMs",
                ),
                field("agentId", Machine, "The agent the step ran on.", "agentId"),
            ],
        )],
        refresh_on: &[STEP_CHANGED],
    },
    UiDataSourceDefinition {
        id: "inputs.list",
        since: 0,
        summary: "Open inputs: what is waiting on a person.",
        method: INPUTS_LIST_METHOD,
        permission: "runs.read",
        params: &[
            may("kind", UiPropSchema::OneOrMore(INPUT_KINDS)),
            may("runId", UiPropSchema::RefId),
        ],
        // Projects `OpenInputView`.
        shapes: &[rows(
            UI_LIMITS.rows_default,
            UI_LIMITS.rows,
            &[
                id_field("gate", UiIdKind::Gate, "The open input.", "id", None),
                field("kind", Machine, "decision, permission or question.", "kind"),
                id_field(
                    "run",
                    UiIdKind::Run,
                    "The run that is waiting.",
                    "runId",
                    Some("runName"),
                ),
                field(
                    "question",
                    Text,
                    "What is being asked, cut to 200 characters.",
                    "question",
                ),
                field("openedAt", Time, "When the input opened.", "requestedAt"),
            ],
        )],
        refresh_on: &[INPUT_OPENED, INPUT_ANSWERED, INPUT_INVALIDATED],
    },
    UiDataSourceDefinition {
        id: "agents.list",
        since: 0,
        summary: "The configured agents and their health.",
        method: AGENTS_LIST_METHOD,
        permission: "agents.read",
        params: &[],
        // Projects `AgentView`.
        shapes: &[rows(
            UI_LIMITS.rows_default,
            UI_LIMITS.rows,
            &[
                id_field("agent", UiIdKind::Agent, "The agent, by name.", "id", Some("name")),
                field("kind", Machine, "Which coding agent it is.", "kind"),
                field("host", Machine, "The host it runs on.", "hostId"),
                field("health", Health, "Its handshake health.", "state"),
                field(
                    "defaultModel",
                    Machine,
                    "The model it runs when a step names none.",
                    "defaultModel",
                ),
            ],
        )],
        refresh_on: &[AGENT_CHANGED],
    },
    UiDataSourceDefinition {
        id: "agents.sessionSlots",
        since: 0,
        summary: "Agent sessions open and queued, and the cap when one is set.",
        method: AGENTS_LIST_METHOD,
        permission: "agents.read",
        params: &[],
        // Projects `SessionSlotsView`.
        shapes: &[record(&[
            field("inUse", Count, "Agent sessions open now.", "inUse.total"),
            field("queued", Count, "Steps queued for a session.", "queued"),
            field(
                "max",
                Count,
                "The daemon-wide session cap, when one is configured.",
                "limits.maxAgentSessions",
            ),
        ])],
        refresh_on: &[AGENT_CHANGED],
    },
    UiDataSourceDefinition {
        id: "claims.list",
        since: 0,
        summary: "Work items claimed by a run.",
        method: CLAIMS_LIST_METHOD,
        permission: "runs.read",
        params: &[may("runId", UiPropSchema::RefId)],
        // Projects `ClaimView`.
        shapes: &[rows(
            UI_LIMITS.rows_default,
            UI_LIMITS.rows,
            &[
                id_field(
                    "workItem",
                    UiIdKind::WorkItem,
                    "The claimed work item.",
                    "workItemId",
                    Some("workItem.title"),
                ),
                id_field(
                    "run",
                    UiIdKind::Run,
                    "The run holding the claim.",
                    "owner.runId",
                    Some("owner.name"),
                ),
                field("claimedAt", Time, "When it was claimed.", "claimedAt"),
            ],
        )],
        refresh_on: RUN_REFRESH,
    },
    UiDataSourceDefinition {
        id: "plans.list",
        since: 0,
        summary: "The plans in this workspace.",
        method: PLANS_LIST_METHOD,
        permission: "plan.read",
        params: &[],
        // Projects `PlanView`.
        shapes: &[rows(
            UI_LIMITS.rows_default,
            UI_LIMITS.rows,
            &[
                id_field("plan", UiIdKind::Plan, "The plan, by title.", "id", Some("title")),
                field("key", Machine, "The plan's key.", "key"),
            ],
        )],
        refresh_on: &[PLAN_CHANGED],
    },
    UiDataSourceDefinition {
        id: "plan.items",
        since: 0,
        summary: "The work items of one plan.",
        method: ITEMS_LIST_METHOD,
        permission: "plan.read",
        params: &[
            needs("planId", UiPropSchema::RefId),
            may("status", UiPropSchema::OneOrMore(WORK_ITEM_STATUSES)),
            may("classification", UiPropSchema::OneOrMore(ITEM_CLASSIFICATIONS)),
            REQUEST_ID,
        ],
        // Projects `PlanItemView`.
        shapes: &[rows(
            UI_LIMITS.rows_default,
            UI_LIMITS.rows,
            &[
                id_field(
                    "item",
                    UiIdKind::WorkItem,
                    "The work item, by title.",
                    "id",
                    Some("title"),
                ),
                field("slug", Machine, "The item's key within its request.", "slug"),
                field("status", Machine, "The item's own status (not a run status).", "status"),
                field(
                    "classification",
                    Schedule,
                    "Where the scheduler puts the item.",
                    "classification",
                ),
                field(
                    "priorityBand",
                    Machine,
                    "critical, high, normal or low.",
                    "priorityBand",
                ),
                field("riskLevel", Machine, "The item's risk exposure level.", "risk.level"),
                id_field(
                    "claimRun",
                    UiIdKind::Run,
                    "The run holding a claim on the item.",
                    "claim.runId",
                    None,
                ),
                field("updatedAt", Time, "When the item last changed.", "updatedAt"),
            ],
        )],
        refresh_on: &[PLAN_CHANGED],
    },
    UiDataSourceDefinition {
        id: "plan.schedule",
        since: 0,
        summary: "One plan's schedule: how many items are in each class, open risks and open decisions.",
        method: SCHEDULE_GET_METHOD,
        permission: "plan.read",
        params: &[needs("planId", UiPropSchema::RefId)],
        // Both project `ScheduleView`.
        shapes: &[
            record(&[
                length("ready", "Items ready to run.", "ready"),
                length("running", "Items running.", "running"),
                length("waiting", "Items waiting on dependencies.", "waiting"),
                length("held", "Items held for risk.", "held"),
                length("unschedulable", "Items that cannot be scheduled.", "unschedulable"),
                length("done", "Items done.", "done"),
                length("failed", "Items failed.", "failed"),
                field("openRisks", Count, "Open risks.", "risk.open"),
                field(
                    "highestRiskLevel",
                    Machine,
                    "The highest level among open risks.",
                    "risk.highestLevel",
                ),
                length("openDecisions", "Decisions not made yet.", "openDecisions"),
            ]),
            groups(
                "classification",
                Some(ITEM_CLASSIFICATIONS),
                ITEM_CLASSIFICATIONS.len() as i64,
                &[
                    UiFieldDefinition {
                        name: "classification",
                        r#type: Schedule,
                        id_kind: None,
                        description: "The schedule class the group counts.",
                        from: None,
                        name_from: None,
                        derive: None,
                    },
                    GROUP_COUNT,
                ],
            ),
        ],
        refresh_on: &[PLAN_CHANGED],
    },
    UiDataSourceDefinition {
        id: "workflows.list",
        since: 0,
        summary: "The registered workflows.",
        method: WORKFLOWS_LIST_METHOD,
        permission: "workflows.read",
        params: &[],
        // Projects `WorkflowSummaryView`.
        shapes: &[rows(
            UI_LIMITS.rows_default,
            UI_LIMITS.rows,
            &[
                id_field(
                    "workflow",
                    UiIdKind::Workflow,
                    "The workflow, by name.",
                    "id",
                    Some("name"),
                ),
                field("version", Machine, "The version on disk.", "version"),
                field("nodeCount", Count, "Nodes in its top-level graph.", "nodeCount"),
                field("edgeCount", Count, "Edges in its top-level graph.", "edgeCount"),
            ],
        )],
        refresh_on: &[WORKFLOWS_CHANGED],
    },
    // ---- spec 1.1 (#1976)
    UiDataSourceDefinition {
        id: "runs.countByTime",
        since: 1,
        summary: "Runs per hour over a day, or per day over a week or thirty days, counted by the status each run has now.",
        method: RUNS_LIST_METHOD,
        permission: "runs.read",
        params: &[
            // The window counted, ending at the end of the daemon's current clock hour.
            needs("window", UiPropSchema::OneOf(UI_TIME_WINDOWS)),
            // Which instant puts a run in a bucket: when it was created (the default) or when it finished.
            may("by", UiPropSchema::OneOf(UI_TIME_FIELDS)),
            OUTCOME,
            WORKFLOW_ID,
            ROOTS,
            PARENT_RUN_ID,
            REQUEST_ID,
            WORK_ITEM_ID,
        ],
        // Projects `UiTimeBucket`. Every bucket of the window is one row: a binding takes no smaller
        // `limit` to mean "the first few".
        shapes: &[rows(
            UI_LIMITS.time_buckets,
            UI_LIMITS.time_buckets,
            &[
                field("start", Time, "When the bucket starts.", "start"),
                field(
                    "end",
                    Time,
                    "When the bucket ends; later than the answer's asOf for the bucket in progress.",
                    "end",
                ),
                field("total", Count, "Runs in the bucket.", "total"),
                field("running", Count, "Runs in the bucket that are running now.", "running"),
                field("waiting", Count, "Runs in the bucket that are waiting now.", "waiting"),
                field(
                    "succeeded",
                    Count,
                    "Runs in the bucket that are succeeded now.",
                    "succeeded",
                ),
                field("failed", Count, "Runs in the bucket that are failed now.", "failed"),
                field(
                    "cancelled",
                    Count,
                    "Runs in the bucket that are cancelled now.",
                    "cancelled",
                ),
                field("blocked", Count, "Runs in the bucket that are blocked now.", "blocked"),
                field("held", Count, "Runs in the bucket that are held now.", "held"),
                field("stale", Count, "Runs in the bucket that are stale now.", "stale"),
            ],
        )],
        refresh_on: RUN_REFRESH,
    },
    UiDataSourceDefinition {
        id: "plan.dependencies",
        since: 1,
        summary: "The dependencies of one plan: the edges its dependency graph draws, oldest first.",
        method: DEPENDENCIES_LIST_METHOD,
        permission: "plan.read",
        params: &[
            needs("planId", UiPropSchema::RefId),
            may("status", UiPropSchema::OneOrMore(DEPENDENCY_STATUSES)),
        ],
        // Projects `DependencyView`.
        shapes: &[rows(
            UI_LIMITS.rows,
            UI_LIMITS.rows,
            &[
                id_field(
                    "from",
                    UiIdKind::WorkItem,
                    "The dependent work item.",
                    "from",
                    Some("fromSlug"),
                ),
                id_field(
                    "to",
                    UiIdKind::WorkItem,
                    "The work item it depends on, when the target is one.",
                    "target.workItemId",
                    Some("target.slug"),
                ),
                field(
                    "targetKind",
                    Machine,
                    "What it depends on: work-item, decision or external.",
                    "target.kind",
                ),
                field("type", Machine, "blocks, soft or informs.", "type"),
                field(
                    "requiredBy",
                    Machine,
                    "The dependent's phase by which it must hold; start means before dispatch.",
                    "requiredBy",
                ),
                field(
                    "status",
                    Machine,
                    "The stored status: open, satisfied, failed or waived.",
                    "status",
                ),
                field(
                    "state",
                    Machine,
                    "The scheduler's live evaluation: satisfied, waiting, failed or waived.",
                    "evaluation.state",
                ),
                field("updatedAt", Time, "When the dependency last changed.", "updatedAt"),
            ],
        )],
        refresh_on: &[PLAN_CHANGED],
    },
    UiDataSourceDefinition {
        id: "workflow.nodes",
        since: 1,
        summary: "The nodes of one workflow's top-level graph, as written on disk.",
        method: WORKFLOWS_GET_METHOD,
        permission: "workflows.read",
        params: &[needs("workflowId", UiPropSchema::RefId)],
        // Projects `UiWorkflowNodeHead`.
        shapes: &[rows_of(
            UiShapeSubject {
                id_kind: UiIdKind::Workflow,
                from: "workflow.id",
                workflow_from: None,
            },
            UI_LIMITS.rows,
            UI_LIMITS.rows,
            &[
                field("node", Machine, "The node's id within its workflow.", "id"),
                field(
                    "type",
                    Machine,
                    "The node's type: start, end, agent, decision, gate and so on.",
                    "type",
                ),
                field("name", Text, "The author's name for the node, when it has one.", "name"),
            ],
        )],
        refresh_on: &[WORKFLOWS_CHANGED],
    },
    UiDataSourceDefinition {
        id: "workflow.edges",
        since: 1,
        summary: "The edges of one workflow's top-level graph, by node id.",
        method: WORKFLOWS_GET_METHOD,
        permission: "workflows.read",
        params: &[needs("workflowId", UiPropSchema::RefId)],
        // Projects `WorkflowEdgeView`.
        shapes: &[rows(
            UI_LIMITS.rows,
            UI_LIMITS.rows,
            &[
                field("from", Machine, "The node the edge leaves.", "from"),
                field("to", Machine, "The node the edge enters.", "to"),
            ],
        )],
        refresh_on: &[WORKFLOWS_CHANGED],
    },
];

/// A source's definition, or `None` for an id this build does not know.
pub fn ui_data_source(id: &str) -> Option<&'static UiDataSourceDefinition> {
    UI_DATA_SOURCES.iter().find(|source| source.id == id)
}

// ---------------------------------------------------------------- components

#[derive(Clone, Copy, Debug)]
pub struct UiComponentDefinition {
    pub kind: &'static str,
    /// The spec minor the kind arrived in.
    pub since: i64,
    /// One line for whoever designs a view.
    pub summary: &'static str,
    /// Whether the kind holds child components. A kind that does needs at least one.
    pub children: bool,
    /// The data shapes the kind draws; absent for layout and prose.
    pub data: Option<&'static [UiDataShape]>,
    /// The kind's own props, strict: everything a node of this kind holds beside `id`, `kind` and
    /// `children`.
    pub props: &'static [UiProp],
}

/// A value of one binding: `{ "data": "slots", "field": "inUse" }`.
const VALUE_REF: UiPropSchema =
    UiPropSchema::Object(&[needs("data", UiPropSchema::Id), needs("field", UiPropSchema::FieldName)]);
const AS: UiProp = may("as", UiPropSchema::OneOf(UI_PRESENTATIONS));
/// A field of the binding the component is bound to, and how to present it.
const FIELD_REF: UiPropSchema = UiPropSchema::Object(&[needs("field", UiPropSchema::FieldName), AS]);
/// A labelled field: a table column, a key-value pair.
const LABELLED_FIELD: UiPropSchema = UiPropSchema::Object(&[
    needs("field", UiPropSchema::FieldName),
    needs("label", text(UI_LIMITS.label_chars)),
    AS,
]);
const DATA: UiProp = needs("data", UiPropSchema::Id);
const LABEL: UiProp = may("label", text(UI_LIMITS.label_chars));
const NOUN: UiProp = may("noun", text(UI_LIMITS.noun_chars));
const EMPTY: UiProp = may("empty", text(UI_LIMITS.empty_chars));

/// The component catalog. A node's `kind` is one of these; its other keys are exactly the kind's
/// props. Nothing here takes a colour, a size, a class, markup, a URL or a handler.
pub static UI_COMPONENTS: &[UiComponentDefinition] = &[
    UiComponentDefinition {
        kind: "stack",
        since: 0,
        summary: "Children top to bottom.",
        children: true,
        data: None,
        props: &[],
    },
    UiComponentDefinition {
        kind: "grid",
        since: 0,
        summary: "Children in one to four columns, which collapse when the view is narrow.",
        children: true,
        data: None,
        props: &[needs(
            "columns",
            UiPropSchema::Integer {
                min: 1,
                max: UI_LIMITS.grid_columns,
            },
        )],
    },
    UiComponentDefinition {
        kind: "section",
        since: 0,
        summary: "A titled region with children.",
        children: true,
        data: None,
        props: &[needs("title", text(UI_LIMITS.label_chars))],
    },
    UiComponentDefinition {
        kind: "note",
        since: 0,
        summary: "Short plain prose from the view's author. Never markup; a URL in it is text.",
        children: false,
        data: None,
        props: &[needs(
            "text",
            UiPropSchema::Text {
                max: UI_LIMITS.note_chars,
                multiline: true,
            },
        )],
    },
    UiComponentDefinition {
        kind: "stat",
        since: 0,
        summary: "One count with its noun, optionally of a second count. A count field, or $count of a rows binding.",
        children: false,
        data: Some(&[UiDataShape::Record, UiDataShape::Rows]),
        props: &[
            needs("label", text(UI_LIMITS.label_chars)),
            needs("value", VALUE_REF),
            may("of", VALUE_REF),
            NOUN,
        ],
    },
    UiComponentDefinition {
        kind: "status-counts",
        since: 0,
        summary: "Runs per status: each status present as glyph, word and count.",
        children: false,
        data: Some(&[UiDataShape::Groups]),
        props: &[LABEL, DATA],
    },
    UiComponentDefinition {
        kind: "bar-list",
        since: 0,
        summary: "Labelled rows with one quiet bar each and the count printed.",
        children: false,
        data: Some(&[UiDataShape::Groups]),
        props: &[
            DATA,
            needs("label", FIELD_REF),
            needs(
                "value",
                UiPropSchema::Object(&[needs("field", UiPropSchema::FieldName)]),
            ),
            NOUN,
            EMPTY,
        ],
    },
    UiComponentDefinition {
        kind: "table",
        since: 0,
        summary: "Rows and typed columns.",
        children: false,
        data: Some(&[UiDataShape::Rows]),
        props: &[
            DATA,
            needs(
                "columns",
                UiPropSchema::Array {
                    items: &LABELLED_FIELD,
                    min: 1,
                    max: UI_LIMITS.columns,
                },
            ),
            EMPTY,
        ],
    },
    UiComponentDefinition {
        kind: "list",
        since: 0,
        summary: "Compact rows: a primary field, an optional status and an optional meta.",
        children: false,
        data: Some(&[UiDataShape::Rows]),
        props: &[
            DATA,
            needs("primary", FIELD_REF),
            may("status", FIELD_REF),
            may("meta", FIELD_REF),
            EMPTY,
        ],
    },
    UiComponentDefinition {
        kind: "key-value",
        since: 0,
        summary: "Named values of one record.",
        children: false,
        data: Some(&[UiDataShape::Record]),
        props: &[
            DATA,
            needs(
                "pairs",
                UiPropSchema::Array {
                    items: &LABELLED_FIELD,
                    min: 1,
                    max: UI_LIMITS.pairs,
                },
            ),
        ],
    },
    // ---- spec 1.1 (#1976)
    UiComponentDefinition {
        kind: "timeline",
        since: 1,
        summary: "Runs over time: one bar per bucket with a segment per status, every count printed. Draws runs.countByTime.",
        children: false,
        data: Some(&[UiDataShape::Rows]),
        props: &[DATA, LABEL, NOUN, EMPTY],
    },
    UiComponentDefinition {
        kind: "workflow-graph",
        since: 1,
        summary: "One workflow's graph, read-only: workflow.nodes and workflow.edges of the same workflow, optionally with one run's steps (run.steps) overlaid.",
        children: false,
        data: Some(&[UiDataShape::Rows]),
        props: &[
            needs("nodes", UiPropSchema::Id),
            needs("edges", UiPropSchema::Id),
            // A `run.steps` binding: each node is drawn with the status of its latest step.
            may("steps", UiPropSchema::Id),
            LABEL,
            EMPTY,
        ],
    },
    UiComponentDefinition {
        kind: "dependency-graph",
        since: 1,
        summary: "One plan's dependency graph, read-only: plan.items and plan.dependencies of the same plan.",
        children: false,
        data: Some(&[UiDataShape::Rows]),
        props: &[
            needs("items", UiPropSchema::Id),
            needs("edges", UiPropSchema::Id),
            LABEL,
            EMPTY,
        ],
    },
];

/// A kind's definition, or `None` for a kind this build does not know.
pub fn ui_component(kind: &str) -> Option<&'static UiComponentDefinition> {
    UI_COMPONENTS.iter().find(|component| component.kind == kind)
}

/// A field a component needs its binding to have: the type, and for an id what it names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiNeededField {
    pub name: &'static str,
    pub r#type: UiFieldType,
    pub id_kind: Option<UiIdKind>,
}

const fn needed(name: &'static str, r#type: UiFieldType) -> UiNeededField {
    UiNeededField {
        name,
        r#type,
        id_kind: None,
    }
}

const fn needed_item(name: &'static str) -> UiNeededField {
    UiNeededField {
        name,
        r#type: UiFieldType::Id,
        id_kind: Some(UiIdKind::WorkItem),
    }
}

/// Spec 1.1, `UI_NEEDED_FIELDS`: the fields each slot of a 1.1 kind needs on the rows it is bound to.
/// A slot is bound by what a source answers, never by a source's name, so a later source with the same
/// fields fits without a change here.
pub mod ui_needed_fields {
    use super::{Count, Machine, Status, Time, UiNeededField, needed, needed_item};

    pub const TIMELINE_DATA: &[UiNeededField] = &[needed("start", Time), needed("end", Time), needed("total", Count)];
    pub const WORKFLOW_GRAPH_NODES: &[UiNeededField] = &[needed("node", Machine), needed("type", Machine)];
    pub const WORKFLOW_GRAPH_EDGES: &[UiNeededField] = &[needed("from", Machine), needed("to", Machine)];
    pub const WORKFLOW_GRAPH_STEPS: &[UiNeededField] = &[needed("nodeId", Machine), needed("status", Status)];
    pub const DEPENDENCY_GRAPH_ITEMS: &[UiNeededField] = &[needed_item("item")];
    pub const DEPENDENCY_GRAPH_EDGES: &[UiNeededField] = &[needed_item("from"), needed_item("to")];
}

/// Spec 1.1, `UI_GRAPH_SUBJECT`: the two bindings of a graph draw one object, so they must name the
/// same one. The binding param that says which object.
pub const UI_WORKFLOW_GRAPH_SUBJECT: &str = "workflowId";
/// As [`UI_WORKFLOW_GRAPH_SUBJECT`], for a `dependency-graph`.
pub const UI_DEPENDENCY_GRAPH_SUBJECT: &str = "planId";
