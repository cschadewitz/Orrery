//! Generated from packages/protocol/src/live-input.ts by rust/schema-export. Do not edit.

use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveDecisionIdentity {
    pub instance_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub invocation_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveDecisionTarget {
    pub instance_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub invocation_id: String,
    pub run_id: String,
    pub step_run_id: String,
    pub request_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveInputView {
    pub target: LiveDecisionTarget,
    pub state: LiveInputViewState,
}

orrery_schema::string_enum! {
    pub enum LiveInputViewState {
        Pending = "pending",
        Accepting = "accepting",
        Expired = "expired",
        OwnerUnavailable = "owner-unavailable",
    }
}
