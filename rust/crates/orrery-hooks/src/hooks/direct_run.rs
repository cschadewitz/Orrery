//! Hooks (#2600, experimental flag `hooks`; docs/hooks.md "What `orrery serve` wires"): only
//! `orrery serve` asks an owner's hooks at a run's gates. Any other process that would drive a run
//! (`orrery run`, `submit`, `answer`, `resume`, `acp`, ...) refuses one with a gate hook it cannot ask,
//! as a gate whose hook cannot run counts as a refusal, rather than run it without the gate. The
//! daemon refuses so until it asks them itself.
//!
//! A hook with `onFailure: continue` objects to nothing when it cannot be asked, here as at a gate. A
//! `memory.admitting` hook does not count: only the daemon admits what a run remembers.

use std::collections::HashSet;

use orrery_base::{ErrorCode, Json, OrreryError, json};
use orrery_core::hooks::{
    DeclaredHook, HookEventName, HookOnFailure, hook_events, hook_scope_sees_event, is_hook_gate_event, run_hooks,
};
use orrery_js::json::to_value;
use orrery_model::{HooksConfig, WorkflowDefinition};

use super::matching::hook_glob_matches;

/// Every node id of a graph, those of the graphs nested in its nodes included.
fn node_ids(value: &Json, found: &mut HashSet<String>) {
    match value {
        Json::Array(items) => items.iter().for_each(|item| node_ids(item, found)),
        Json::Object(fields) => {
            match fields.get("nodes") {
                Some(Json::Object(nodes)) => found.extend(nodes.keys().cloned()),
                // The keys of a list are its places.
                Some(Json::Array(nodes)) => found.extend((0..nodes.len()).map(|at| at.to_string())),
                _ => {}
            }
            fields.values().for_each(|item| node_ids(item, found));
        }
        _ => {}
    }
}

/// Whether one of `values` is matched by what a matcher's field wants.
fn takes<'a>(wanted: Option<&Json>, values: impl IntoIterator<Item = &'a str>) -> bool {
    let Some(wanted) = wanted else { return true };
    let patterns = wanted.as_array().map_or(std::slice::from_ref(wanted), Vec::as_slice);
    let mut values = values.into_iter();
    values.any(|value| {
        let mut patterns = patterns.iter().filter_map(Json::as_str);
        patterns.any(|pattern| hook_glob_matches(pattern, value))
    })
}

/// The enabled hooks a run on `workflow` could meet at one of its gates. A matcher field known only
/// while the run goes on (a tool, an agent, a host) is taken to match.
pub fn run_gate_hooks(hooks: Option<&HooksConfig>, workflow: &WorkflowDefinition) -> Vec<DeclaredHook> {
    let mut nodes = HashSet::new();
    node_ids(&to_value(workflow), &mut nodes);
    let mut hooks = run_hooks(hooks, workflow);
    hooks.retain(|DeclaredHook { definition, origin, .. }| {
        if definition.enabled == Some(false) || definition.on_failure == Some(HookOnFailure::Continue) {
            return false;
        }
        let is_met = |name: &HookEventName| {
            is_hook_gate_event(*name)
                && *name != HookEventName::MemoryAdmitting
                && hook_scope_sees_event(origin.scope(), *name)
        };
        if !hook_events(definition).iter().any(is_met) {
            return false;
        }
        let wanted = |field: &str| definition.r#match.as_ref().and_then(|matcher| matcher.get(field));
        takes(wanted("workflow"), [workflow.id.as_str()]) && takes(wanted("node"), nodes.iter().map(String::as_str))
    });
    hooks
}

/// What a process that cannot ask hooks refuses to drive a run on `workflow` with, or `None`.
pub fn direct_run_hook_refusal(hooks: Option<&HooksConfig>, workflow: &WorkflowDefinition) -> Option<OrreryError> {
    let hooks: Vec<String> = run_gate_hooks(hooks, workflow)
        .into_iter()
        .map(|hook| hook.r#ref)
        .collect();
    if hooks.is_empty() {
        return None;
    }
    let message = format!(
        "workflow {} has gate hooks ({}), which only `orrery serve` can ask: start or resume it through the daemon, \
         from the app or the dashboard.",
        workflow.id,
        hooks.join(", ")
    );
    let details = json!({ "workflowId": workflow.id, "hooks": hooks });
    Some(OrreryError::new(ErrorCode::HookRefused, message).with_details(details))
}
