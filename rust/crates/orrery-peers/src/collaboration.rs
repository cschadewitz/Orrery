//! Peer collaboration's one resolver over a whole workflow (#373, ADR 0013): which agent nodes join
//! which groups, checked against the configuration's `collaboration` with
//! `resolve_node_collaboration` (core), and the digest of what it settles, which joins the launch
//! provenance.
//!
//! The same resolution runs at load ([`check_node_collaboration`], the validator's hook), at launch
//! preview and launch ([`workflow_collaboration`], from `launch_provenance`), and at session open
//! (the peer service resolves the step's node again before it registers it), so the three cannot
//! disagree. Nested inline graphs (loops, parallel branches, dispatched items) are included under
//! their qualified ids; a subworkflow reference is resolved when its own workflow is.

use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_core::INLINE_SEP;
use orrery_core::features::{feature_enabled, feature_turn_on};
use orrery_core::peers::{CollaborationIssue, ResolvedNodeCollaboration, resolve_node_collaboration};
use orrery_core::util::hash::sha256;
use orrery_core::workflow::{CollaborationCheck, Issues, ValidationIssue};
use orrery_js::json::{stringify, to_value};
use orrery_js::string::compare;
use orrery_model::workflow::Graph;
use orrery_model::{
    NodeCollaboration, NodeDef, PEER_COLLABORATION_FLAG, PeerCollaborationConfig, RunProvenanceCollaboration,
    RunProvenanceCollaborationNodes, SubworkflowRef,
};

use crate::refusals::sorted_entries;

#[derive(Clone, Debug, PartialEq)]
pub struct CollaborationSelection<'a> {
    /// The node id within its graph.
    pub node_id: &'a str,
    /// The id a nested step's child run is named by (`loop::build`).
    pub qualified_id: String,
    /// Where the node's `collaboration` is, for issues (`workflow.nodes.api.collaboration`).
    pub path: String,
    pub collaboration: &'a NodeCollaboration,
}

/// Every agent node with a `collaboration` field, nested inline graphs included.
pub fn collaboration_selections<'a>(graph: impl Into<Graph<'a>>) -> Vec<CollaborationSelection<'a>> {
    let mut out = Vec::new();
    collect(graph.into(), "workflow", "", &mut out);
    out
}

fn collect<'a>(graph: Graph<'a>, prefix: &str, inline: &str, out: &mut Vec<CollaborationSelection<'a>>) {
    let qualify = |id: &str| {
        if inline.is_empty() {
            id.to_owned()
        } else {
            format!("{inline}{INLINE_SEP}{id}")
        }
    };
    for (node_id, node) in graph.nodes {
        let path = format!("{prefix}.nodes.{node_id}");
        match node {
            NodeDef::Agent(agent) => {
                if let Some(collaboration) = &agent.collaboration {
                    out.push(CollaborationSelection {
                        node_id,
                        qualified_id: qualify(node_id),
                        path: format!("{path}.collaboration"),
                        collaboration,
                    });
                }
            }
            NodeDef::Loop(node) => {
                if let SubworkflowRef::Graph(body) = &node.body {
                    collect((&body.graph).into(), &format!("{path}.body"), &qualify(node_id), out);
                }
            }
            NodeDef::Parallel(node) => {
                let each = node.for_each.as_ref().and_then(|each| each.body.as_ref());
                if let Some(SubworkflowRef::Graph(body)) = each {
                    collect(
                        (&body.graph).into(),
                        &format!("{path}.forEach.body"),
                        &qualify(node_id),
                        out,
                    );
                }
                for (branch, reference) in node.branches.iter().flatten() {
                    if let SubworkflowRef::Graph(body) = reference {
                        let inline = qualify(&format!("{node_id}{INLINE_SEP}{branch}"));
                        collect((&body.graph).into(), &format!("{path}.branches.{branch}"), &inline, out);
                    }
                }
            }
            NodeDef::Start(_)
            | NodeDef::End(_)
            | NodeDef::Decision(_)
            | NodeDef::Gate(_)
            | NodeDef::Set(_)
            | NodeDef::Subworkflow(_)
            | NodeDef::Custom(_) => {}
        }
    }
}

/// One node's resolution over a configuration's `collaboration`, its issues prefixed with the
/// node's path: `ValidationContext::check_collaboration` with that configuration.
pub fn check_node_collaboration(config: Option<&PeerCollaborationConfig>, check: &CollaborationCheck<'_>) -> Issues {
    let errors = match resolve_node_collaboration(config, check.collaboration) {
        Ok(_) => Vec::new(),
        Err(issues) => at(check.path, issues).collect(),
    };
    Issues {
        errors,
        warnings: Vec::new(),
    }
}

