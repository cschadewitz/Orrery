//! The types this crate takes from the crates below it, in one place.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{ErrorCode, OrreryError, Result, json};

pub use orrery_contracts::agents::{AgentRegistry, AgentSession, OpenSessionOptions, OpenSessionSubagent};
pub use orrery_core::template::TemplateRegistry;
pub use orrery_model::{
    AgentNodeSubagents, AgentSelector, Artifact, ArtifactRef, ArtifactSpec, CapabilityScope, EffectReviewDecision,
    ElicitationForm, EventJournalCorrelation, FileRestore, GateOption, HumanInputRequest, MutationActor, NodeDef,
    OrreryConfig, OrreryConfigReview, OrreryEvent, OrreryEventInput, OrreryEventPayload, OrreryEventType,
    RemoteDaemonSpec, Request, RunActor, RunCheckpoint, RunCollaboration, RunCoordinator, RunOrigin, RunOverrides,
    RunState, RunSummary, StepResult, StepRun, WorkItem, WorkflowDefinition, WorkflowGraph, Workspace,
    WorkspaceRootProvisioning,
};
pub use orrery_store::{ExecutionInputs, Lease, Stores, WorkItemClaim};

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

/// One named ref allowed for one admission, together with the object it must name (#1852).
///
/// Waits for ADMISSION's `orrery_model::submission::GitRefAllowance`, which has the same fields.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GitRefAllowance {
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub object: String,
}

/// One thing a plugin has to say about a custom node's fields. `path` is relative to the node
/// (`.rubric`, `.questions.conflict`); `None` is the node as a whole.
///
/// Waits, like [`NodeValidation`] and [`WorkflowRegistry`], for CORE's `workflow` module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NodeIssue {
    pub path: Option<String>,
    pub message: String,
}

/// What a custom node's validator reports (#308).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NodeValidation {
    pub errors: Vec<NodeIssue>,
    pub warnings: Vec<NodeIssue>,
}

/// Workflow definitions by id, in the order they were registered.
#[derive(Clone, Debug, Default)]
pub struct WorkflowRegistry {
    defs: IndexMap<String, Rc<WorkflowDefinition>>,
}

impl WorkflowRegistry {
    pub fn register(&mut self, def: Rc<WorkflowDefinition>) -> &mut Self {
        self.defs.insert(def.id.clone(), def);
        self
    }

    pub fn has(&self, id: &str) -> bool {
        self.defs.contains_key(id)
    }

    pub fn get(&self, id: &str) -> Result<&Rc<WorkflowDefinition>> {
        self.defs.get(id).ok_or_else(|| {
            let known: Vec<&String> = self.defs.keys().collect();
            OrreryError::new(ErrorCode::WorkflowNotFound, format!("workflow '{id}' not registered"))
                .with_details(json!({ "known": known }))
        })
    }

    pub fn list(&self) -> impl Iterator<Item = &Rc<WorkflowDefinition>> {
        self.defs.values()
    }
}

/// `publicActor`: the public form of a verified actor (#365), its principal id only. The credential
/// that authenticated the call stays in the sealed execution record, where resume and admission
/// checks need it; a reader of the public log learns who, never which credential.
///
/// Waits for CORE's `events` module.
pub fn public_actor(actor: &MutationActor) -> RunActor {
    RunActor {
        principal_id: actor.principal_id.clone(),
        via: actor.via.clone(),
    }
}
