//! Generated from packages/engine/src/admission-execution.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use orrery_model::generated::model_run::{RunCollaboration, RunCoordinator, RunOrigin};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub id: String,
    pub version: String,
    pub revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmissionExecutionBinding {
    pub kind: AdmissionExecutionBindingKind,
    pub admission_id: String,
    pub run_id: String,
    pub workspace_id: String,
    pub actor: AdmissionExecutionBindingActor,
    pub generation_id: String,
    pub workflow: Identity,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<RunOrigin>,
    /// The coordinator thread and action admission recorded (#1893); the root must record the same.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator: Option<RunCoordinator>,
    /// The parent's collaboration group admission recorded (#376); the root must record the same.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collaboration: Option<RunCollaboration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    /// The object admission pinned for `gitRef` (#883); the root's workspace must record it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_ref_object: Option<String>,
}

impl AdmissionExecutionBinding {
    /// The fields without a default. The others have theirs.
    pub fn new(
        kind: AdmissionExecutionBindingKind,
        admission_id: String,
        run_id: String,
        workspace_id: String,
        actor: AdmissionExecutionBindingActor,
        generation_id: String,
        workflow: Identity,
    ) -> Self {
        Self {
            kind,
            admission_id,
            run_id,
            workspace_id,
            actor,
            generation_id,
            workflow,
            request_id: None,
            work_item_id: None,
            origin: None,
            coordinator: None,
            collaboration: None,
            git_ref: None,
            git_ref_object: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Evidence {
    pub event_id: String,
    pub event_seq: i64,
    pub execution_payload_ref: String,
    pub event_digest: String,
    pub payload_digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmissionExecutionPolicy {
    pub binding: AdmissionExecutionBinding,
    pub generation_digest: String,
    pub creation: Evidence,
}

impl Serialize for AdmissionExecutionPolicy {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schemaVersion", &1)?;
        map.serialize_entry("mode", "bounded-first-attachment")?;
        map.serialize_entry("binding", &self.binding)?;
        map.serialize_entry("generationDigest", &self.generation_digest)?;
        map.serialize_entry("creation", &self.creation)?;
        map.end()
    }
}

impl AdmissionExecutionPolicy {
    pub const SCHEMA_VERSION: i64 = 1;
    pub const MODE: &'static str = "bounded-first-attachment";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attempt {
    pub run_id: String,
    pub attempt_id: String,
    pub policy_digest: String,
}

impl Serialize for Attempt {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schemaVersion", &1)?;
        map.serialize_entry("kind", "admission-first-attempt")?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("attemptId", &self.attempt_id)?;
        map.serialize_entry("policyDigest", &self.policy_digest)?;
        map.end()
    }
}

impl Attempt {
    pub const SCHEMA_VERSION: i64 = 1;
    pub const KIND: &'static str = "admission-first-attempt";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Start {
    pub run_id: String,
    pub attempt_digest: String,
    pub started: Evidence,
}

impl Serialize for Start {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schemaVersion", &1)?;
        map.serialize_entry("kind", "admission-first-start")?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("attemptDigest", &self.attempt_digest)?;
        map.serialize_entry("started", &self.started)?;
        map.end()
    }
}

impl Start {
    pub const SCHEMA_VERSION: i64 = 1;
    pub const KIND: &'static str = "admission-first-start";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Intent {
    pub binding: AdmissionExecutionBinding,
}

impl Serialize for Intent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("schemaVersion", &1)?;
        map.serialize_entry("kind", "admission-execution-intent")?;
        map.serialize_entry("binding", &self.binding)?;
        map.end()
    }
}

impl Intent {
    pub const SCHEMA_VERSION: i64 = 1;
    pub const KIND: &'static str = "admission-execution-intent";
}

orrery_schema::string_enum! {
    pub enum AdmissionExecutionBindingKind {
        Direct = "direct",
        Request = "request",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdmissionExecutionBindingActor {
    pub principal_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
}

impl AdmissionExecutionBindingActor {
    /// The fields without a default. The others have theirs.
    pub fn new(principal_id: String) -> Self {
        Self {
            principal_id,
            credential_id: None,
        }
    }
}

/// `IdentitySchema`
pub static IDENTITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 36);
/// `BindingSchema`
pub static BINDING_SCHEMA: Schema = Schema::at(&super::GRAPH, 43);
/// `EvidenceSchema`
pub static EVIDENCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 45);
/// `PolicySchema`
pub static POLICY_SCHEMA: Schema = Schema::at(&super::GRAPH, 47);
/// `AttemptSchema`
pub static ATTEMPT_SCHEMA: Schema = Schema::at(&super::GRAPH, 49);
/// `StartSchema`
pub static START_SCHEMA: Schema = Schema::at(&super::GRAPH, 51);
/// `IntentSchema`
pub static INTENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 53);
orrery_schema::parsed!(Identity, IDENTITY_SCHEMA);
orrery_schema::parsed!(AdmissionExecutionBinding, BINDING_SCHEMA);
orrery_schema::parsed!(Evidence, EVIDENCE_SCHEMA);
orrery_schema::parsed!(AdmissionExecutionPolicy, POLICY_SCHEMA);
orrery_schema::parsed!(Attempt, ATTEMPT_SCHEMA);
orrery_schema::parsed!(Start, START_SCHEMA);
orrery_schema::parsed!(Intent, INTENT_SCHEMA);
