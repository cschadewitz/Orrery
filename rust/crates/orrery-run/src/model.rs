//! The types this crate takes from the crates below it, in one place.

pub use orrery_contracts::agents::{AgentRegistry, AgentSession, OpenSessionOptions, OpenSessionSubagent};
pub use orrery_core::events::public_actor;
pub use orrery_core::template::TemplateRegistry;
pub use orrery_core::workflow::{NodeIssue, NodeValidation, WorkflowRegistry};
pub use orrery_model::submission::GitRefAllowance;
pub use orrery_model::{
    AgentNodeSubagents, AgentSelector, Artifact, ArtifactRef, ArtifactSpec, CapabilityScope, EffectReviewDecision,
    ElicitationForm, EvalTrial, EventJournalCorrelation, FileRestore, GateOption, HumanInputRequest, MutationActor,
    NodeDef, OrreryConfig, OrreryConfigReview, OrreryEvent, OrreryEventInput, OrreryEventPayload, OrreryEventType,
    RemoteDaemonSpec, Request, RunActor, RunCheckpoint, RunCollaboration, RunCoordinator, RunOneOff, RunOrigin,
    RunOverrides, RunState, RunSummary, RunTurnLimit, StepResult, StepRun, WorkItem, WorkflowCapabilityScope,
    WorkflowDefinition, WorkflowGraph, Workspace, WorkspaceRootProvisioning,
};
pub use orrery_store::{ExecutionInputs, ExecutionInputsTurnLimit, Lease, Stores, WorkItemClaim};

/// An event for a run that the reader already knows: `Omit<OrreryEventInput, "runId">`. Any payload
/// converts into one, so `rc.emit(RunPaused::new(reason))` works.
#[derive(Clone, Debug, PartialEq)]
pub struct EventDraft {
    pub payload: OrreryEventPayload,
    pub execution_payload_ref: Option<String>,
    pub journal: Option<EventJournalCorrelation>,
}

impl EventDraft {
    pub fn event_type(&self) -> OrreryEventType {
        self.payload.event_type()
    }

    pub fn for_run(self, run_id: impl Into<String>) -> OrreryEventInput {
        OrreryEventInput {
            run_id: run_id.into(),
            payload: self.payload,
            execution_payload_ref: self.execution_payload_ref,
            journal: self.journal,
        }
    }
}

impl<P: Into<OrreryEventPayload>> From<P> for EventDraft {
    fn from(payload: P) -> Self {
        EventDraft {
            payload: payload.into(),
            execution_payload_ref: None,
            journal: None,
        }
    }
}
