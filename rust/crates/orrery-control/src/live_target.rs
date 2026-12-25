//! The identity of a question that an agent's turn holds open, in the engine's form and the wire's.

use orrery_protocol::LiveDecisionTarget as WireTarget;
use orrery_run::live_input::{LiveDecisionIdentity, LiveDecisionTarget};

pub fn target_from_wire(target: &WireTarget) -> LiveDecisionTarget {
    LiveDecisionTarget {
        identity: LiveDecisionIdentity {
            instance_id: target.instance_id.clone(),
            session_id: target.session_id.clone(),
            turn_id: target.turn_id.clone(),
            invocation_id: target.invocation_id.clone(),
        },
        run_id: target.run_id.clone(),
        step_run_id: target.step_run_id.clone(),
        request_id: target.request_id.clone(),
    }
}

pub fn target_to_wire(target: &LiveDecisionTarget) -> WireTarget {
    let identity = &target.identity;
    WireTarget {
        instance_id: identity.instance_id.clone(),
        session_id: identity.session_id.clone(),
        turn_id: identity.turn_id.clone(),
        invocation_id: identity.invocation_id.clone(),
        run_id: target.run_id.clone(),
        step_run_id: target.step_run_id.clone(),
        request_id: target.request_id.clone(),
    }
}
