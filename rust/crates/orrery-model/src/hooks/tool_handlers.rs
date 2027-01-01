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

use orrery_base::{Json, JsonObject, json};

use super::events::{HookContextPresence, hook_event_context};
use super::issue_path::PathIssue;
use crate::{
    HOOK_ORRERY_READ_TOOLS, HOOK_ORRERY_RUN_TOOLS, HookEventName, HookMcpHandler, HookOrreryHandler, HookTemplate,
    HookTemplateValue, HookTemplateValueField,
};

/// An envelope field a template may take, by path.
pub type HookTemplateField = crate::HookTemplateValueFieldField;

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
        let Some(HookTemplateValue::Field(HookTemplateValueField { field })) = value else {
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
            None => Json::Null,
            Some(HookTemplateValue::String(text)) => json!(text),
            Some(HookTemplateValue::Number(number)) => orrery_js::json::number(*number),
            Some(HookTemplateValue::Boolean(value)) => json!(value),
            Some(HookTemplateValue::Field(HookTemplateValueField { field })) => {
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
