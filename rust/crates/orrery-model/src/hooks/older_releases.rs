//! Hooks (#1933, experimental flag `hooks`; docs/hooks.md): how a file that holds hooks is refused,
//! rather than read without them, by a release that does not run hooks. That is a release from
//! before hooks, and this release while the `hooks` flag is off.
//!
//! - **Configuration.** `orrery.config.yaml` with `hooks:` declares `version: 3`
//!   ([`CONFIG_HOOKS_VERSION`](crate::CONFIG_HOOKS_VERSION)). Releases without hooks accept only
//!   versions 1 and 2, so they refuse the file, as releases before 0.8 refuse `version: 2` for command
//!   rules.
//! - **Workflows.** Releases without hooks parse a workflow with a schema that drops keys it does not
//!   know, so `hooks:` would vanish. The only objects at the top of a workflow that every release since
//!   0.8.0 parses strictly are `capabilities` and `inputSchema`, and `inputSchema` changes how a launch
//!   is checked. So a workflow with hooks carries the marker `capabilities: { hooks: true }`, which
//!   those releases refuse as an unknown key. Capability resolution reads only
//!   `capabilities.mcpServers` and `capabilities.skills`, so the marker changes nothing else.
//! - **The flag off.** This release refuses a configuration that has `hooks:` or `version: 3`, and a
//!   workflow that has hooks or the marker, naming the flag.
//!
//! Hooks are allowed on a workflow and on its top-level nodes; on a node inside an inline graph (a
//! loop's or parallel branch's `graph`) they are refused until the runtime defines which run's hooks
//! those are. The workflow schema takes any list under `hooks:` and this module checks each against its
//! scope, so every issue keeps its path inside a node.
//!
//! Piece: CORE.

use std::collections::HashSet;

use orrery_js::json::Value;
use orrery_schema::{RefineCtx, Schema, Segment, path};

use super::{HookEventName, HookScope, hook_scope_fixed_match_fields, hook_scope_sees_event};
use crate::HOOK_LIST_SCHEMAS;
use crate::features::{FeatureContext, OptIns, feature_enabled, feature_enabled_in};

/// The experimental flag hooks are behind.
pub const HOOKS_FLAG: &str = "hooks";

/// Whether hooks are on. Without `opt_ins`: in this process, which the owner opted into
/// (`experimental: { hooks: true }` in the configuration it started with) or `ORRERY_EXPERIMENTAL`
/// names. With `opt_ins`, a configuration's own opt-ins: whether a process started with that file would
/// run hooks, which is its opt-ins and the environment only, never the opt-in of the configuration this
/// process happens to be running. A file is checked that way, so one saved now is one the next start
/// accepts (a change to `experimental:` waits for a restart).
pub fn hooks_enabled(opt_ins: Option<&OptIns>) -> bool {
    match opt_ins {
        None => feature_enabled(HOOKS_FLAG),
        Some(_) => feature_enabled_in(
            HOOKS_FLAG,
            &FeatureContext {
                opt_ins,
                ..FeatureContext::default()
            },
        ),
    }
}

/// How the owner turns hooks on, for a refusal while they are off.
pub const HOOKS_OPT_IN: &str =
    "opt in with `experimental: { hooks: true }` in orrery.config.yaml (or ORRERY_EXPERIMENTAL=hooks)";

/// What a runner, gate or command refuses with while hooks are off in its process.
pub const HOOKS_OFF_MESSAGE: &str = "hooks are off: they are experimental; opt in with `experimental: { hooks: true }` \
                                     in orrery.config.yaml (or ORRERY_EXPERIMENTAL=hooks)";

/// What a file that holds hooks is refused with while the flag is off.
pub const HOOKS_FLAG_OFF_MESSAGE: &str = "hooks are experimental and off here (opt in with `experimental: { hooks: \
                                          true }` in orrery.config.yaml (or ORRERY_EXPERIMENTAL=hooks)); a file that \
                                          declares them is refused rather than run without them";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowHookIssue {
    pub path: Vec<Segment>,
    pub message: String,
}

