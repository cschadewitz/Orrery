//! Where peers may find each other (ADR 0013). The types are generated; here is what this release
//! implements of them.

use super::{PeerScope, PeerScopeKind};

/// The scope kinds this release implements. Any other is reserved and refused.
pub const PEER_SUPPORTED_SCOPE_KINDS: &[PeerScopeKind] = &[PeerScopeKind::Run];

/// The experimental flag every peer method, tool, notification, config key and permission is
/// behind (#1853).
pub const PEER_COLLABORATION_FLAG: &str = "peer-collaboration";

/// `scope.kind`.
pub fn scope_kind(scope: &PeerScope) -> PeerScopeKind {
    match scope {
        PeerScope::Run(_) => PeerScopeKind::Run,
        PeerScope::Workspace(_) => PeerScopeKind::Workspace,
    }
}

/// `scope.scopeId`.
pub fn scope_id(scope: &PeerScope) -> &str {
    match scope {
        PeerScope::Run(scope) => &scope.scope_id,
        PeerScope::Workspace(scope) => &scope.scope_id,
    }
}

/// `scope.kind === "run" ? scope.rootRunId : undefined`.
pub fn scope_root_run_id(scope: &PeerScope) -> Option<&str> {
    match scope {
        PeerScope::Run(scope) => Some(&scope.root_run_id),
        PeerScope::Workspace(_) => None,
    }
}
