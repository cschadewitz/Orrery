//! Hooks (#1933, experimental flag `hooks`; docs/hooks.md): the scopes a hook is declared in, and the
//! reference that names one. A hook id is unique only within its scope's list, so a hook is named by
//! its scope, its source and its id: `daemon/<id>`, `workflow/<workflowId>/<id>` or
//! `node/<workflowId>/<nodeId>/<id>`. None of the parts can hold a `/` (hook ids are kebab-case,
//! workflow ids `[a-z0-9-]`, node ids `[A-Za-z0-9_-]`), so a reference reads back to one origin.
//! The source id is the reference without the hook id; it is part of the trust hash.

use super::events::{HookContextPresence, hook_event_context};
use super::names;
use crate::HookEventName;

names! {
    /// Where a hook is declared, in the order their hooks run.
    HookScope {
        Daemon = "daemon",
        Workflow = "workflow",
        Node = "node",
    }
}

/// Whether a hook declared in `scope` can ever see `event`.
pub fn hook_scope_sees_event(scope: HookScope, event: HookEventName) -> bool {
    match scope {
        HookScope::Workflow => hook_event_context(event).run != HookContextPresence::Absent,
        HookScope::Node => hook_event_context(event).step != HookContextPresence::Absent,
        HookScope::Daemon => true,
    }
}

/// The matcher fields a hook in `scope` may not set, because the scope fixes them.
pub fn hook_scope_fixed_match_fields(scope: HookScope) -> &'static [&'static str] {
    match scope {
        HookScope::Daemon => &[],
        HookScope::Workflow => &["workflow"],
        HookScope::Node => &["workflow", "node"],
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HookOrigin {
    Daemon,
    Workflow { workflow_id: String },
    Node { workflow_id: String, node_id: String },
}

impl HookOrigin {
    pub fn scope(&self) -> HookScope {
        match self {
            HookOrigin::Daemon => HookScope::Daemon,
            HookOrigin::Workflow { .. } => HookScope::Workflow,
            HookOrigin::Node { .. } => HookScope::Node,
        }
    }

    pub fn workflow_id(&self) -> Option<&str> {
        match self {
            HookOrigin::Daemon => None,
            HookOrigin::Workflow { workflow_id } | HookOrigin::Node { workflow_id, .. } => Some(workflow_id),
        }
    }

    pub fn node_id(&self) -> Option<&str> {
        match self {
            HookOrigin::Node { node_id, .. } => Some(node_id),
            _ => None,
        }
    }
}

/// The source a hook is declared in: `daemon`, `workflow/<workflowId>` or `node/<workflowId>/<nodeId>`.
pub fn hook_source_id(origin: &HookOrigin) -> String {
    match origin {
        HookOrigin::Daemon => "daemon".to_owned(),
        HookOrigin::Workflow { workflow_id } => format!("workflow/{workflow_id}"),
        HookOrigin::Node { workflow_id, node_id } => format!("node/{workflow_id}/{node_id}"),
    }
}

/// The reference that names hook `id` declared in `origin`.
pub fn hook_ref(origin: &HookOrigin, id: &str) -> String {
    format!("{}/{id}", hook_source_id(origin))
}

/// The origin and id a reference names, or `None` when it is not a hook reference.
pub fn parse_hook_ref(reference: &str) -> Option<(HookOrigin, String)> {
    let parts: Vec<&str> = reference.split('/').collect();
    let part = |text: &str| {
        !text.is_empty()
            && text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    };
    if !parts.iter().all(|text| part(text)) {
        return None;
    }
    match parts[..] {
        ["daemon", id] => Some((HookOrigin::Daemon, id.to_owned())),
        ["workflow", workflow_id, id] => Some((
            HookOrigin::Workflow {
                workflow_id: workflow_id.to_owned(),
            },
            id.to_owned(),
        )),
        ["node", workflow_id, node_id, id] => Some((
            HookOrigin::Node {
                workflow_id: workflow_id.to_owned(),
                node_id: node_id.to_owned(),
            },
            id.to_owned(),
        )),
        _ => None,
    }
}
