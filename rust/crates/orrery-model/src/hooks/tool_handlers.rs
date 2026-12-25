//! Hooks (#1943, experimental flag `hooks`; docs/hooks.md "The `mcp` and `orrery` handlers"): the two
//! handlers that call a tool instead of running a program or posting the envelope.
//!
//! - `mcp` calls one tool on one server of the `capabilities` catalog. The server must be in the
//!   catalog (checked where the configuration is validated), granted to the principal that trusts
//!   the hook (checked when it is trusted) and granted again at every call.
//! - `orrery` calls one tool of the shared operator registry (`OPERATOR_TOOLS` in the protocol) as
//!   the principal that trusted the hook: a `read` tool, or `cancel_run` or `pause` on the run that
//!   triggered the hook and no other. Any other tool is refused here, by name, so it is refused
//!   wherever a definition is parsed.
//!
//! **Input is a fixed template.** A tool's arguments are a flat object whose values are literals
//! written in the definition or `{ field: <name> }`, which takes one of the template fields from
//! the delivery's envelope as the envelope builder made it (redacted and bounded). A field's value
//! replaces the whole argument; nothing is interpolated into a string, so no text a run, an agent
//! or a hook wrote can reach anything that is executed. The template's fields are ids, names,
//! numbers and times only: never a payload field. The template is part of the definition, so the
//! trust hash covers it with the server or tool.
//!
//! The registry's read tools are listed here by name; a test in the protocol crate holds the list
//! equal to the registry's `read` tools and fails when a listed tool changes effect.

use indexmap::IndexMap;
use orrery_base::{Json, JsonObject};
use serde::{Deserialize, Serialize};

use super::events::{HookContextPresence, HookEventName, hook_event_context};
use super::issue_path::PathIssue;
use super::names;

names! {
    /// The envelope fields a template may take, by path. Ids, names, numbers and times only: none of
    /// them can hold text a run, an agent or a person wrote.
    HookTemplateField {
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

pub const HOOK_TEMPLATE_FIELDS: &[HookTemplateField] = HookTemplateField::ALL;

/// Arguments in one template.
pub const HOOK_TEMPLATE_KEYS: usize = 32;
/// Characters of one literal string in a template.
pub const HOOK_TEMPLATE_LITERAL_CHARS: usize = 1_024;

/// One argument's value: a literal, or one envelope field taken whole.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum HookTemplateValue {
    Field {
        field: HookTemplateField,
    },
    /// A string, a finite number, a boolean or `null`.
    Literal(Json),
}

/// A tool's arguments: a flat object of literals and envelope fields.
pub type HookTemplate = IndexMap<String, HookTemplateValue>;

/// Call `tool` on catalog server `server` with `input`. The server is a `capabilities.mcpServers`
/// id; it must be granted (`capabilities.use`) to the principal that trusts the hook, and again at
/// every call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HookMcpHandler {
    pub server: String,
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<HookTemplate>,
}

/// Call `tool` from the operator registry as the principal that trusted the hook. `runId`, when a
/// tool takes one, may only be the triggering run: `{ field: "run.id" }`. A run tool is given it
/// whether the template names it or not.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HookOrreryHandler {
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<HookTemplate>,
}

/// The operator registry's `read` tools for every audience, by name, but those in
/// `HOOK_ORRERY_WITHHELD_READ_TOOLS`. An `orrery` hook may call any of them. Coordinator-only reads
/// (the peer inbox and its acknowledgement, #1890) are never a hook's: a hook is not a coordinator
/// thread, and peer message bodies never reach a hook.
pub const HOOK_ORRERY_READ_TOOLS: [&str; 26] = [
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
/// UI tools (#1973, and the comments on a view, #1974), and the keyed-command lookup (#474). A
/// trusted hook reading saved view definitions is a cross-feature choice of its own, not made when
/// agent-designed UI landed; the operator path keeps the tools.
pub const HOOK_ORRERY_WITHHELD_READ_TOOLS: [&str; 6] = [
    "get_ui_catalog",
    "validate_ui_view",
    "list_ui_views",
    "get_ui_view",
    "get_ui_feedback",
    // Whether a hook may read command receipts is a choice for when the mobile branch lands.
    "get_command_status",
];

/// The only tools with an effect an `orrery` hook may call, and only on the run that triggered it.
/// `pause` is named by the design; the registry has no such tool yet, so a definition naming it is
/// refused until one exists (`hook_orrery_tool_refusal`).
pub const HOOK_ORRERY_RUN_TOOLS: [&str; 2] = ["cancel_run", "pause"];

/// The run tools the registry has today.
const AVAILABLE_RUN_TOOLS: [&str; 1] = ["cancel_run"];

/// How an `orrery` hook's tool may be called: a read, or a run tool bound to the triggering run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookOrreryToolKind {
    Read,
    Run,
}

/// The kind of `tool` as an `orrery` hook may call it, or `None` when it may not.
pub fn hook_orrery_tool_kind(tool: &str) -> Option<HookOrreryToolKind> {
    if HOOK_ORRERY_READ_TOOLS.contains(&tool) {
        Some(HookOrreryToolKind::Read)
    } else if AVAILABLE_RUN_TOOLS.contains(&tool) {
        Some(HookOrreryToolKind::Run)
    } else {
        None
    }
}