fn at(path: &str, issues: Vec<CollaborationIssue>) -> impl Iterator<Item = ValidationIssue> {
    issues.into_iter().map(move |issue| ValidationIssue {
        path: format!("{path}{}", issue.path),
        message: issue.message,
    })
}

/// A node's resolved collaboration: what its participant registers with.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkflowCollaborationNode {
    /// The qualified id.
    pub node_id: String,
    pub resolved: ResolvedNodeCollaboration,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkflowCollaboration {
    pub nodes: Vec<WorkflowCollaborationNode>,
    /// sha256 of the canonical resolution: the nodes, their limits and each group's bound.
    pub digest: String,
}

/// Resolve every collaborating node of `definition` against `config`. `None` when no node
/// collaborates. Fails with `PEER_UNAVAILABLE` when one does and the flag is off, and with
/// `CONFIG_INVALID` naming every field when a node does not resolve.
pub fn workflow_collaboration<'a>(
    definition: impl Into<Graph<'a>>,
    config: Option<&PeerCollaborationConfig>,
) -> Result<Option<WorkflowCollaboration>> {
    let selections = collaboration_selections(definition);
    if selections.is_empty() {
        return Ok(None);
    }
    if !feature_enabled(PEER_COLLABORATION_FLAG) {
        let ids: Vec<_> = selections.iter().map(|selection| &selection.qualified_id).collect();
        let on = feature_turn_on(PEER_COLLABORATION_FLAG);
        let message = format!("peer collaboration is off here: it needs {on}");
        return Err(OrreryError::new(ErrorCode::PeerUnavailable, message).with_details(json!({ "nodeIds": ids })));
    }
    let mut errors = Vec::new();
    let mut nodes = Vec::new();
    for selection in selections {
        match resolve_node_collaboration(config, selection.collaboration) {
            Ok(resolved) => nodes.push(WorkflowCollaborationNode {
                node_id: selection.qualified_id,
                resolved,
            }),
            Err(issues) => errors.extend(at(&selection.path, issues)),
        }
    }
    if !errors.is_empty() {
        let first: Vec<_> = errors
            .iter()
            .take(3)
            .map(|e| format!("{}: {}", e.path, e.message))
            .collect();
        let more = if errors.len() > 3 {
            format!("; and {} more", errors.len() - 3)
        } else {
            String::new()
        };
        let message = format!("peer collaboration does not resolve: {}{more}", first.join("; "));
        let errors: Vec<_> = errors
            .iter()
            .map(|e| json!({ "path": e.path, "message": e.message }))
            .collect();
        return Err(OrreryError::new(ErrorCode::ConfigInvalid, message).with_details(json!({ "errors": errors })));
    }
    let mut canonical: Vec<_> = nodes.iter().collect();
    canonical.sort_by(|a, b| compare(&a.node_id, &b.node_id));
    let canonical: Vec<_> = (canonical.into_iter())
        .map(|WorkflowCollaborationNode { node_id, resolved }| {
            // Sorted: the digest names the resolution, not the order a document happened to list it in.
            let mut groups = resolved.groups.clone();
            groups.sort_by(|a, b| compare(a, b));
            let mut can: Vec<_> = resolved.can.iter().map(|action| action.as_str()).collect();
            can.sort_unstable();
            json!([
                node_id,
                groups,
                can,
                resolved.inbox_turns,
                resolved.steer,
                sorted_entries(to_value(&resolved.limits)),
                sorted_entries(to_value(&resolved.max_participants)),
            ])
        })
        .collect();
    let digest = format!("sha256:{}", sha256(&stringify(&canonical)));
    Ok(Some(WorkflowCollaboration { nodes, digest }))
}

/// What `launch_provenance` records: the digest and each node's settled selection, never a limit's
/// source.
pub fn collaboration_provenance(collaboration: &WorkflowCollaboration) -> RunProvenanceCollaboration {
    let nodes = collaboration.nodes.iter().map(|node| RunProvenanceCollaborationNodes {
        node_id: node.node_id.clone(),
        groups: node.resolved.groups.clone(),
        can: node
            .resolved
            .can
            .iter()
            .map(|action| action.as_str().to_owned())
            .collect(),
        inbox_turns: node.resolved.inbox_turns,
        steer: node.resolved.steer,
    });
    RunProvenanceCollaboration {
        digest: collaboration.digest.clone(),
        nodes: nodes.collect(),
    }
}
