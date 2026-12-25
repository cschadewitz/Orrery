//! Peer collaboration limits (ADR 0013, "Limits"). A refusal names the limit it hit by its
//! configuration key.

use orrery_model::{PEER_LIMIT_CEILINGS, PEER_LIMIT_DEFAULTS, PeerLimitsInput};
use serde::{Deserialize, Serialize};

macro_rules! limits {
    ($($field:ident),+ $(,)?) => {
        /// Every limit, settled.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub struct PeerLimits { $(pub $field: i64),+ }

        impl PeerLimits {
            pub const DEFAULTS: PeerLimits = PeerLimits { $($field: PEER_LIMIT_DEFAULTS.$field),+ };
            pub const CEILINGS: PeerLimits = PeerLimits { $($field: PEER_LIMIT_CEILINGS.$field),+ };

            /// Every limit of `self` replaced by what `with` makes of it and the same one of `input`.
            fn overlay(&self, input: &PeerLimitsInput, with: impl Fn(i64, i64) -> i64) -> PeerLimits {
                PeerLimits { $($field: input.$field.map_or(self.$field, |value| with(self.$field, value))),+ }
            }
        }
    };
}
limits! {
    ttl_ms, max_body_bytes, max_artifact_refs, mailbox_depth, sends_per_minute, max_fan_out, max_delivery_attempts, max_messages_per_scope, claim_ttl_ms, idempotency_retention_ms, inbox_wait_default_ms, inbox_wait_max_ms, max_batch_messages, max_batch_bytes, inbox_turns, steers_per_step, steers_per_minute,
}

/// The effective limits for one participant. The workspace's configuration (`collaboration.limits`)
/// overlays the defaults within the ceilings; a node's own settings may then only lower a limit,
/// never raise it past the workspace's.
pub fn resolve_peer_limits(workspace: Option<&PeerLimitsInput>, node: Option<&PeerLimitsInput>) -> PeerLimits {
    let none = PeerLimitsInput::default();
    let mut base = PeerLimits::DEFAULTS.overlay(workspace.unwrap_or(&none), |_, value| value);
    // A shorter longest wait, stated alone, shortens the default wait with it.
    base.inbox_wait_default_ms = base.inbox_wait_default_ms.min(base.inbox_wait_max_ms);
    let mut out = base.overlay(node.unwrap_or(&none), |base, value| value.min(base));
    out.inbox_wait_default_ms = out.inbox_wait_default_ms.min(out.inbox_wait_max_ms);
    out
}
