//! Hooks (#1933, experimental flag `hooks`; docs/hooks.md): the hooks a run uses. A run is pinned to
//! the configuration generation it was admitted under and to one workflow definition, so its hooks
//! are that generation's daemon hooks plus that definition's workflow and node hooks, in scope
//! order (daemon, workflow, node) and declaration order within a scope. `hooks.sources` decides
//! which scopes count. A hook with `enabled: false` is listed: whoever runs hooks records it as
//! skipped. Nothing here reads the current configuration, so a later edit never reaches a run that
//! was admitted before it.

use orrery_model::hooks::{HookDefinition, HookOrigin, hook_ref, hook_source_id};
use orrery_model::{HookSource, HooksConfig, WorkflowDefinition};

/// One declared hook with where it comes from.
#[derive(Debug, Clone, PartialEq)]
pub struct DeclaredHook {
    pub origin: HookOrigin,
    /// `hook_source_id(&origin)`.
    pub source_id: String,
    /// `hook_ref(&origin, &definition.id)`.
    pub r#ref: String,
    pub definition: HookDefinition,
}

fn declared(origin: HookOrigin, hooks: Option<&Vec<HookDefinition>>) -> impl Iterator<Item = DeclaredHook> {
    hooks.into_iter().flatten().map(move |definition| DeclaredHook {
        source_id: hook_source_id(&origin),
        r#ref: hook_ref(&origin, &definition.id),
        origin: origin.clone(),
        definition: definition.clone(),
    })
}

/// The scopes whose hooks count: `hooks.sources`, else every scope.
pub fn hook_sources(hooks: Option<&HooksConfig>) -> &[HookSource] {
    let sources = hooks.and_then(|hooks| hooks.sources.as_deref());
    sources.unwrap_or(&[HookSource::Daemon, HookSource::Workflow, HookSource::Node])
}

/// The daemon's hooks in a configuration, whatever `sources` says.
pub fn daemon_hooks(hooks: Option<&HooksConfig>) -> Vec<DeclaredHook> {
    declared(HookOrigin::Daemon, hooks.and_then(|hooks| hooks.list.as_ref())).collect()
}

/// A workflow definition's own hooks and those on its top-level nodes, whatever `sources` says.
pub fn workflow_hooks(workflow: &WorkflowDefinition) -> Vec<DeclaredHook> {
    let own = HookOrigin::Workflow {
        workflow_id: workflow.id.clone(),
    };
    let nodes = workflow.nodes.iter().flat_map(|(node_id, node)| {
        let origin = HookOrigin::Node {
            workflow_id: workflow.id.clone(),
            node_id: node_id.clone(),
        };
        declared(origin, node.hooks())
    });
    declared(own, workflow.hooks.as_ref()).chain(nodes).collect()
}

/// The hooks a run admitted under `hooks` on `workflow` uses, by `hooks.sources`.
pub fn run_hooks(hooks: Option<&HooksConfig>, workflow: &WorkflowDefinition) -> Vec<DeclaredHook> {
    let sources = hook_sources(hooks);
    let mut used = daemon_hooks(hooks);
    used.extend(workflow_hooks(workflow));
    used.retain(|hook| {
        sources.contains(&match hook.origin {
            HookOrigin::Daemon => HookSource::Daemon,
            HookOrigin::Workflow { .. } => HookSource::Workflow,
            HookOrigin::Node { .. } => HookSource::Node,
        })
    });
    used
}
