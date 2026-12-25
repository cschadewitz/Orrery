//! Generated from packages/daemon/src/delegation/receipts.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use orrery_model::generated::model_run::{RunCollaboration, RunOrigin};

/// What a receipt is bound to; see the module comment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegationBinding {
    pub workspace_id: String,
    pub principal_id: String,
    /// The enrolled credential's id; never its secret.
    pub credential_id: String,
    /// The remote workflow every admission and fence of this delegation names.
    pub workflow_id: String,
    /// The parent run's configuration generation: where the remote and agent were resolved.
    pub config_generation: String,
    /// Digest of the enrollment record (pinned keys included): a re-enrollment is another binding.
    pub enrollment: String,
    /// Digest of the remote endpoint (destination, ports, jump, server) and the prompt variable.
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegationReceipt {
    /// Bumped by every transition; what a writer must have read to replace the receipt.
    pub revision: i64,
    /// Random, fixed when the receipt file is created and never reused: a receipt removed and
    /// made again at the same path is another instance, so a writer holding the old one can
    /// never compare equal to the new one at the same revision. Absent only on a receipt written
    /// before it existed: such a receipt is read and followed as ever, and gets a fresh instance
    /// at its first transition (under its lock), after which a holder of the old copy conflicts.
    pub instance: Option<String>,
    pub profile: String,
    pub binding: DelegationBinding,
    pub parent_run_id: String,
    pub delegation_id: String,
    pub generation: i64,
    pub key: String,
    pub state: DelegationReceiptState,
    pub remote_run_id: Option<String>,
    /// The origin this generation's admission states (#883): this daemon's
    /// workspace, the parent run and the step. Fixed when the generation is created, so every
    /// replay of its key sends the same command; absent when the remote did not list `origin` in `hello.admitFields`. A remote that stops
    /// taking it is refused the replay rather than sent a different command.
    pub origin: Option<RunOrigin>,
    /// The parent's collaboration group this generation's admission names (#376, `runs.admit`
    /// `collaboration`): fixed with the generation like `origin`, so a replay sends the same
    /// command and the session bridges the run it admitted. Absent for a step outside a group.
    pub collaboration: Option<RunCollaboration>,
    pub outcome: Option<DelegationReceiptOutcome>,
    /// A `reserved` next generation: the settled generation it would replace, restored if the
    /// reservation is backed out.
    pub previous: Option<DelegationReceiptPrevious>,
    pub updated_at: String,
}

impl Serialize for DelegationReceipt {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("revision", &self.revision)?;
        if let Some(value) = &self.instance {
            map.serialize_entry("instance", value)?;
        }
        map.serialize_entry("profile", &self.profile)?;
        map.serialize_entry("binding", &self.binding)?;
        map.serialize_entry("parentRunId", &self.parent_run_id)?;
        map.serialize_entry("delegationId", &self.delegation_id)?;
        map.serialize_entry("generation", &self.generation)?;
        map.serialize_entry("key", &self.key)?;
        map.serialize_entry("state", &self.state)?;
        if let Some(value) = &self.remote_run_id {
            map.serialize_entry("remoteRunId", value)?;
        }
        if let Some(value) = &self.origin {
            map.serialize_entry("origin", value)?;
        }
        if let Some(value) = &self.collaboration {
            map.serialize_entry("collaboration", value)?;
        }
        if let Some(value) = &self.outcome {
            map.serialize_entry("outcome", value)?;
        }
        if let Some(value) = &self.previous {
            map.serialize_entry("previous", value)?;
        }
        map.serialize_entry("updatedAt", &self.updated_at)?;
        map.end()
    }
}

impl DelegationReceipt {
    pub const VERSION: i64 = 1;
}

impl DelegationReceipt {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        revision: i64,
        profile: String,
        binding: DelegationBinding,
        parent_run_id: String,
        delegation_id: String,
        generation: i64,
        key: String,
        state: DelegationReceiptState,
        updated_at: String,
    ) -> Self {
        Self {
            revision,
            instance: None,
            profile,
            binding,
            parent_run_id,
            delegation_id,
            generation,
            key,
            state,
            remote_run_id: None,
            origin: None,
            collaboration: None,
            outcome: None,
            previous: None,
            updated_at,
        }
    }
}

orrery_schema::string_enum! {
    pub enum DelegationReceiptState {
        Reserved = "reserved",
        Submitting = "submitting",
        Admitted = "admitted",
        CancelPending = "cancel-pending",
        Settled = "settled",
    }
}

orrery_schema::string_enum! {
    pub enum DelegationReceiptOutcome {
        Succeeded = "succeeded",
        Failed = "failed",
        Cancelled = "cancelled",
        NeverAdmitted = "never-admitted",
    }
}

/// A `reserved` next generation: the settled generation it would replace, restored if the
/// reservation is backed out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegationReceiptPrevious {
    pub generation: i64,
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_run_id: Option<String>,
    pub outcome: DelegationReceiptPreviousOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<RunOrigin>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collaboration: Option<RunCollaboration>,
}

impl DelegationReceiptPrevious {
    /// The fields without a default. The others have theirs.
    pub fn new(generation: i64, key: String, outcome: DelegationReceiptPreviousOutcome) -> Self {
        Self {
            generation,
            key,
            remote_run_id: None,
            outcome,
            origin: None,
            collaboration: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum DelegationReceiptPreviousOutcome {
        Succeeded = "succeeded",
        Failed = "failed",
        Cancelled = "cancelled",
        NeverAdmitted = "never-admitted",
    }
}

/// `DelegationBindingSchema`
pub static DELEGATION_BINDING_SCHEMA: Schema = Schema::at(&super::GRAPH, 2);
/// `DelegationReceiptSchema`
pub static DELEGATION_RECEIPT_SCHEMA: Schema = Schema::at(&super::GRAPH, 14);
orrery_schema::parsed!(DelegationBinding, DELEGATION_BINDING_SCHEMA);
orrery_schema::parsed!(DelegationReceipt, DELEGATION_RECEIPT_SCHEMA);
