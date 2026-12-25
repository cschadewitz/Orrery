//! Generated from packages/engine/src/direct-admission.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

use orrery_model::generated::model_one_off::{RunOneOff, RunTurnLimit};
use orrery_model::generated::model_run::{RunCollaboration, RunCoordinator, RunOrigin};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectAdmissionCommand {
    pub workflow_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vars: Option<IndexMap<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_workflow_revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_config_generation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<RunOrigin>,
    /// The coordinator thread and action the run is admitted through (#1893): a record, never authority.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator: Option<RunCoordinator>,
    /// The parent's collaboration group a delegated run joins (#376): a record for the bridge, never authority.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collaboration: Option<RunCollaboration>,
    /// The one-off graph the run is (#2444): only with an authority that grants exactly it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub one_off: Option<RunOneOff>,
    /// The most agent turns of the run and the runs below it (#2443).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_limit: Option<RunTurnLimit>,
    /// A named git ref the run works from (#883): checked before admission, fetched at creation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    /// The object `gitRef` must name (#1852): admission ends with the final `GIT_REF_MOVED` unless
    /// the ref names exactly this object when it is checked. Only with `gitRef`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_git_ref_object: Option<String>,
    /// Launch vars protected as if declared `sensitive` (#363).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensitive_vars: Option<Vec<String>>,
    /// Values redacted wherever they appear in the run (#363).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protected_values: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fence: bool,
}

impl DirectAdmissionCommand {
    /// The fields without a default. The others have theirs.
    pub fn new(workflow_id: String) -> Self {
        Self {
            workflow_id,
            vars: None,
            workflow_version: None,
            expected_workflow_revision: None,
            expected_config_generation: None,
            request_id: None,
            work_item_id: None,
            origin: None,
            coordinator: None,
            collaboration: None,
            one_off: None,
            turn_limit: None,
            git_ref: None,
            expected_git_ref_object: None,
            sensitive_vars: None,
            protected_values: None,
            fence: false,
        }
    }
}

/// A per-admission ref allowance (#1852): one exact full ref and the full object id it must name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitRefAllowance {
    pub r#ref: String,
    pub object: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Binding {
    pub admission_id: String,
    pub run_id: String,
    pub material_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Material {
    pub command: DirectAdmissionCommand,
    pub actor: MaterialActor,
    pub workspace_id: String,
    pub generation_id: String,
    pub workflow: MaterialWorkflow,
    /// The object `command.gitRef` named when this admission checked it (#883), captured with the
    /// rest of the material: creation and recovery provision exactly it, never a later lookup.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_ref_object: Option<String>,
    /// The authority's `gitRefAllowance` (#1852) when this admission was prepared: trusted
    /// composition allowed `command.gitRef` naming exactly `command.expectedGitRefObject` for this
    /// admission alone. Both halves are recorded; creation, replay and recovery need an authority
    /// carrying the same pair. An older worker ignores the field and provisions without it, so the
    /// allowlist refuses the ref: it fails closed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_ref_allowance: Option<GitRefAllowance>,
}

impl Material {
    /// The fields without a default. The others have theirs.
    pub fn new(
        command: DirectAdmissionCommand,
        actor: MaterialActor,
        workspace_id: String,
        generation_id: String,
        workflow: MaterialWorkflow,
    ) -> Self {
        Self {
            command,
            actor,
            workspace_id,
            generation_id,
            workflow,
            git_ref_object: None,
            git_ref_allowance: None,
        }
    }
}

/// `HOOK_REFUSED` (#1940, experimental flag `hooks`): a `run.admit` gate refused the reserved run.
/// `startRun` asks the gate before it writes anything of the run, so this record is the only thing
/// written for it; its message is the refusal's fixed text, naming the gate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    pub code: RefusalCode,
    pub message: String,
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialWorkflow {
    pub id: String,
    pub version: String,
    pub revision: String,
}

orrery_schema::string_enum! {
    pub enum RefusalCode {
        GitRefMoved = "GIT_REF_MOVED",
        HookRefused = "HOOK_REFUSED",
    }
}

/// `DirectAdmissionCommandSchema`
pub static DIRECT_ADMISSION_COMMAND_SCHEMA: Schema = Schema::at(&super::GRAPH, 78);
/// `GitRefAllowanceSchema`
pub static GIT_REF_ALLOWANCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 80);
/// `BindingSchema`
pub static BINDING_SCHEMA: Schema = Schema::at(&super::GRAPH, 81);
/// `MaterialSchema`
pub static MATERIAL_SCHEMA: Schema = Schema::at(&super::GRAPH, 84);
/// `RefusalSchema`
pub static REFUSAL_SCHEMA: Schema = Schema::at(&super::GRAPH, 86);
orrery_schema::parsed!(DirectAdmissionCommand, DIRECT_ADMISSION_COMMAND_SCHEMA);
orrery_schema::parsed!(GitRefAllowance, GIT_REF_ALLOWANCE_SCHEMA);
orrery_schema::parsed!(Binding, BINDING_SCHEMA);
orrery_schema::parsed!(Material, MATERIAL_SCHEMA);
orrery_schema::parsed!(Refusal, REFUSAL_SCHEMA);
