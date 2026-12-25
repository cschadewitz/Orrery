//! Peer collaboration limits (ADR 0013, "Limits"). A refusal names the limit it hit by its
//! configuration key.

use super::{PEER_LIMIT_DEFAULTS, PeerLimits, PeerLimitsInput};

/// The effective limits for one participant. The workspace's configuration (`collaboration.limits`)
/// overlays the defaults within the ceilings; a node's own settings may then only lower a limit,
/// never raise it past the workspace's.
pub fn resolve_peer_limits(workspace: Option<&PeerLimitsInput>, node: Option<&PeerLimitsInput>) -> PeerLimits {
    let none = PeerLimitsInput::default();
    let mut base = PEER_LIMIT_DEFAULTS.overlay(workspace.unwrap_or(&none), |_, value| value);
    // A shorter longest wait, stated alone, shortens the default wait with it.
    base.inbox_wait_default_ms = base.inbox_wait_default_ms.min(base.inbox_wait_max_ms);
    let mut out = base.overlay(node.unwrap_or(&none), |base, value| value.min(base));
    out.inbox_wait_default_ms = out.inbox_wait_default_ms.min(out.inbox_wait_max_ms);
    out
}
