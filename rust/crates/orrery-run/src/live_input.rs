//! Answering a question while the agent's turn waits, from packages/engine/src/live-input.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Result, Subscription, Work};

use crate::model::{EventDraft, MutationActor, OrreryEvent};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LiveDecisionIdentity {
    pub instance_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub invocation_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LiveDecisionTarget {
    pub identity: LiveDecisionIdentity,
    pub run_id: String,
    pub step_run_id: String,
    pub request_id: String,
}

/// The run that owns a waiting callback.
#[async_trait(?Send)]
pub trait LiveInputOwner {
    async fn with_ownership(&self, operation: Work<'_>) -> Result<()>;
    async fn emit_owned(&self, event: EventDraft) -> Result<OrreryEvent>;
}

#[derive(Clone)]
pub struct LiveInputBinding {
    pub identity: LiveDecisionIdentity,
    pub signal: AbortSignal,
    pub owner: Rc<dyn LiveInputOwner>,
}

#[derive(Clone, Debug)]
pub struct ExecutionResumeOrigin {
    pub root_id: String,
    pub workflow_id: String,
    pub request: bool,
    pub actor: MutationActor,
}

#[async_trait(?Send)]
pub trait ExecutionResumeAuthority {
    fn actor(&self) -> &MutationActor;
    async fn authorize(&self, origin: &ExecutionResumeOrigin) -> Result<()>;
}

#[async_trait(?Send)]
pub trait LiveAnswerAuthority {
    fn actor(&self) -> &MutationActor;
    async fn authorize(&self, target: &LiveDecisionTarget, standing: bool) -> Result<()>;
}

#[derive(Clone, Debug)]
pub struct LiveAnswer {
    pub target: LiveDecisionTarget,
    pub option_id: String,
    pub note: Option<String>,
    pub standing: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveInputState {
    Pending,
    Accepting,
    Expired,
    OwnerUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionActivityReason {
    Execution,
    Callback,
    Renewal,
    Dispatch,
    Continuation,
    Recovery,
}

/// Counts what keeps the daemon busy. The subscription ends the activity.
pub trait ExecutionActivity {
    fn enter(&self, reason: ExecutionActivityReason, new_admission: bool) -> Result<Subscription>;
}