/// Why an `orrery` hook may not call `tool`, or `None` when it may.
pub fn hook_orrery_tool_refusal(tool: &str) -> Option<String> {
    if hook_orrery_tool_kind(tool).is_some() {
        return None;
    }
    if HOOK_ORRERY_RUN_TOOLS.contains(&tool) {
        return Some(format!("'{tool}' is not in this daemon's operator registry yet"));
    }
    Some(format!(
        "an orrery hook calls only a read tool, or cancel_run or pause on the run that triggered it; '{tool}' is neither"
    ))
}

/// Arguments Orrery fills in for an `orrery` hook, never a template: the daemon targeted.
pub const HOOK_ORRERY_FILLED_ARGUMENTS: [&str; 1] = ["target"];

/// The envelope fields `template` takes.
pub fn hook_template_fields(template: Option<&HookTemplate>) -> Vec<HookTemplateField> {
    template
        .into_iter()
        .flat_map(IndexMap::values)
        .filter_map(|value| match value {
            HookTemplateValue::Field { field } => Some(*field),
            HookTemplateValue::Literal(_) => None,
        })
        .collect()
}

/// Whether an event's envelope can hold a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookTemplateFieldPresence {
    Always,
    Sometimes,
    Never,
}

/// Whether `event`'s envelope can hold `field`: never, sometimes, or always.
pub fn hook_template_field_presence(event: HookEventName, field: HookTemplateField) -> HookTemplateFieldPresence {
    let context = hook_event_context(event);
    let presence = match field.as_str().split_once('.') {
        Some(("run", _)) => context.run,
        Some(("step", _)) => context.step,
        _ => return HookTemplateFieldPresence::Always,
    };
    match presence {
        HookContextPresence::Absent => HookTemplateFieldPresence::Never,
        HookContextPresence::Optional => HookTemplateFieldPresence::Sometimes,
        // An optional field of the step (its agent and host) may be absent even where the step is present.
        HookContextPresence::Required
            if matches!(field, HookTemplateField::StepAgentId | HookTemplateField::StepHostId) =>
        {
            HookTemplateFieldPresence::Sometimes
        }
        HookContextPresence::Required => HookTemplateFieldPresence::Always,
    }
}

/// Whether `event` happens inside a run that exists: what a run tool acts on.
pub fn hook_event_has_run(event: HookEventName) -> bool {
    event != HookEventName::RunAdmit && hook_event_context(event).run == HookContextPresence::Required
}

/// A definition's tool handler.
#[derive(Debug, Clone, Copy)]
pub enum HookToolHandler<'a> {
    Mcp(&'a HookMcpHandler),
    Orrery(&'a HookOrreryHandler),
}

/// The definition-level checks of a tool handler against the events it names, as issues with paths
/// below the definition: a template field an event never has, and a run tool on an event outside a
/// run (or on `run.admit`, whose run does not exist yet).
pub fn hook_tool_handler_issues(events: &[HookEventName], handler: HookToolHandler<'_>) -> Vec<PathIssue> {
    let (kind, input) = match handler {
        HookToolHandler::Mcp(value) => ("mcp", &value.input),
        HookToolHandler::Orrery(value) => ("orrery", &value.input),
    };
    let mut issues = Vec::new();
    for (key, value) in input.iter().flatten() {
        let HookTemplateValue::Field { field } = value else {
            continue;
        };
        for event in events {
            if hook_template_field_presence(*event, *field) == HookTemplateFieldPresence::Never {
                issues.push(PathIssue {
                    path: vec![kind.into(), "input".into(), key.as_str().into()],
                    message: format!("{event} has no {field}"),
                });
            }
        }
    }
    if let HookToolHandler::Orrery(value) = handler
        && hook_orrery_tool_kind(&value.tool) == Some(HookOrreryToolKind::Run)
    {
        for event in events.iter().filter(|event| !hook_event_has_run(**event)) {
            issues.push(PathIssue {
                path: vec!["orrery".into(), "tool".into()],
                message: format!(
                    "{} acts on the run that triggered the hook, and {event} has no run to act on",
                    value.tool
                ),
            });
        }
    }
    issues
}

/// `template` resolved against `envelope` (the deliverable envelope's parsed JSON), or the first
/// field it needed and did not find. A field's value is taken whole, and only when it is a string,
/// number or boolean; anything else is missing.
pub fn resolve_hook_template(
    template: Option<&HookTemplate>,
    envelope: &JsonObject,
) -> Result<JsonObject, HookTemplateField> {
    let mut input = JsonObject::new();
    for (key, value) in template.into_iter().flatten() {
        let value = match value {
            HookTemplateValue::Literal(literal) => literal.clone(),
            HookTemplateValue::Field { field } => {
                let mut parts = field.as_str().split('.');
                let first = parts.next().and_then(|part| envelope.get(part));
                let at = parts.fold(first, |at, part| at?.as_object()?.get(part));
                match at {
                    Some(at @ (Json::String(_) | Json::Number(_) | Json::Bool(_))) => at.clone(),
                    _ => return Err(*field),
                }
            }
        };
        // Assigning a primitive to `__proto__` does nothing in JavaScript.
        if key != "__proto__" {
            input.insert(key.clone(), value);
        }
    }
    Ok(input)
}

/// Why an `mcp` hook's `server` cannot be called, or `None`: it must be a server of the
/// configuration's capability catalog (`capabilities.mcpServers`), whose ids `catalog` tests.
/// Whether the trusting principal is granted it is checked when the hook is trusted and again at
/// every call.
pub fn hook_mcp_server_issue(server: &str, in_catalog: bool) -> Option<String> {
    (!in_catalog).then(|| format!("no MCP server '{server}' is in the capability catalog (capabilities.mcpServers)"))
}
