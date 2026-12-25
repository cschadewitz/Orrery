//! Generated from packages/store/src/claim-store.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkItemClaim {
    pub work_item_id: String,
    /// The run whose fan-out owns the item (the dispatching parent, not the child run).
    pub run_id: String,
    /// The branch key within that run's fan-out; a second branch for the same item is not the owner.
    pub branch: String,
    /// The step run that took the claim. Informational: a later attempt of the same node still owns it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    pub at: String,
}

impl WorkItemClaim {
    /// The fields without a default. The others have theirs.
    pub fn new(work_item_id: String, run_id: String, branch: String, at: String) -> Self {
        Self {
            work_item_id,
            run_id,
            branch,
            step_run_id: None,
            at,
        }
    }
}

/// `WorkItemClaimSchema`
pub static WORK_ITEM_CLAIM_SCHEMA: Schema = Schema::at(&super::GRAPH, 31);
orrery_schema::parsed!(WorkItemClaim, WORK_ITEM_CLAIM_SCHEMA);
