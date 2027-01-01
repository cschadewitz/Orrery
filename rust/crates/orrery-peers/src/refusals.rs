//! Unsupported peer collaboration combinations, refused closed (#376, ADR 0013 "Unsupported
//! combinations fail closed"; experimental flag `peer-collaboration`).
//!
//! A node's collaboration selection is checked against what its session can actually do, never
//! against the agent's name or configuration:
//!
//! - **At session open** ([`peer_session_refusal`]): a node that may `send` or `discover` needs the
//!   peer tools; a session that was served none (an ACP agent without MCP over ACP, a spare Claude
//!   process, a resumed Codex thread without them) is refused, naming the node and the agent, before
//!   any prompt. What counts is whether the session serves the tools, not its delivery mode: a node
//!   that may send and not receive has mode `none` on a session that serves them. A receive-only
//!   node on a session without them is a `checkpoint` participant and goes ahead. Workflow
//!   validation refuses the same combination earlier, where the route is known.
//! - **Pooled sessions** ([`peer_selection_key`]): a `per-run` session is reused only by a step with
//!   the same effective collaboration (`ResolvedNodeCollaboration`: groups, grant, steering, inbox
//!   turns and effective limits), so a session never carries one step's grant or bounds into another.

use std::collections::BTreeSet;

use orrery_base::{ErrorCode, Json, OrreryError, json};
use orrery_core::peers::ResolvedNodeCollaboration;
use orrery_core::util::hash::sha256;
use orrery_model::PeerAction;

/// The actions that need the peer tools: only receiving works at checkpoints.
const NEEDS_TOOLS: [PeerAction; 2] = [PeerAction::Send, PeerAction::Discover];

#[derive(Clone, Copy, Debug)]
pub struct PeerSessionRefusalInput<'a> {
    pub node_id: &'a str,
    pub agent_id: &'a str,
    pub can: &'a [PeerAction],
    /// The open session serves the peer tools (`peer_tools_served`).
    pub tools: bool,
}

/// The refusal for a session that cannot do what its node's selection asks, or `None`.
pub fn peer_session_refusal(input: &PeerSessionRefusalInput<'_>) -> Option<OrreryError> {
    if input.tools {
        return None;
    }
    let needs: Vec<_> = (input.can.iter())
        .filter(|action| NEEDS_TOOLS.contains(action))
        .map(|action| action.as_str())
        .collect();
    if needs.is_empty() {
        return None;
    }
    let (node, agent, needed) = (input.node_id, input.agent_id, needs.join(" and "));
    Some(
        OrreryError::new(
            ErrorCode::PeerUnsupported,
            format!(
                "step {node} may {needed} in its collaboration group, but agent {agent}'s session cannot carry \
                 Orrery's peer tools (it receives only at prompt boundaries). Give the node only \"receive\", or use \
                 an agent that offers MCP over ACP, the Claude Agent SDK or Codex app-server."
            ),
        )
        .with_details(json!({ "nodeId": node, "agentId": agent, "needs": needs })),
    )
}

/// The part of a pooled session's key that keeps one effective collaboration from serving another:
/// a digest of the canonical selection (groups and grant as sets, every effective limit), so
/// equivalent selections share it and any difference, a bound included, does not.
pub fn peer_selection_key(selection: Option<&ResolvedNodeCollaboration>) -> String {
    let Some(selection) = selection else {
        return "peers:none".to_owned();
    };
    // Group names and actions are ASCII, so byte order is JavaScript's.
    let groups: BTreeSet<_> = selection.groups.iter().collect();
    let can: BTreeSet<_> = selection.can.iter().map(|action| action.as_str()).collect();
    let canonical = orrery_js::json::stringify(&json!([
        groups,
        can,
        selection.steer,
        selection.inbox_turns,
        sorted_entries(orrery_js::json::to_value(&selection.limits)),
    ]));
    format!("peers:{}", &sha256(&canonical)[..32])
}

/// `Object.entries(value).sort(…)` by key.
pub(crate) fn sorted_entries(value: Json) -> Vec<(String, Json)> {
    let Json::Object(map) = value else { return Vec::new() };
    let mut entries: Vec<_> = map.into_iter().collect();
    entries.sort_by(|(a, _), (b, _)| orrery_js::string::compare(a, b));
    entries
}
