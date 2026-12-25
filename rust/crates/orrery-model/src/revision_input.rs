//! Explicit corrective input, from packages/core/src/model/revision-input.ts. Notes and tool
//! permissions are deliberately absent from this contract.

use indexmap::IndexMap;
use orrery_base::JsonObject;
use serde::{Deserialize, Serialize};

use crate::{Edge, MutationActor, NodeDef, RevisionCapability, RevisionCapabilityPayload};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevisionTarget {
    pub run_id: String,
    pub step_run_id: String,
    pub request_id: String,
    pub destination_id: String,
    pub expected_revision: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum RevisionPayload {
    Text { text: String },
    Values { values: JsonObject },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionCommand {
    pub target: RevisionTarget,
    pub payload: RevisionPayload,
    pub action_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes_revision_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RevisionState {
    Pending,
    Delivered,
    Rejected,
    Superseded,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionReceipt {
    pub revision_id: String,
    pub target: RevisionTarget,
    pub state: RevisionState,
    pub attempt_id: String,
    pub current_revision_id: String,
    pub expected_revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PendingRevisionTarget {
    pub run_id: String,
    pub revision_id: String,
    pub destination_id: String,
    pub attempt_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RevisionUnavailable {
    Delivered,
    TargetChanged,
    Cancelled,
    DeliveryUncertain,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRevisionView {
    pub target: PendingRevisionTarget,
    pub expected_revision: String,
    pub state: RevisionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<RevisionPayload>,
    /// Current allowlisted destination, visible only with protected content grants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boundary: Option<RevisionBoundaryView>,
    pub replacement_allowed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<RevisionUnavailable>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplacePendingRevisionCommand {
    pub target: PendingRevisionTarget,
    pub expected_revision: String,
    pub payload: RevisionPayload,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionBoundaryView {
    pub target: RevisionTarget,
    pub capability: RevisionCapability,
    pub destination_description: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RevisionSource {
    #[default]
    HumanRevision,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionProvenance {
    pub actor: MutationActor,
    pub workspace_id: String,
    pub operation_id: String,
    pub source: RevisionSource,
    pub recorded_at: String,
}

/// What is wrong with a node's revision declaration; each belongs at `nodes.<id>.revision`.
/// Conservative v1 routing: all outgoing conditions must be simple, distinct choice comparisons.
pub fn revision_capability_errors(
    nodes: &IndexMap<String, NodeDef>,
    edges: &[Edge],
    node_id: &str,
    capability: &RevisionCapability,
) -> Vec<&'static str> {
    let max_bytes = match &capability.payload {
        RevisionCapabilityPayload::Text(text) => text.max_bytes,
        RevisionCapabilityPayload::Values(values) => values.max_bytes,
    };
    if capability.action_id.is_empty() || capability.destination_node_id.is_empty() || !(1..=65536).contains(&max_bytes)
    {
        return vec!["invalid revision declaration"];
    }
    let mut errors = Vec::new();
    let node = nodes.get(node_id);
    let options = match node {
        Some(NodeDef::Gate(gate)) => Some(&gate.options),
        Some(NodeDef::Decision(decision)) if decision.source.kind() == "human" => Some(&decision.options),
        _ => None,
    };
    match options {
        None => errors.push("revision requires a durable human gate or decision"),
        Some(options) if !options.iter().any(|option| option.id == capability.action_id) => {
            errors.push("revision action must be an existing option");
        }
        Some(_) => {}
    }
    // Match the gate executor's fallback exactly; no automatic route can collect the explicit
    // correction required by the revision action.
    if let Some(NodeDef::Gate(gate)) = node
        && gate.auto_approve_when.is_some()
        && gate
            .auto_option
            .as_ref()
            .or(gate.options.first().map(|option| &option.id))
            == Some(&capability.action_id)
    {
        errors.push("revision action cannot be selected automatically");
    }
    if !matches!(nodes.get(&capability.destination_node_id), Some(NodeDef::Agent(_))) {
        errors.push("revision destination must be an agent in the same graph");
    }
    let mut choices: IndexMap<&str, &str> = IndexMap::new();
    for edge in edges.iter().filter(|edge| edge.from == node_id) {
        match compared_choice(edge.when.as_deref().unwrap_or_default()) {
            Some(choice) if !choices.contains_key(choice) => {
                choices.insert(choice, &edge.to);
            }
            _ => errors.push("revision branches must be unique direct choice comparisons"),
        }
    }
    if choices.get(capability.action_id.as_str()).copied() != Some(&capability.destination_node_id) {
        errors.push("revision action must directly select its declared destination");
    }
    errors
}

/// `/^\s*choice\s*==\s*(['"])([A-Za-z0-9_-]+)\1\s*$/`: the choice a condition compares with, when it
/// is only that comparison.
fn compared_choice(when: &str) -> Option<&str> {
    let rest = orrery_js::string::trim(when).strip_prefix("choice")?;
    let rest = orrery_js::string::trim_start(rest).strip_prefix("==")?;
    let rest = orrery_js::string::trim_start(rest);
    let quote = rest.chars().next().filter(|quote| matches!(quote, '\'' | '"'))?;
    let choice = rest.strip_prefix(quote)?.strip_suffix(quote)?;
    let word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-';
    (!choice.is_empty() && choice.bytes().all(word)).then_some(choice)
}
