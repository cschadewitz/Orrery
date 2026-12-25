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
    ElicitationForm EventDraft GateOption GenerationSnapshot GitRefAllowance HumanInputRequest
    MutationActor NodeDef NodeValidation OrreryEvent Request RunCheckpoint RunCollaboration
    RunCoordinator RunOrigin RunOverrides RunState RunSummary StepResult StepRun SubagentDef
    ReviewConfig RemoteDaemonSpec WorkItem WorkflowDefinition WorkflowGraph Workspace
    TemplateRegistry WorkflowRegistry
    ExecutionInputs Lease Stores WorkItemClaim
    AgentRegistry OpenSessionOptions OpenSessionSubagent
}

/// `AgentSession`, from orrery_contracts::agents.
pub trait AgentSession {}
