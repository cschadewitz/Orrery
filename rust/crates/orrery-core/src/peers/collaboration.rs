//! The one resolver that checks a node's `collaboration` selection against the workspace ceiling in
//! `orrery.config.yaml` (#373, ADR 0013). It is pure and runs at load, at launch preview and at
//! session open, so the three cannot disagree.
//!
//! A workflow may only use groups the configuration names; sharing a workspace, a parent or an
//! agent grants nothing.

use indexmap::IndexMap;

use orrery_model::{NodeCollaboration, NodeCollaborationGroup, PeerAction, PeerCollaborationConfig};

use super::PeerLimits;
use super::limits::resolve_peer_limits;

/// A node's collaboration as the resolver settled it: what the participant registers with.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedNodeCollaboration {
    pub groups: Vec<String>,
    pub can: Vec<PeerAction>,
    pub inbox_turns: i64,
    pub steer: bool,
    /// The effective limits: defaults, then the workspace's, then the node's (which only lower).
    pub limits: PeerLimits,
    /// Each group's participant bound, from the configuration.
    pub max_participants: IndexMap<String, i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollaborationIssue {
    /// Where, relative to the node's `collaboration` (`.group`, `.can.1`) or the config's
    /// (`collaboration.limits`).
    pub path: String,
    pub message: String,
}

/// A node's group selection as a list, in the order written.
pub fn node_collaboration_groups(node: &NodeCollaboration) -> Vec<String> {
    match &node.group {
        NodeCollaborationGroup::String(group) => vec![group.clone()],
        NodeCollaborationGroup::List(groups) => groups.clone(),
    }
}

/// Check one node's selection against the workspace's configuration and settle it. Every problem is
/// reported, each naming the field it is about; nothing is guessed. No `config` means the workspace
/// configures no collaboration, so no group exists.
pub fn resolve_node_collaboration(
    config: Option<&PeerCollaborationConfig>,
    node: &NodeCollaboration,
) -> Result<ResolvedNodeCollaboration, Vec<CollaborationIssue>> {
    let mut errors = Vec::new();
    let mut issue = |path: String, message: String| errors.push(CollaborationIssue { path, message });
    let groups = node_collaboration_groups(node);
    let mut max_participants = IndexMap::new();
    for (i, group) in groups.iter().enumerate() {
        let path = match node.group {
            NodeCollaborationGroup::String(_) => ".group".to_owned(),
            NodeCollaborationGroup::List(_) => format!(".group.{i}"),
        };
        match (config, config.and_then(|config| config.groups.get(group))) {
            (_, Some(known)) => {
                max_participants.insert(group.clone(), known.max_participants);
            }
            (Some(_), None) => issue(
                path.clone(),
                format!("group '{group}' is not one the configuration names under collaboration.groups"),
            ),
            (None, None) => issue(
                path.clone(),
                format!("group '{group}' needs a collaboration.groups entry in the configuration"),
            ),
        }
        if groups[..i].contains(group) {
            issue(path, format!("group '{group}' is listed twice"));
        }
    }
    for (i, action) in node.can.iter().enumerate() {
        if node.can[..i].contains(action) {
            issue(format!(".can.{i}"), format!("'{action}' is listed twice"));
        }
    }
    let limits = resolve_peer_limits(config.and_then(|config| config.limits.as_ref()), node.limits.as_ref());
    // The effective limits combine the workspace's `collaboration.limits` with this node's own
    // `.limits` (which only lower them), so a message names both places rather than guess which.
    let source = if node.limits.is_some() {
        "the effective limit (the workspace's and this node's .limits)"
    } else {
        "the workspace's"
    };
    let receives = node.can.contains(&PeerAction::Receive);
    if let Some(turns) = node.inbox_turns {
        if turns > limits.inbox_turns {
            issue(
                ".inboxTurns".to_owned(),
                format!(
                    "inboxTurns {turns} is above {source} collaboration.limits.inboxTurns ({})",
                    limits.inbox_turns
                ),
            );
        }
        if turns > 0 && !receives {
            issue(
                ".inboxTurns".to_owned(),
                "inbox turns read messages, so a node that takes them must also be able to receive ('receive' in can)"
                    .to_owned(),
            );
        }
    }
    let steer = node.steer == Some(true);
    if steer && !receives {
        issue(
            ".steer".to_owned(),
            "a node that accepts steering must also be able to receive ('receive' in can)".to_owned(),
        );
    }
    if steer && limits.steers_per_step == 0 {
        issue(
            ".steer".to_owned(),
            format!("steering is turned off by {source} collaboration.limits.steersPerStep: 0"),
        );
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(ResolvedNodeCollaboration {
        inbox_turns: if receives {
            node.inbox_turns.unwrap_or(1).min(limits.inbox_turns)
        } else {
            0
        },
        groups,
        can: node.can.clone(),
        steer,
        limits,
        max_participants,
    })
}
