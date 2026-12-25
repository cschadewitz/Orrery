//! Generated from packages/store/src/recovery-inventory.ts by rust/schema-export. Do not edit.

use serde::Deserialize;
use serde::Serialize;

use super::recovery_manifest::{RecoveryComponent, RecoveryManifestExternal, RecoveryReference, RecoveryRootRole};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedRoot {
    pub id: String,
    pub role: RecoveryRootRole,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_identity: Option<String>,
    pub components: Vec<RecoveryComponent>,
    pub path: String,
}

impl OwnedRoot {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, role: RecoveryRootRole, components: Vec<RecoveryComponent>, path: String) -> Self {
        Self {
            id,
            role,
            expected_identity: None,
            components,
            path,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryInventoryPlan {
    pub candidate_ref: String,
    pub references: Vec<RecoveryReference>,
    pub external: Vec<RecoveryManifestExternal>,
    pub roots: Vec<OwnedRoot>,
}
