//! A peer participant (ADR 0013): one step visit that joins a collaboration group, with an address
//! that survives a retry or a replaced session and a generation that tells the current attempt from
//! a stale one.
//!
//! Authority never comes from anything here. A participant's identity is its binding, which the
//! engine verifies for every call; `attempt`, `label` and `role` are attributes for people to read.

use orrery_model::{PeerBinding, PeerParticipant};

/// `participant.binding.kind === "principal"`.
pub fn is_principal(participant: &PeerParticipant) -> bool {
    matches!(participant.binding, PeerBinding::Principal(_))
}

/// `participant.binding.kind === "step" ? participant.binding.runId : undefined`.
pub fn step_run_of(participant: &PeerParticipant) -> Option<&str> {
    match &participant.binding {
        PeerBinding::Step(step) => Some(&step.run_id),
        PeerBinding::Principal(_) => None,
    }
}
