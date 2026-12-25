//! Generated from packages/core/src/hooks/tool-handlers.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde_json::Value;

/// The envelope fields a template may take, by path. Ids, names, numbers and times only: none of
/// them can hold text a run, an agent or a person wrote.
pub const HOOK_TEMPLATE_FIELDS: &[&str] = &[
    "hookId",
    "event",
    "deliveryId",
    "redelivery",
    "at",
    "daemon.instanceId",
    "daemon.workspaceId",
    "run.id",
    "run.rootRunId",
    "run.workflowId",
    "run.workflowVersion",
    "step.id",
    "step.nodeId",
    "step.nodeType",
    "step.attempt",
    "step.agentId",
    "step.hostId",
];

/// The type of [`HOOK_TEMPLATE_LIMITS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HookTemplateLimits {
    pub keys: i64,
    pub literal_chars: i64,
}

/// Bounds of a template.
pub const HOOK_TEMPLATE_LIMITS: HookTemplateLimits = HookTemplateLimits {
    keys: 32,
    literal_chars: 1_024,
};

/// The operator registry's `read` tools for every audience, by name (`OPERATOR_TOOLS`, `effect:
/// "read"`, `audience: "all"`), but those in `HOOK_ORRERY_WITHHELD_READ_TOOLS`. An `orrery` hook
/// may call any of them. Coordinator-only reads (the
/// peer inbox and its acknowledgement, #1890) are never a hook's: a hook is not a coordinator thread,
/// and peer message bodies never reach a hook.
pub const HOOK_ORRERY_READ_TOOLS: &[&str] = &[
    "get_daemon_resources",
    "discover_orrery",
    "list_daemons",
    "list_runs",
    "list_steps",
    "list_children",
    "get_events",
    "list_approvals",
    "list_artifacts",
    "list_workflows",
    "get_workflow_graph",
    "list_requests",
    "list_work_items",
    "get_run_provenance",
    "list_launch_choices",
    "list_agents",
    "get_plan",
    "get_schedule",
    "get_configuration_status",
    "preflight_launch",
    "get_artifact",
    "get_workflow_draft",
    "get_dry_run_report",
    "get_agent_session",
    "get_admission",
    "get_continuation",
];

/// Registry reads for every audience that an `orrery` hook may still not call: the agent-designed
/// UI tools (#1973, and the comments on a view, #1974), and the keyed-command lookup (#474). A trusted hook reading saved view
/// definitions is a cross-feature choice of its own, not made when agent-designed UI landed; the
/// operator path keeps the tools.
pub const HOOK_ORRERY_WITHHELD_READ_TOOLS: &[&str] = &[
    "get_ui_catalog",
    "validate_ui_view",
    "list_ui_views",
    "get_ui_view",
    "get_ui_feedback",
    "get_command_status",
];

/// The only tools with an effect an `orrery` hook may call, and only on the run that triggered it.
/// `pause` is named by the design; the registry has no such tool yet, so a definition naming it is
/// refused until one exists (`hookOrreryToolRefusal`).
pub const HOOK_ORRERY_RUN_TOOLS: &[&str] = &["cancel_run", "pause"];

/// Arguments Orrery fills in for an `orrery` hook, never a template: the daemon targeted.
pub const HOOK_ORRERY_FILLED_ARGUMENTS: &[&str] = &["target"];

/// One argument's value: a literal, or one envelope field taken whole.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum HookTemplateValue {
    Field(HookTemplateValueField),
    String(String),
    Number(f64),
    Boolean(bool),
}

impl<'de> Deserialize<'de> for HookTemplateValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(&value, &["field"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::Field(inner));
        }
        if value.is_string() {
            return types::read(value).map(Self::String);
        }
        if value.is_number() {
            return types::read(value).map(Self::Number);
        }
        if value.is_boolean() {
            return types::read(value).map(Self::Boolean);
        }
        Err(types::no_variant("HookTemplateValue"))
    }
}

impl From<HookTemplateValueField> for HookTemplateValue {
    fn from(value: HookTemplateValueField) -> Self {
        Self::Field(value)
    }
}

/// Call `tool` on catalog server `server` with `input`. The server is a `capabilities.mcpServers`
/// id; it must be granted (`capabilities.use`) to the principal that trusts the hook, and again at
/// every call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HookMcpHandler {
    pub server: String,
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<IndexMap<String, Option<HookTemplateValue>>>,
}

impl HookMcpHandler {
    /// The fields without a default. The others have theirs.
    pub fn new(server: String, tool: String) -> Self {
        Self {
            server,
            tool,
            input: None,
        }
    }
}

/// Call `tool` from the operator registry as the principal that trusted the hook. `runId`, when a
/// tool takes one, may only be the triggering run: `{ field: "run.id" }`. A run tool is given it
/// whether the template names it or not.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HookOrreryHandler {
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<IndexMap<String, Option<HookTemplateValue>>>,
}

impl HookOrreryHandler {
    /// The fields without a default. The others have theirs.
    pub fn new(tool: String) -> Self {
        Self { tool, input: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookTemplateValueField {
    pub field: HookTemplateValueFieldField,
}

orrery_schema::string_enum! {
    pub enum HookTemplateValueFieldField {
        HookId = "hookId",
        Event = "event",
        DeliveryId = "deliveryId",
        Redelivery = "redelivery",
        At = "at",
        DaemonInstanceId = "daemon.instanceId",
        DaemonWorkspaceId = "daemon.workspaceId",
        RunId = "run.id",
        RunRootRunId = "run.rootRunId",
        RunWorkflowId = "run.workflowId",
        RunWorkflowVersion = "run.workflowVersion",
        StepId = "step.id",
        StepNodeId = "step.nodeId",
        StepNodeType = "step.nodeType",
        StepAttempt = "step.attempt",
        StepAgentId = "step.agentId",
        StepHostId = "step.hostId",
    }
}

/// A tool's arguments: a flat object of literals and envelope fields.
pub type HookTemplate = IndexMap<String, Option<HookTemplateValue>>;

/// `HookTemplateValueSchema`
pub static HOOK_TEMPLATE_VALUE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1219);
/// `HookTemplateSchema`
pub static HOOK_TEMPLATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1221);
/// `McpToolNameSchema`
pub static MCP_TOOL_NAME_SCHEMA: Schema = Schema::at(&super::GRAPH, 1222);
/// `HookMcpHandlerSchema`
pub static HOOK_MCP_HANDLER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1224);
/// `HookOrreryHandlerSchema`
pub static HOOK_ORRERY_HANDLER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1226);
orrery_schema::parsed!(HookMcpHandler, HOOK_MCP_HANDLER_SCHEMA);
orrery_schema::parsed!(HookOrreryHandler, HOOK_ORRERY_HANDLER_SCHEMA);
