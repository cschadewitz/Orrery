//! A peer participant (ADR 0013): one step visit that joins a collaboration group, with an address
//! that survives a retry or a replaced session and a generation that tells the current attempt from
//! a stale one.
//!
//! Authority never comes from anything here. A participant's identity is its binding, which the
//! engine verifies for every call; `attempt`, `label` and `role` are attributes for people to read.

use super::{PeerBinding, PeerDeliveryMode, PeerParticipant};

/// `PeerBinding["kind"]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PeerBindingKind {
    Step,
    Principal,
}

impl PeerBindingKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PeerBindingKind::Step => "step",
            PeerBindingKind::Principal => "principal",
        }
    }
}

/// The binding kinds this release implements. Any other is reserved and refused.
pub const PEER_SUPPORTED_BINDING_KINDS: &[PeerBindingKind] = &[PeerBindingKind::Step, PeerBindingKind::Principal];

pub const PEER_SUPPORTED_DELIVERY_MODES: &[PeerDeliveryMode] = &[
    PeerDeliveryMode::Tools,
    PeerDeliveryMode::Checkpoint,
    PeerDeliveryMode::None,
    PeerDeliveryMode::Pull,
];

/// `binding.kind`.
pub fn binding_kind(binding: &PeerBinding) -> PeerBindingKind {
    match binding {
        PeerBinding::Step(_) => PeerBindingKind::Step,
        PeerBinding::Principal(_) => PeerBindingKind::Principal,
    }
}

/// `participant.binding.kind === "principal"`.
pub fn is_principal(participant: &PeerParticipant) -> bool {
    binding_kind(&participant.binding) == PeerBindingKind::Principal
}

/// `participant.binding.kind === "step" ? participant.binding.runId : undefined`.
pub fn step_run_of(participant: &PeerParticipant) -> Option<&str> {
    match &participant.binding {
        PeerBinding::Step(step) => Some(&step.run_id),
        PeerBinding::Principal(_) => None,
    }
}
