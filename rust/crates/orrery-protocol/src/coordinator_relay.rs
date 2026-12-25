//! The coordinator app relay's rules (#1903, protocol 2.90), from
//! packages/protocol/src/coordinator-relay.ts. The schemas and constants are generated.

use orrery_js::string;

use crate::generated::COORDINATOR_RELAY_METHODS;

/// Whether `method` is one a relay carries.
pub fn relay_carries(method: &str) -> bool {
    COORDINATOR_RELAY_METHODS.contains(&method)
}

/// The linked-daemon id of the relay to the bundled daemon serving `workspace_id`.
pub fn relay_id_for(workspace_id: &str) -> String {
    let digits = workspace_id.replace('-', "").to_lowercase();
    format!("app-{}", string::slice(&digits, 0, Some(12)))
}

/// The idempotency key the app admits a relayed start under, derived from the relay and the action
/// only: the same action asked twice (a retry, a recovered call) can never start a second run.
pub fn relay_start_key(relay: &str, action_id: &str) -> String {
    format!("coordinator-relay:{relay}:{action_id}")
}
