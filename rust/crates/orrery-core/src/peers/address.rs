//! Deriving peer ids and digests (ADR 0013): a scope's id from its root run, a participant's
//! address from its scope and delegation, a message's content hash, and the idempotency key the
//! tool layer derives when an agent gives none.
//!
//! Deterministic on purpose: the same inputs always give the same id, so a retried registration or
//! a replayed tool call converges on one record instead of writing two.

use std::collections::HashSet;

use orrery_base::json;
use sha2::{Digest as _, Sha256};

use crate::ids::{IdPrefix, keyed_id};
use orrery_model::{PeerArtifactRef, PeerIntent, PeerMessageKind, PeerPriority};

/// The scope of the `run` kind: one root run and every run under it.
pub fn peer_run_scope_id(root_run_id: &str) -> String {
    keyed_id(IdPrefix::PeerScope, &["run", root_run_id])
}

/// A step participant's address: stable for the step visit, because `delegation_id` is the first
/// attempt's step run id and every retry shares it.
pub fn peer_participant_id(scope_id: &str, delegation_id: &str) -> String {
    keyed_id(IdPrefix::PeerParticipant, &[scope_id, "step", delegation_id])
}

/// A principal participant's address (#1890): one per scope, principal and coordinator thread, so
/// a thread that joins again converges on its own participant, and no thread, nor any other
/// principal, can name its way into another's.
pub fn principal_peer_participant_id(scope_id: &str, principal_id: &str, thread_id: &str) -> String {
    keyed_id(
        IdPrefix::PeerParticipant,
        &[scope_id, "principal", principal_id, thread_id],
    )
}

/// A participant mirrored from a delegated remote run into its home scope (the bridge, #376).
pub fn bridged_peer_participant_id(scope_id: &str, remote_workspace_id: &str, remote_participant_id: &str) -> String {
    keyed_id(
        IdPrefix::PeerParticipant,
        &[scope_id, "bridged", remote_workspace_id, remote_participant_id],
    )
}

/// What a message's content hash covers: everything the sender chose, nothing the service adds.
#[derive(Clone, Copy, Debug)]
pub struct PeerContent<'a> {
    pub recipients: &'a [String],
    pub kind: PeerMessageKind,
    pub priority: PeerPriority,
    pub intent: PeerIntent,
    pub body: &'a str,
    pub in_reply_to: Option<&'a str>,
    pub thread_id: Option<&'a str>,
    pub artifact_refs: &'a [PeerArtifactRef],
}

/// sha256 hex of the canonical content. Recipients are compared as a set, so the same message to
/// the same peers in another order is the same content; artifact references keep their order.
pub fn peer_content_hash(content: &PeerContent<'_>) -> String {
    let mut seen = HashSet::new();
    let mut recipients: Vec<&String> = content.recipients.iter().filter(|id| seen.insert(*id)).collect();
    recipients.sort_by(|a, b| orrery_js::string::compare(a, b));
    let refs: Vec<_> = content
        .artifact_refs
        .iter()
        .map(|reference| json!([reference.artifact_id, reference.run_id]))
        .collect();
    let canonical = orrery_js::json::stringify(&json!([
        recipients,
        content.kind.as_str(),
        content.priority.as_str(),
        content.intent.as_str(),
        content.body,
        content.in_reply_to,
        content.thread_id,
        refs,
    ]));
    hex::encode(Sha256::digest(orrery_js::string::to_utf8(&canonical).as_bytes()))
}

/// The idempotency key for a `peer_send` that names none: one per participant, generation, turn
/// and tool call, so a repeated transport call of the same tool call cannot send twice.
///
/// `tool_call_id` must be unique within its turn on every route. A route whose only id is a
/// per-connection counter can repeat it across a reconnect or a follow-up turn of the same
/// session; with `turn_id` in the derivation such a repeat in another turn is a new key, not a
/// replay of the earlier send or an idempotency conflict.
pub fn derived_peer_idempotency_key(
    participant_id: &str,
    generation: i64,
    tool_call_id: &str,
    turn_id: Option<&str>,
) -> String {
    let generation = generation.to_string();
    let mut parts = vec![participant_id, &generation, tool_call_id];
    parts.extend(turn_id);
    let joined = parts.join("\0");
    let digest = Sha256::digest(orrery_js::string::to_utf8(&joined).as_bytes());
    format!("tool-call:{}", hex::encode(digest))
}
