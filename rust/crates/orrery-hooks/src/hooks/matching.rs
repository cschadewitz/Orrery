//! Hooks (#1937, experimental flag `hooks`; docs/hooks.md "Matchers"): whether a hook's matcher, and
//! its scope, take one occurrence of an observe event. The matcher's schema (`hook_match_schema`) was
//! checked when the definition was loaded; this evaluates it.
//!
//! - A field takes one pattern or a list of them; any may match. Every field given must match.
//! - A pattern is exact, with `*` for any run of characters, including none. It is evaluated by
//!   finding its literal parts in order, never as a regular expression, so it cannot backtrack.
//! - A field whose value the event does not carry (a `tool.post` that names no tool) does not
//!   match a pattern.
//! - `workflow`, `node`, `nodeType`, `agent` and `host` come from the run and step the event
//!   belongs to (the envelope's context); `plan` is `planId`, `remote` is `remoteId`; every other
//!   field is the payload's field of the same name.
//! - Scope: a workflow's hook sees only that workflow's runs, a node's hook only that node's steps.

use orrery_base::{Json, JsonObject};
use orrery_core::hooks::{DeclaredHook, HookEventName, HookOrigin, hook_events, hook_scope_sees_event};

use super::envelope::HookEnvelopeScope;

/// Whether `value` is matched by `pattern`, `*` standing for any run of characters.
pub fn hook_glob_matches(pattern: &str, value: &str) -> bool {
    let Some((first, rest)) = pattern.split_once('*') else {
        return pattern == value;
    };
    let (middle, last) = rest.rsplit_once('*').unwrap_or(("", rest));
    let Some(mut value) = value.strip_prefix(first).and_then(|value| value.strip_suffix(last)) else {
        return false;
    };
    for part in middle.split('*') {
        let Some(found) = value.find(part) else {
            return false;
        };
        value = &value[found + part.len()..];
    }
    true
}

/// A field's value, as far as a pattern can take one: a string or a boolean.
enum FieldValue<'a> {
    Text(&'a str),
    Flag(bool),
}

fn field_value<'a>(
    field: &str,
    payload: &'a JsonObject,
    context: Option<&'a HookEnvelopeScope>,
) -> Option<FieldValue<'a>> {
    let step = context.and_then(|context| context.step.as_ref());
    let from_context = match field {
        "workflow" => context.map(|context| context.run.workflow_id.as_str()),
        "node" => step.map(|step| step.node_id.as_str()),
        "nodeType" => step.map(|step| step.node_type.as_str()),
        "agent" => step.and_then(|step| step.agent_id.as_deref()),
        "host" => step.and_then(|step| step.host_id.as_deref()),
        _ => {
            let named = match field {
                "plan" => "planId",
                "remote" => "remoteId",
                other => other,
            };
            return match payload.get(named)? {
                Json::String(text) => Some(FieldValue::Text(text)),
                Json::Bool(flag) => Some(FieldValue::Flag(*flag)),
                _ => None,
            };
        }
    };
    from_context.map(FieldValue::Text)
}

/// Whether `hook` takes this occurrence of the event `name`: its event list, its scope and its
/// matcher. `context` is the run and step the event happened in, as far as matching needs them.
pub fn hook_matches(
    hook: &DeclaredHook,
    name: HookEventName,
    payload: &JsonObject,
    context: Option<&HookEnvelopeScope>,
) -> bool {
    if !hook_events(&hook.definition).contains(&name) || !hook_scope_sees_event(hook.origin.scope(), name) {
        return false;
    }
    let runs = |workflow_id: &str| context.is_some_and(|context| context.run.workflow_id == workflow_id);
    let in_scope = match &hook.origin {
        HookOrigin::Daemon => true,
        HookOrigin::Workflow { workflow_id } => runs(workflow_id),
        HookOrigin::Node { workflow_id, node_id } => {
            let step = context.and_then(|context| context.step.as_ref());
            runs(workflow_id) && step.is_some_and(|step| step.node_id == *node_id)
        }
    };
    if !in_scope {
        return false;
    }
    hook.definition.r#match.iter().flatten().all(|(field, wanted)| {
        let Some(value) = field_value(field, payload, context) else {
            return false;
        };
        let takes = |pattern: &Json| match (&value, pattern) {
            (FieldValue::Flag(flag), pattern) => pattern.as_bool() == Some(*flag),
            (FieldValue::Text(text), Json::String(pattern)) => hook_glob_matches(pattern, text),
            (FieldValue::Text(_), _) => false,
        };
        match wanted {
            Json::Array(patterns) => patterns.iter().any(takes),
            pattern => takes(pattern),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_star_stands_for_any_run_of_characters() {
        for (pattern, value, matches) in [
            ("Bash", "Bash", true),
            ("Bash", "Bash2", false),
            ("*", "", true),
            ("mcp__*", "mcp__github__get", true),
            ("*__get", "mcp__github__get", true),
            ("mcp__*__get", "mcp__github__get", true),
            ("mcp__*__get", "mcp__get", false),
            ("a*b*c", "axbxc", true),
            ("a*b*c", "axxc", false),
            ("a**c", "ac", true),
            ("ab*ba", "aba", false),
            ("a*b*b", "ab", false),
            ("*a*a*", "xaxax", true),
            ("*a*a*", "xax", false),
        ] {
            assert_eq!(hook_glob_matches(pattern, value), matches, "{pattern} on {value}");
        }
    }
}
