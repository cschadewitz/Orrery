//! One run in progress, from packages/engine/src/run-context.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use orrery_base::{AbortController, Clock, Json, LocalBoxFuture, Logger, OrreryError, Result, Work};

use crate::live_input::LiveInputOwner;
use crate::model::{
    Artifact, EventDraft, ExecutionInputs, Lease, MutationActor, OrreryEvent, Request, RunState, Stores, WorkItem,
    WorkflowDefinition, Workspace,
};

/// Keeps the work items a run stands for in step with it. The plan writes them; the run only says
/// when. TypeScript: `projectWorkItems` followed by `plan.onWorkItemsProjected`.
#[async_trait(?Send)]
pub trait WorkItemProjectionSink {
    async fn project(&self, stores: &Stores, state: &RunState, now: &str, run_id: &str) -> Result<()>;
}

/// Reads another run's state: `loadState`.
pub type LoadState = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<RunState>>>;

#[derive(Clone)]
pub struct RunContextDeps {
    pub stores: Rc<Stores>,
    pub clock: Rc<dyn Clock>,
    pub logger: Rc<dyn Logger>,
    pub load_state: LoadState,
    pub work_items: Rc<dyn WorkItemProjectionSink>,
}

/// A run being driven here. State is folded from its events; every write goes through the run's
/// lease.
pub struct RunContext {
    pub id: String,
    pub definition: Rc<WorkflowDefinition>,
    /// The run with its protected values. Borrow it for a statement, never across an `.await`.
    pub state: RefCell<RunState>,
    pub abort: AbortController,
    pub lease_lost: Cell<bool>,
    pub cancel_actor: RefCell<Option<MutationActor>>,
    pub cancel_command_id: RefCell<Option<String>>,
    pub lease: RefCell<Option<Lease>>,
    deps: RunContextDeps,
    public_projection: RefCell<RunState>,
    execution_inputs: RefCell<Option<ExecutionInputs>>,
    runtime_secrets: RefCell<IndexSet<String>>,
    /// Sensitivity updates run one after another.
    sensitivity_update: tokio::sync::Mutex<()>,
}

impl RunContext {
    pub async fn load(_id: &str, _definition: Rc<WorkflowDefinition>, _deps: RunContextDeps) -> Result<Rc<RunContext>> {
        todo!("ENGINE: RunContext.load")
    }

    /// The run as anyone may see it, without protected values.
    pub fn public_state(&self) -> RunState {
        self.public_projection.borrow().clone()
    }

    /// `rc.workspace`.
    pub fn workspace(&self) -> Workspace {
        todo!("ENGINE: RunContext.workspace")
    }

    /// The daemon's logger with this run's protected values redacted.
    pub fn logger(&self) -> Rc<dyn Logger> {
        todo!("ENGINE: RunContext.logger")
    }

    pub fn stores(&self) -> &Rc<Stores> {
        &self.deps.stores
    }

    pub fn add_runtime_secrets(&self, values: impl IntoIterator<Item = String>) {
        self.runtime_secrets
            .borrow_mut()
            .extend(values.into_iter().filter(|value| !value.is_empty()));
    }

    /// `redactRuntimeSecrets(value, redactKeys)`.
    pub fn redact_runtime_secrets(&self, _value: Json, _redact_keys: bool) -> Json {
        todo!("ENGINE: RunContext.redactRuntimeSecrets")
    }

    pub fn redact_secrets(&self, _value: Json) -> Json {
        todo!("ENGINE: RunContext.redactSecrets")
    }

    pub fn holds_protected_value(&self, _text: &str) -> bool {
        todo!("ENGINE: RunContext.holdsProtectedValue")
    }

    pub fn protected_values_in(&self, _text: &str) -> Vec<String> {
        todo!("ENGINE: RunContext.protectedValuesIn")
    }

    /// A launch variable's own value, protected or not.
    pub fn launch_var(&self, _name: &str) -> Option<Json> {
        let _ = &self.execution_inputs;
        todo!("ENGINE: RunContext.launchVar")
    }

    pub async fn inherit_sensitivity(&self, _child: &ExecutionInputs) -> Result<()> {
        let _turn = self.sensitivity_update.lock().await;
        todo!("ENGINE: RunContext.inheritSensitivity")
    }

    pub async fn inherit_sensitivity_owned(&self, _child: &ExecutionInputs) -> Result<()> {
        todo!("ENGINE: RunContext.inheritSensitivityOwned")
    }

    /// Run `write` while holding the run's lease. Losing it aborts the run.
    pub async fn with_ownership<T>(&self, _write: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
        todo!("ENGINE: RunContext.withOwnership")
    }

    /// Append an event under the run's lease, after `prepare` if there is one.
    pub async fn emit(&self, _event: impl Into<EventDraft>) -> Result<OrreryEvent> {
        todo!("ENGINE: RunContext.emit")
    }

    pub async fn emit_prepared(&self, _event: EventDraft, _prepare: Work<'_>) -> Result<OrreryEvent> {
        todo!("ENGINE: RunContext.emit with prepare")
    }

    /// `emit` for a caller that already holds the lease through `with_ownership`.
    pub async fn emit_owned(&self, _event: EventDraft) -> Result<OrreryEvent> {
        todo!("ENGINE: RunContext.emitOwned")
    }

    pub async fn sync_work_items(&self) -> Result<()> {
        todo!("ENGINE: RunContext.syncWorkItems")
    }

    pub async fn request(&self) -> Result<Option<Request>> {
        todo!("ENGINE: RunContext.request")
    }

    pub async fn work_item(&self) -> Result<Option<WorkItem>> {
        todo!("ENGINE: RunContext.workItem")
    }

    /// The newest artifact of each name that this run can see, by name.
    pub async fn visible_artifacts(&self) -> Result<IndexMap<String, Artifact>> {
        todo!("ENGINE: RunContext.visibleArtifacts")
    }

    /// `ownership of run X was lost`.
    pub fn ownership_lost(&self) -> OrreryError {
        OrreryError::new("RUN_LEASED", format!("ownership of run {} was lost", self.id))
    }
}

#[async_trait(?Send)]
impl LiveInputOwner for RunContext {
    async fn with_ownership(&self, operation: Work<'_>) -> Result<()> {
        RunContext::with_ownership(self, async || operation().await).await
    }
    async fn emit_owned(&self, event: EventDraft) -> Result<OrreryEvent> {
        RunContext::emit_owned(self, event).await
    }
}
