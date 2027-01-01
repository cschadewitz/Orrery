//! Generated from packages/engine/src/checkpoint-admission.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointAdmissionCommand {
    /// The failed run to recover.
    pub run_id: String,
    /// The checkpoint: a step run id, or a node id that names exactly one. The latest usable one when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<String>,
}

impl CheckpointAdmissionCommand {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String) -> Self {
        Self {
            run_id,
            checkpoint: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Binding {
    pub admission_id: String,
    pub run_id: String,
    pub material_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub id: String,
    pub version: String,
    pub revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Material {
    pub command: CheckpointAdmissionCommand,
    pub actor: MaterialActor,
    pub workspace_id: String,
    pub generation_id: String,
    pub workflow: Identity,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
}

impl Material {
    /// The fields without a default. The others have theirs.
    pub fn new(
        command: CheckpointAdmissionCommand,
        actor: MaterialActor,
        workspace_id: String,
        generation_id: String,
        workflow: Identity,
    ) -> Self {
        Self {
            command,
            actor,
            workspace_id,
            generation_id,
            workflow,
            request_id: None,
            work_item_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaterialActor {
    pub principal_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
}

impl MaterialActor {
    /// The fields without a default. The others have theirs.
    pub fn new(principal_id: String) -> Self {
        Self {
            principal_id,
            credential_id: None,
        }
    }
}

/// `CheckpointAdmissionCommandSchema`
pub static CHECKPOINT_ADMISSION_COMMAND_SCHEMA: Schema = Schema::at(&super::GRAPH, 54);
/// `BindingSchema`
pub static BINDING_SCHEMA: Schema = Schema::at(&super::GRAPH, 55);
/// `IdentitySchema`
pub static IDENTITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 56);
/// `MaterialSchema`
pub static MATERIAL_SCHEMA: Schema = Schema::at(&super::GRAPH, 58);
orrery_schema::parsed!(CheckpointAdmissionCommand, CHECKPOINT_ADMISSION_COMMAND_SCHEMA);
orrery_schema::parsed!(Binding, BINDING_SCHEMA);
orrery_schema::parsed!(Identity, IDENTITY_SCHEMA);
orrery_schema::parsed!(Material, MATERIAL_SCHEMA);
