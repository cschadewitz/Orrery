//! The types this crate takes from the crates below it, in one place.
//!
//! The stand-ins wait for SCHEMA, CORE, STORE, ACP and HOSTS to push theirs. When a real type
//! lands, delete its stand-in and re-export the real one here.

macro_rules! stand_ins {
    ($($name:ident)*) => {
        $(#[derive(Clone, Debug, PartialEq)]
        pub struct $name(pub orrery_base::Json);)*
    };
}

stand_ins! {
    AgentSelector AgentSpec Artifact ArtifactRef ArtifactSpec CapabilityScope EffectReviewDecision
    ElicitationForm EventDraft GateOption GenerationSnapshot HumanInputRequest
    MutationActor NodeDef NodeValidation OrreryEvent Request RunCheckpoint RunCollaboration
    RunCoordinator RunOrigin RunOverrides RunState RunSummary StepResult StepRun SubagentDef
    ReviewConfig RemoteDaemonSpec WorkflowDefinition WorkflowGraph
    TemplateRegistry WorkflowRegistry
    ExecutionInputs Lease Stores WorkItemClaim
    AgentRegistry OpenSessionOptions OpenSessionSubagent
}

/// Where the agents for this run do their work. A typed stand-in: the names are the ones the
/// generated type will have.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    pub host_id: String,
    pub cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root_provisioning: Option<WorkspaceRootProvisioning>,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceRootProvisioning {
    pub run_id: String,
    pub base_commit: String,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub r#ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ref_object: Option<String>,
}

/// One named ref allowed for one admission, together with the object it must name (#1852).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GitRefAllowance {
    pub r#ref: String,
    pub object: String,
}

/// The fields of a work item that this crate reads.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkItem {
    pub id: String,
    pub slug: String,
    pub repo: Option<String>,
}

/// `AgentSession`, from orrery_contracts::agents.
pub trait AgentSession {}
