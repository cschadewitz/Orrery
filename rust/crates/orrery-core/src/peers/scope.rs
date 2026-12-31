//! Where peers may find each other (ADR 0013).

use orrery_model::PeerScope;

/// `scope.kind === "run" ? scope.rootRunId : undefined`.
pub fn scope_root_run_id(scope: &PeerScope) -> Option<&str> {
    match scope {
        PeerScope::Run(scope) => Some(&scope.root_run_id),
        PeerScope::Workspace(_) => None,
    }
}
