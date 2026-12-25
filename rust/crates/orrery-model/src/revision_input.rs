//! Explicit corrective input, from packages/core/src/model/revision-input.ts. Notes and tool
//! permissions are deliberately absent from this contract.

use orrery_base::JsonObject;
use serde::{Deserialize, Serialize};

use crate::pending::{MutationActor, RevisionCapability};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevisionTarget {
    pub run_id: String,
    pub step_run_id: String,
    pub request_id: String,
    pub destination_id: String,
    pub expected_revision: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum RevisionPayload {
    Text { text: String },
    Values { values: JsonObject },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionCommand {
    pub target: RevisionTarget,
    pub payload: RevisionPayload,
    pub action_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes_revision_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RevisionState {
    Pending,
    Delivered,
    Rejected,
    Superseded,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionReceipt {
    pub revision_id: String,
    pub target: RevisionTarget,
    pub state: RevisionState,
    pub attempt_id: String,
    pub current_revision_id: String,
    pub expected_revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PendingRevisionTarget {
    pub run_id: String,
    pub revision_id: String,
    pub destination_id: String,
    pub attempt_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RevisionUnavailable {
    Delivered,
    TargetChanged,
    Cancelled,
    DeliveryUncertain,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRevisionView {
    pub target: PendingRevisionTarget,
    pub expected_revision: String,
    pub state: RevisionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<RevisionPayload>,
    /// Current allowlisted destination, visible only with protected content grants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boundary: Option<RevisionBoundaryView>,
    pub replacement_allowed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<RevisionUnavailable>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplacePendingRevisionCommand {
    pub target: PendingRevisionTarget,
    pub expected_revision: String,
    pub payload: RevisionPayload,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionBoundaryView {
    pub target: RevisionTarget,
    pub capability: RevisionCapability,
    pub destination_description: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RevisionSource {
    #[default]
    HumanRevision,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevisionProvenance {
    pub actor: MutationActor,
    pub workspace_id: String,
    pub operation_id: String,
    pub source: RevisionSource,
    pub recorded_at: String,
}