/// Why `workflow`'s hooks or marker cannot be read by this process, if they cannot: the flag, the
/// marker, hooks inside inline graphs, and each list against its scope's schema.
pub fn workflow_hook_issues(workflow: &Value, enabled: bool) -> Vec<WorkflowHookIssue> {
    let marked = workflow.pointer("/capabilities/hooks").is_some();
    let mut declaring = Vec::new();
    if let Some(list) = workflow.get("hooks") {
        declaring.push((HookScope::Workflow, path!["hooks"].to_vec(), list));
    }
    for (id, node) in nodes(workflow) {
        if let Some(list) = node.get("hooks") {
            declaring.push((HookScope::Node, path!["nodes", id, "hooks"].to_vec(), list));
        }
    }
    let nested = nested_hooks(workflow, &[]);
    let issues = |paths: Vec<Vec<Segment>>, message: &str| -> Vec<WorkflowHookIssue> {
        let message = message.to_owned();
        let issue = |path| WorkflowHookIssue {
            path,
            message: message.clone(),
        };
        paths.into_iter().map(issue).collect()
    };
    if !enabled {
        let marker = marked.then(|| path!["capabilities", "hooks"].to_vec());
        let paths = marker
            .into_iter()
            .chain(declaring.into_iter().map(|(_, at, _)| at))
            .chain(nested);
        return issues(paths.collect(), HOOKS_FLAG_OFF_MESSAGE);
    }
    let mut found = issues(
        nested,
        "hooks on a node inside an inline graph are not supported; declare them on the workflow or a top-level node",
    );
    if !declaring.is_empty() && !marked {
        found.extend(issues(
            vec![path!["capabilities", "hooks"].to_vec()],
            "a workflow with hooks needs capabilities: { hooks: true }, so releases without hooks refuse it rather than \
             run it without them",
        ));
    }
    for (scope, at, list) in declaring {
        if let Err(error) = hook_list_schema(scope).safe_parse(list) {
            found.extend(error.issues.into_iter().map(|issue| WorkflowHookIssue {
                path: [&at[..], &issue.path].concat(),
                message: issue.message,
            }));
        }
    }
    found
}

/// One scope's hooks: definitions with ids unique in the list, each able to run in `scope`
/// ([`check_hook_list`]).
pub fn hook_list_schema(scope: HookScope) -> Schema {
    HOOK_LIST_SCHEMAS
        .get(scope.as_str())
        .expect("the exporter writes one for each scope")
}

/// The refinement of [`hook_list_schema`]: an id used twice, an event the scope never sees, and a
/// matcher field the scope fixes.
pub fn check_hook_list(scope: HookScope, hooks: &Value, ctx: &mut RefineCtx) {
    let mut seen = HashSet::new();
    for (index, hook) in hooks.as_array().into_iter().flatten().enumerate() {
        if let Some(id) = hook.get("id").and_then(Value::as_str)
            && !seen.insert(id)
        {
            ctx.add_issue(path![index, "id"], format!("hook id {id} is used twice in this list"));
        }
        let events = match hook.get("event") {
            Some(Value::Array(events)) => events.as_slice(),
            Some(event) => std::slice::from_ref(event),
            None => &[],
        };
        for event in events.iter().filter_map(|event| HookEventName::parse(event.as_str()?)) {
            if hook_scope_sees_event(scope, event) {
                continue;
            }
            ctx.add_issue(
                path![index, "event"],
                if scope == HookScope::Workflow {
                    format!(
                        "{event} happens outside any run, so a workflow's hook never sees it; declare it in the \
                         daemon's configuration"
                    )
                } else {
                    format!(
                        "{event} happens outside any step, so a node's hook never sees it; declare it on the workflow \
                         or in the daemon's configuration"
                    )
                },
            );
        }
        for &field in hook_scope_fixed_match_fields(scope) {
            if hook.get("match").and_then(|fields| fields.get(field)).is_some() {
                ctx.add_issue(
                    path![index, "match", field],
                    format!("a {scope}'s hook already matches only its own {field}"),
                );
            }
        }
    }
}

fn nodes(graph: &Value) -> impl Iterator<Item = (&String, &Value)> {
    graph.get("nodes").and_then(Value::as_object).into_iter().flatten()
}

/// The paths of hooks on nodes inside `graph`'s inline graphs.
fn nested_hooks(graph: &Value, at: &[Segment]) -> Vec<Vec<Segment>> {
    let mut found = Vec::new();
    for (id, node) in nodes(graph) {
        for (path, inner) in inline_graphs(node) {
            let here = [at, &path!["nodes", id], &path].concat();
            for (child_id, child) in nodes(inner) {
                if child.get("hooks").is_some() {
                    found.push([&here[..], &path!["nodes", child_id, "hooks"]].concat());
                }
            }
            found.extend(nested_hooks(inner, &here));
        }
    }
    found
}

fn inline_graphs(node: &Value) -> Vec<(Vec<Segment>, &Value)> {
    let mut found = Vec::new();
    match node.get("type").and_then(Value::as_str) {
        Some("loop") => found.push((path!["body", "graph"].to_vec(), node.get("body"))),
        Some("parallel") => {
            for (name, value) in node.get("branches").and_then(Value::as_object).into_iter().flatten() {
                found.push((path!["branches", name, "graph"].to_vec(), Some(value)));
            }
            found.push((
                path!["forEach", "body", "graph"].to_vec(),
                node.pointer("/forEach/body"),
            ));
        }
        _ => {}
    }
    found
        .into_iter()
        .filter_map(|(path, reference)| Some((path, reference?.get("graph")?)))
        .collect()
}
