//! The live, in-memory view of one run while the orchestrator is executing it, from
//! packages/engine/src/run-context.ts.
//!
//! It owns the projected run state, appends events (keeping the projection in sync), and builds the
//! expression and template context that conditions and prompts are evaluated against.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use futures_util::future::{try_join_all, try_join3};
use indexmap::{IndexMap, IndexSet};
use memchr::memmem;
use orrery_base::{
    AbortController, Clock, ErrorCode, Json, JsonObject, LocalBoxFuture, Logger, OrreryError, Promise, Result, Work,
    caught, json,
};
use orrery_core::events::{apply_event, latest_step_for_node, reduce_run};
use orrery_core::is_terminal_status;
use orrery_core::workflow::launch_work_item_problem;
use orrery_js::{json as js, string};
use orrery_model::Run;
use orrery_model::media_types::is_binary_media_type;
use orrery_store::{
    EventRange, ExecutionSensitivity, execution_events, protected_needles, redact_execution_value, unavailable,
};

use crate::binary_artifact::describe_binary_artifact;
use crate::execution_inputs::execution_logger;
use crate::generation::GenerationMaterial;
use crate::live_input::LiveInputOwner;
use crate::model::{
    Artifact, EventDraft, ExecutionInputs, ExecutionInputsTurnLimit, Lease, MutationActor, OrreryEvent,
    OrreryEventPayload, OrreryEventType, Request, RunState, Stores, WorkItem, WorkflowDefinition, Workspace,
};
use crate::step::ResolvedArtifact;

/// Container steps whose children are fan-out branches, not a sequence (both run on `FanOut`). A
/// branch that starts after another finished (a concurrency limit, `dependsOn`, a later plan wave)
/// did not follow on from it, so it never sees that branch's artifacts.
const FAN_OUT_STEPS: [&str; 2] = ["parallel", "custom:plan-dispatch"];

/// Events that change what a fan-out step knows about its branches, and so about its work items.
fn is_branch_event(event: OrreryEventType) -> bool {
    matches!(
        event,
        OrreryEventType::ChildSpawned | OrreryEventType::ChildFinished | OrreryEventType::BranchSkipped
    )
}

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
    /// Loads another run's state (parents, children). The orchestrator provides it.
    pub load_state: LoadState,
    pub work_items: Rc<dyn WorkItemProjectionSink>,
}

/// What this run must keep out of its log and its lines. The run's logger shares it.
#[derive(Default)]
struct Protected {
    inputs: RefCell<Option<ExecutionInputs>>,
    /// Secret values (#336) read for sessions this interpreter opened, its child runs' included.
    /// Memory only: they redact events and logs as they are written and are never stored, so a
    /// resumed interpreter knows only the values its own sessions read again.
    runtime: RefCell<IndexSet<String>>,
}

impl Protected {
    /// `redactionInputs()?.secrets`, empty where that is undefined.
    fn secrets(&self) -> Vec<Json> {
        let inputs = self.inputs.borrow();
        let recorded = inputs.iter().flat_map(|inputs| &inputs.secrets).cloned();
        recorded.chain(self.runtime_secrets()).collect()
    }

    fn runtime_secrets(&self) -> Vec<Json> {
        self.runtime.borrow().iter().cloned().map(Json::String).collect()
    }
}

/// A run being driven here. State is folded from its events; every write goes through the run's
/// lease.
pub struct RunContext {
    pub id: String,
    pub definition: Arc<WorkflowDefinition>,
    /// The run with its protected values. Borrow it for a statement, never across an `.await`.
    pub state: RefCell<RunState>,
    pub abort: AbortController,
    /// Set when this interpreter's run lease was taken away (#267). The abort that follows is *not*
    /// an operator's cancel: the log belongs to whoever holds the lease now, so the interpreter
    /// stops without appending anything to it, no `step.cancelled`, no `run.cancelled`. Only the
    /// orchestrator's lease heartbeat sets this.
    pub lease_lost: Cell<bool>,
    /// Whether its interpreter has begun to drive it. Until then the run is only being prepared, which
    /// may still be refused with nothing written, so an abort alone would not end it (#2665).
    pub driven: Cell<bool>,
    /// Why this process stopped driving a run it still held (#2597): the authority that started it
    /// ended while an agent's question was open. Set together with `lease_lost`, so the interpreter
    /// unwinds without a further write and the run stays recoverable, as after a lost lease.
    interrupted: RefCell<Option<OrreryError>>,
    /// Set when this process is stopping (#2597). Nothing more is written: whatever the interpreter
    /// was about to record waits for ever, never while it holds the lease, so the log ends where it
    /// would after a kill, and work that a remote daemon does for this run is left alone for the next
    /// attach.
    pub halted: Cell<bool>,
    /// Verified actor of an explicit cancellation while this context is live.
    pub cancel_actor: RefCell<Option<MutationActor>>,
    /// The keyed command (#474) of the winning cancellation, recorded on its `run.cancelled`.
    pub cancel_command_id: RefCell<Option<String>>,
    /// Installed by the interpreter before any execution write.
    pub lease: RefCell<Option<Lease>>,
    /// The configuration this run was admitted under. The interpreter sets it when it takes the run.
    pub generation: RefCell<Option<Rc<GenerationMaterial>>>,
    deps: RunContextDeps,
    public_projection: RefCell<RunState>,
    /// See `hide_vars`: each name with its place among the vars that were there.
    hidden_vars: RefCell<Vec<(usize, String)>>,
    protected: Rc<Protected>,
    /// Sensitivity promotions from parallel children run one after another.
    sensitivity_update: tokio::sync::Mutex<()>,
    /// Artifact bodies by content hash. Blobs are content-addressed and therefore immutable, and
    /// `eval_context` runs for every render, condition, route and input resolution; without this
    /// each of those re-reads every visible artifact from disk.
    content_by_hash: Rc<RefCell<IndexMap<String, Promise<Result<String>>>>>,
    /// The pictures and audio this run's log names (#2536), as hash and size: what its limit counts.
    pub media: RefCell<IndexMap<String, i64>>,
    /// The writes of such bytes under way, by hash: whether each stored them.
    pub media_writes: RefCell<HashMap<String, Promise<bool>>>,
    /// Records begun from a callback that cannot wait for them (`emit_detached`), still being written.
    detached: RefCell<Vec<Promise<()>>>,
}

impl RunContext {
    pub async fn load(id: &str, definition: Arc<WorkflowDefinition>, deps: RunContextDeps) -> Result<Rc<RunContext>> {
        let events = deps.stores.events.read(id).await?;
        let Some(first) = events.first() else {
            return Err(OrreryError::new(
                ErrorCode::RunNotFound,
                format!("run {id} has no events"),
            ));
        };
        let inputs = deps.stores.execution.get_inputs(id).await?;
        let stored =
            matches!(&first.payload, OrreryEventPayload::RunCreated(created) if created.execution_inputs_stored);
        if stored && inputs.is_none() {
            return Err(unavailable());
        }
        let ours = |inputs: &ExecutionInputs| {
            inputs.workflow_id == definition.id && inputs.workflow_version == definition.version
        };
        if !inputs.as_ref().is_none_or(ours) {
            return Err(unavailable());
        }
        let mut authoritative = execution_events(events.clone(), &*deps.stores.execution).await?;
        if let (Some(inputs), Some(first)) = (&inputs, authoritative.first_mut())
            && let OrreryEventPayload::RunCreated(created) = &mut first.payload
        {
            created.vars = inputs.vars.clone();
        }
        let state = reduce_run(&authoritative)?;
        let public_projection = reduce_run(&events)?;
        let updates = events.iter().filter_map(|event| match &event.payload {
            OrreryEventPayload::AgentUpdate(said) => said.update.media.as_ref(),
            _ => None,
        });
        let media = updates.flatten().map(|media| (media.content_hash.clone(), media.size));
        let media = media.collect();
        Ok(Rc::new(RunContext {
            id: id.to_owned(),
            definition,
            state: RefCell::new(state),
            abort: AbortController::new(),
            lease_lost: Cell::new(false),
            driven: Cell::new(false),
            interrupted: RefCell::default(),
            halted: Cell::new(false),
            cancel_actor: RefCell::default(),
            cancel_command_id: RefCell::default(),
            lease: RefCell::default(),
            generation: RefCell::default(),
            deps,
            public_projection: RefCell::new(public_projection),
            hidden_vars: RefCell::default(),
            protected: Rc::new(Protected {
                inputs: RefCell::new(inputs),
                runtime: RefCell::default(),
            }),
            sensitivity_update: tokio::sync::Mutex::default(),
            content_by_hash: Rc::default(),
            media: RefCell::new(media),
            media_writes: RefCell::default(),
            detached: RefCell::default(),
        }))
    }

    /// The run as anyone may see it: a public reader must never receive the interpreter's private
    /// vars or event payloads.
    pub fn public_state(&self) -> RunState {
        self.public_projection.borrow().clone()
    }

    pub fn workspace(&self) -> Workspace {
        self.state.borrow().run.workspace.clone()
    }

    /// The daemon's logger with this run's protected values redacted.
    pub fn logger(&self) -> Rc<dyn Logger> {
        let protected = self.protected.clone();
        execution_logger(self.deps.logger.clone(), Rc::new(move || protected.secrets()))
    }

    pub fn stores(&self) -> &Rc<Stores> {
        &self.deps.stores
    }

    /// The turn limit this run was admitted with or inherited (#2443).
    pub fn turn_limit(&self) -> Option<ExecutionInputsTurnLimit> {
        self.protected.inputs.borrow().as_ref()?.turn_limit.clone()
    }

    /// Remember secret values a session of this run read, so nothing written later carries them.
    pub fn add_runtime_secrets(&self, values: impl IntoIterator<Item = String>) {
        let values = values.into_iter().filter(|value| !value.is_empty());
        self.protected.runtime.borrow_mut().extend(values);
    }

    /// `value` with every runtime secret value replaced by `[REDACTED]`; the TypeScript's default
    /// leaves keys as they are. For writes that do not go through `emit_owned`: artifact bodies,
    /// their metadata, and what planning derives from them.
    pub fn redact_runtime_secrets(&self, value: Json, redact_keys: bool) -> Json {
        let secrets = self.protected.runtime_secrets();
        if secrets.is_empty() {
            return value;
        }
        redact_execution_value(&value, &secrets, redact_keys)
    }

    /// `redact_runtime_secrets` for a text.
    pub fn redact_runtime_text(&self, text: String) -> String {
        match self.redact_runtime_secrets(Json::String(text), false) {
            Json::String(text) => text,
            // A text is redacted to a text.
            _ => String::new(),
        }
    }

    /// Whether `bytes` hold a runtime secret value (#2535), for a binary body, which cannot have one
    /// taken out. Each value `redact_runtime_secrets` knows is looked for as its raw UTF-8 bytes. Only
    /// that is found: a value the file holds encoded (compressed as in most PDF and PNG streams,
    /// base64, UTF-16) or in pieces is not.
    pub fn holds_runtime_secret(&self, bytes: &[u8]) -> bool {
        let secrets = self.protected.runtime.borrow();
        let mut secrets = secrets.iter().map(|value| string::to_utf8(value));
        secrets.any(|value| memmem::find(bytes, value.as_bytes()).is_some())
    }

    /// `value` with every secret this run knows redacted, keys included: the values its sessions
    /// resolved and its sensitive inputs, as the run's log and logger redact them. For records kept
    /// outside the log, such as tool-call telemetry (#1000).
    pub fn redact_secrets(&self, value: Json) -> Json {
        let secrets = self.protected.secrets();
        if secrets.is_empty() {
            return value;
        }
        redact_execution_value(&value, &secrets, true)
    }

    /// Whether `text` holds any value this run keeps protected: what redaction would replace (#363).
    pub fn holds_protected_value(&self, text: &str) -> bool {
        let secrets = self.protected.secrets();
        let text = Json::String(text.to_owned());
        !secrets.is_empty() && redact_execution_value(&text, &secrets, false) != text
    }

    /// Whether `bytes` hold a value this run keeps protected, as UTF-8 text (#2536). Values shorter than four
    /// bytes are not looked for: bytes of a picture match those by chance.
    pub fn holds_protected_bytes(&self, bytes: &[u8]) -> bool {
        let needles = protected_needles(&self.protected.secrets());
        let mut needles = needles.iter().map(|needle| string::to_utf8(needle));
        needles.any(|needle| needle.len() >= 4 && memmem::find(bytes, needle.as_bytes()).is_some())
    }

    /// The protected values that occur in `text`, as redaction matches them (#363): what a worker
    /// that is handed `text` must redact on its own surfaces. Longest first; never logged or stored.
    pub fn protected_values_in(&self, text: &str) -> Vec<String> {
        let secrets = self.protected.secrets();
        if secrets.is_empty() {
            return Vec::new();
        }
        let mut needles = protected_needles(&secrets);
        needles.retain(|needle| text.contains(needle.as_str()));
        needles
    }

    /// A launch var as the launch recorded it in the private execution store (#363): the exact value
    /// admission checked, never the run's working vars, which steps may change later. `None` when
    /// the launch recorded no such var, or no record at all.
    pub fn launch_var(&self, name: &str) -> Option<Json> {
        let inputs = self.protected.inputs.borrow();
        inputs.as_ref()?.vars.get(name).cloned()
    }

    /// Whether the var `name` is kept out of the run's public record.
    pub fn is_sensitive(&self, name: &str) -> bool {
        let inputs = self.protected.inputs.borrow();
        inputs
            .as_ref()
            .is_some_and(|inputs| inputs.sensitive_names.iter().any(|known| known == name))
    }

    /// Promote before any exact child result returns; immutable admission vars are never rewritten.
    pub async fn inherit_sensitivity(&self, child: &ExecutionInputs) -> Result<()> {
        let _turn = self.sensitivity_update.lock().await;
        self.with_ownership(async || self.inherit_sensitivity_owned(child).await)
            .await
    }

    /// The caller already holds this context's mutation fence; never nest `with_ownership`.
    pub async fn inherit_sensitivity_owned(&self, child: &ExecutionInputs) -> Result<()> {
        self.assert_driving()?;
        let execution = &self.deps.stores.execution;
        let inputs = execution.get_inputs(&self.id).await?;
        self.assert_driving()?;
        let inputs = match inputs {
            Some(inputs) => inputs,
            None => {
                let range = EventRange {
                    limit: Some(1),
                    ..EventRange::default()
                };
                let first = self.deps.stores.events.read_range(&self.id, range).await?;
                let Some(OrreryEventPayload::RunCreated(created)) = first.into_iter().next().map(|event| event.payload)
                else {
                    return Err(unavailable());
                };
                let inputs = ExecutionInputs::new(
                    Vec::new(),
                    Vec::new(),
                    self.id.clone(),
                    created.workflow_id,
                    created.workflow_version,
                    created.vars,
                );
                execution.put_inputs(inputs.clone()).await?;
                inputs
            }
        };
        let present: IndexSet<String> = inputs.secrets.iter().map(js::stringify).collect();
        let secrets: Vec<Json> = child
            .secrets
            .iter()
            .filter(|value| !present.contains(&js::stringify(value)))
            .cloned()
            .collect();
        let sensitive_names: Vec<String> = child
            .sensitive_names
            .iter()
            .filter(|name| !inputs.sensitive_names.contains(name))
            .cloned()
            .collect();
        if !secrets.is_empty() || !sensitive_names.is_empty() {
            let sensitivity = ExecutionSensitivity {
                sensitive_names,
                secrets,
            };
            execution.add_sensitivity(&self.id, sensitivity).await?;
        }
        let inputs = execution.get_inputs(&self.id).await?;
        let gone = inputs.is_none();
        *self.protected.inputs.borrow_mut() = inputs;
        if gone { Err(unavailable()) } else { Ok(()) }
    }

    /// Refuse a write this interpreter may no longer make. Asked again wherever a write is about to
    /// reach the store, not only before it queues for the lease: the run may have been stopped while
    /// the write waited its turn, or while something was prepared for it (#2597).
    fn assert_driving(&self) -> Result<()> {
        if self.halted.get() {
            let message = "the daemon is stopping; the run stays as it is and can be resumed";
            let stopping = OrreryError::new(ErrorCode::RunState, message);
            return Err(stopping.with_details(json!({ "runId": self.id })));
        }
        if let Some(interrupted) = self.interrupted() {
            return Err(interrupted);
        }
        if self.lease_lost.get() {
            return Err(self.ownership_lost());
        }
        Ok(())
    }

    /// The same for the record of something that was done while the run was driven. That its authority ended since
    /// refuses the next thing, not the evidence of this one. The lease tells whether the log is still ours.
    fn assert_recording(&self) -> Result<()> {
        if self.interrupted().is_some() && !self.halted.get() {
            return Ok(());
        }
        self.assert_driving()
    }

    /// See the field of this name: `None` for a run that is still driven, or that stopped otherwise.
    pub fn interrupted(&self) -> Option<OrreryError> {
        self.interrupted.borrow().clone()
    }

    /// `context.interrupted ??= error`, before the first run of a tree is stopped.
    pub fn mark_interrupted(&self, error: &OrreryError) {
        self.interrupted.borrow_mut().get_or_insert_with(|| error.clone());
    }

    /// Stop driving this run where it stands, without writing to its log.
    pub fn interrupt(&self, error: &OrreryError) {
        if self.lease_lost.get() {
            return;
        }
        self.mark_interrupted(error);
        self.lease_lost.set(true);
        self.abort.abort(error.message());
    }

    /// The interpreter's own write, made while holding the run's lease. Losing it aborts the run.
    ///
    /// Once this process is stopping, nothing after the write happens either: it waits for ever here,
    /// outside the lease, whether it was refused or had just been made. So a prompt whose turn record
    /// landed as the process stopped is not sent.
    pub async fn with_ownership<T>(&self, write: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
        let written = self.owned_write(write).await;
        if self.halted.get() {
            return std::future::pending().await;
        }
        let written = written?;
        self.interrupted().map_or(Ok(written), Err)
    }

    /// The same write for a caller that is not the interpreter, who is told of the stop instead of
    /// waiting.
    pub async fn owned_write<T>(&self, write: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
        self.assert_driving()?;
        self.fenced_write(Self::assert_driving, write).await
    }

    /// `write` under the run's lease, unless `may` refuses it once its turn has come.
    async fn fenced_write<T>(&self, may: fn(&Self) -> Result<()>, write: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
        let driven = async || {
            may(self)?;
            write().await
        };
        let lease = self.lease.borrow().clone();
        let written = match &lease {
            Some(lease) => orrery_store::with_ownership(&*self.deps.stores.leases, lease, driven).await,
            None => driven().await,
        };
        if let Err(error) = &written
            && !self.halted.get()
            && error.is(ErrorCode::RunLeased)
        {
            self.lease_lost.set(true);
            self.abort.abort(error.message());
        }
        written
    }

    /// Append an event under the run's lease.
    ///
    /// The future is boxed, here and below: an event is large, and a function that writes a dozen of
    /// them would hold each on its stack.
    pub fn emit(&self, event: impl Into<EventDraft>) -> LocalBoxFuture<'_, Result<OrreryEvent>> {
        let event = event.into();
        Box::pin(self.with_ownership(async || self.emit_owned(event).await))
    }

    /// `emit(event, prepare)`: `prepare` runs first, under the same lease.
    pub fn emit_prepared<'a>(
        &'a self,
        event: impl Into<EventDraft>,
        prepare: Work<'a>,
    ) -> LocalBoxFuture<'a, Result<OrreryEvent>> {
        let event = event.into();
        Box::pin(self.with_ownership(async || {
            prepare().await?;
            self.emit_owned(event).await
        }))
    }

    /// Record an event from a callback that cannot wait for the write, such as a session reporting a
    /// permission decision. A failure goes to `failed`. The write may still be waiting for the run's lease
    /// when the step's own work is over, and a run that finishes gives the lease up, so a step calls
    /// `settle_detached` before it ends: otherwise the record is refused as an obsolete write and lost
    /// (#1815). A record that was begun is still written when the run's authority ends meanwhile (`interrupt`):
    /// the agent may have gone on with what was decided.
    pub fn emit_detached(self: &Rc<Self>, event: impl Into<EventDraft>, failed: impl FnOnce(&OrreryError) + 'static) {
        let (rc, event) = (self.clone(), event.into());
        let write = Promise::start(async move {
            if let Err(error) = caught(rc.record(event)).await {
                failed(&error);
            }
        });
        let mut detached = self.detached.borrow_mut();
        detached.retain(|write| !write.is_settled());
        detached.push(write);
    }

    /// The write of `emit_detached`. As with every other one, nothing follows once this process is stopping, not
    /// even that it was refused.
    async fn record(&self, event: EventDraft) -> Result<()> {
        let written = match self.assert_driving() {
            Ok(()) => {
                let write = async || self.write(event).await.map(drop);
                Box::pin(self.fenced_write(Self::assert_recording, write)).await
            }
            refused => refused,
        };
        if self.halted.get() {
            return std::future::pending().await;
        }
        written
    }

    /// Wait until every record begun with `emit_detached` is written or has failed.
    pub async fn settle_detached(&self) {
        loop {
            self.detached.borrow_mut().retain(|write| !write.is_settled());
            let Some(write) = self.detached.borrow().last().cloned() else {
                return;
            };
            write.await;
        }
    }

    /// `emit` for a caller that already holds the lease through `with_ownership`: live answers and
    /// their standing write share one mutex.
    pub fn emit_owned(&self, event: impl Into<EventDraft>) -> LocalBoxFuture<'_, Result<OrreryEvent>> {
        Box::pin(self.append(event.into()))
    }

    /// Vars that a step set to `undefined`. An event cannot say so, and a later process sees the earlier value
    /// again; the steps and readers of this one do not, as in the TypeScript.
    pub fn hide_vars(&self, names: &[String]) {
        let mut hidden = self.hidden_vars.borrow_mut();
        for name in names {
            if hidden.iter().any(|(_, known)| known == name) {
                continue;
            }
            let vars = &mut self.state.borrow_mut().run.vars;
            let at = vars.shift_remove_full(name).map_or(vars.len(), |(at, ..)| at);
            if !self.is_sensitive(name) {
                self.public_projection.borrow_mut().run.vars.shift_remove(name);
            }
            hidden.push((at, name.clone()));
        }
    }

    /// The run's vars with those that are `undefined` now, which hold `null` here, and the names of these. A child
    /// run gets them so, and they hide its workflow's own.
    pub fn vars_with_hidden(&self) -> (IndexMap<String, Json>, Vec<String>) {
        let mut vars = self.state.borrow().run.vars.clone();
        let hidden = self.hidden_vars.borrow();
        for (at, name) in hidden.iter().rev() {
            vars.shift_insert((*at).min(vars.len()), name.clone(), Json::Null);
        }
        (vars, hidden.iter().map(|(_, name)| name.clone()).collect())
    }

    async fn append(&self, input: EventDraft) -> Result<OrreryEvent> {
        self.assert_driving()?;
        self.write(input).await
    }

    /// Append an event that the caller has just found it may write.
    async fn write(&self, mut input: EventDraft) -> Result<OrreryEvent> {
        // A secret value never reaches the log, nor the interpreter's own projection (#336). Keys
        // are structure (ids, field names), so only values are rewritten. A payload that cannot be
        // read back afterwards had a secret where the event has its structure: it is not written.
        let secrets = self.protected.runtime_secrets();
        if !secrets.is_empty() {
            let redacted = redact_execution_value(&js::to_value(&input.payload), &secrets, false);
            input.payload = OrreryEventPayload::read(input.event_type(), redacted).map_err(OrreryError::foreign)?;
        }
        let payload = input.payload.clone();
        let event = self.deps.stores.events.append(input.for_run(&self.id)).await?;
        // The returned event is public; the interpreter keeps its exact authoritative payload.
        let private = OrreryEvent {
            payload,
            ..event.clone()
        };
        apply_event(&mut self.state.borrow_mut(), &private)?;
        apply_event(&mut self.public_projection.borrow_mut(), &event)?;
        if let OrreryEventPayload::VarsSet(set) = &private.payload {
            self.hidden_vars
                .borrow_mut()
                .retain(|(_, name)| !set.vars.contains_key(name));
        }
        // A turn record is the evidence that a prompt may have been sent, and the prompt goes out
        // right after it: it must survive a crash or power loss first, or a lost record would let a
        // step that acted look as if it never had (#357). A store that cannot sync an exact event
        // cannot carry that evidence, so the prompt is not sent. The record is applied first: it is
        // in the log either way, so a failed sync never lets this attempt look undispatched. The
        // same holds for Orrery's own file executor (#703): an authorization is the evidence that a
        // file may have been read or written, and the I/O starts right after it.
        let evidence = match event.event_type() {
            OrreryEventType::AgentTurnStarted => {
                Some("this event store cannot make an agent turn durable before it is sent")
            }
            OrreryEventType::AgentFsAuthorized => {
                Some("this event store cannot make a file authorization durable before its I/O")
            }
            _ => None,
        };
        if let Some(refusal) = evidence {
            let Some(store) = self.deps.stores.events.event_sync() else {
                return Err(OrreryError::new(ErrorCode::NotSupported, refusal));
            };
            store.synchronize_event(&event).await?;
        }
        if is_branch_event(event.event_type()) {
            self.sync_work_items_owned().await?;
        }
        Ok(event)
    }

    /// Follow an event that something else appended under this context's lease, with the payload that only
    /// the interpreter may see.
    pub fn apply_published(&self, event: &OrreryEvent, payload: OrreryEventPayload) -> Result<()> {
        let private = OrreryEvent {
            payload,
            ..event.clone()
        };
        apply_event(&mut self.state.borrow_mut(), &private)?;
        apply_event(&mut self.public_projection.borrow_mut(), event)
    }

    /// Refresh the work item documents from this run's log. The documents are a cache of a
    /// projection, never an independent record, so it is always safe, and on resume necessary, to
    /// recompute them from the events alone.
    pub async fn sync_work_items(&self) -> Result<()> {
        self.with_ownership(async || self.sync_work_items_owned().await).await
    }

    async fn sync_work_items_owned(&self) -> Result<()> {
        let state = self.state.borrow().clone();
        let now = self.deps.clock.iso_now();
        self.deps
            .work_items
            .project(&self.deps.stores, &state, &now, &self.id)
            .await
    }

    pub async fn request(&self) -> Result<Option<Request>> {
        let id = self.state.borrow().run.request_id.clone();
        match id {
            Some(id) => self.deps.stores.requests.get(&id).await,
            None => Ok(None),
        }
    }

    pub async fn work_item(&self) -> Result<Option<WorkItem>> {
        let id = self.state.borrow().run.work_item_id.clone();
        match id {
            Some(id) => self.deps.stores.work_items.get(&id).await,
            None => Ok(None),
        }
    }

    async fn load_state(&self, run_id: &str) -> Result<RunState> {
        (self.deps.load_state)(run_id.to_owned()).await
    }

    /// Own artifacts, every ancestor's, every ancestor's *earlier siblings'* (with their
    /// descendants') and every descendant's, newest version per name, by name.
    ///
    /// "Earlier sibling" is another child of the same sequential container step, bound to the same
    /// work item (or, like this run, to none), that was spawned before this run and had already
    /// finished when this run was created. That is what lets loop iteration N read what iteration
    /// N-1 produced (a review-then-fix `loop` node). Fan-out branches (`parallel`,
    /// `custom:plan-dispatch`) never see each other, even when one starts after another has
    /// finished: item B's first build must not take item A's review as feedback to act on. In a
    /// plan, context from another item travels explicitly, in `vars.upstream`.
    pub async fn visible_artifacts(&self) -> Result<IndexMap<String, Artifact>> {
        let mut found = Collected::default();
        let run = {
            let state = self.state.borrow();
            found.visit(&state);
            state.run.clone()
        };
        self.collect_up(run, &mut found).await?;
        let children = child_run_ids(&self.state.borrow());
        self.collect_down(children, &mut found).await?;
        let mut by_name: IndexMap<String, Artifact> = IndexMap::new();
        for artifact in found.all {
            let newer = |current: &Artifact| {
                current.version < artifact.version
                    || (current.version == artifact.version && current.created_at < artifact.created_at)
            };
            if by_name.get(&artifact.name).is_none_or(newer) {
                by_name.insert(artifact.name.clone(), artifact);
            }
        }
        Ok(by_name)
    }

    async fn collect_up(&self, mut run: Run, found: &mut Collected) -> Result<()> {
        while let Some(parent_run_id) = run.parent_run_id.clone().filter(|id| !id.is_empty()) {
            let parent = self.load_state(&parent_run_id).await?;
            for sibling in self.earlier_siblings(&parent, &run).await? {
                if found.visit(&sibling) {
                    self.collect_down(child_run_ids(&sibling), found).await?;
                }
            }
            if !found.visit(&parent) {
                break;
            }
            run = parent.run;
        }
        Ok(())
    }

    fn collect_down<'a>(&'a self, children: Vec<String>, found: &'a mut Collected) -> LocalBoxFuture<'a, Result<()>> {
        Box::pin(async move {
            for child in children {
                let state = self.load_state(&child).await?;
                if found.visit(&state) {
                    self.collect_down(child_run_ids(&state), found).await?;
                }
            }
            Ok(())
        })
    }

    /// The children of `run`'s container step that were spawned before it and had already finished
    /// when it was created, oldest first. The spawn-order cut (`children` is in `child.spawned`
    /// order) plus the `completedAt` cut keep this independent of when it is asked: a run's set of
    /// earlier siblings never changes while it executes. A fan-out step's children have none, and a
    /// sibling bound to a different work item than `run` is never one.
    async fn earlier_siblings(&self, parent: &RunState, run: &Run) -> Result<Vec<RunState>> {
        let spawned_it = parent.steps.values().find(|step| step.child_run_ids.contains(&run.id));
        let named = || run.parent_step_run_id.as_ref().and_then(|id| parent.steps.get(id));
        let Some(step) = spawned_it.or_else(named) else {
            return Ok(Vec::new());
        };
        if FAN_OUT_STEPS.contains(&step.node_type.as_str()) {
            return Ok(Vec::new());
        }
        let mut earlier = Vec::new();
        // Everything from this run on was spawned after it.
        for link in step.children.iter().take_while(|link| link.run_id != run.id) {
            if !link.status.is_some_and(is_terminal_status) {
                continue;
            }
            let state = match self.load_state(&link.run_id).await {
                Ok(state) => state,
                Err(error) if error.is(ErrorCode::RunNotFound) => continue,
                // Missing or corrupt protected execution material is never an absent sibling.
                Err(error) => return Err(error),
            };
            let done = state.run.completed_at.as_ref().is_some_and(|at| *at <= run.created_at);
            if done && state.run.work_item_id == run.work_item_id {
                earlier.push(state);
            }
        }
        Ok(earlier)
    }

    /// Artifact body, read once per content hash for the lifetime of this context.
    ///
    /// A read that fails raises `ARTIFACT_MISSING` rather than standing in an empty string (#270):
    /// an artifact that is in the index but whose blob is gone, unreadable or truncated would
    /// otherwise render as a blank spec in a prompt and be decided on as `undefined`, and the run
    /// would "succeed" against nothing. Only successes are cached: the blob may come back (a
    /// restored store, a remounted disk), so the next render tries again instead of inheriting one
    /// bad read for the lifetime of the context.
    ///
    /// A binary artifact is described, not read (#2535): its bytes are no text for a prompt or a
    /// condition, and may be hundreds of megabytes.
    fn content(&self, artifact: &Artifact) -> Promise<Result<String>> {
        if is_binary_media_type(&artifact.media_type) {
            return Promise::resolved(Ok(describe_binary_artifact(artifact)));
        }
        if let Some(body) = self.content_by_hash.borrow().get(&artifact.content_hash) {
            return body.clone();
        }
        let artifact = artifact.clone();
        let hash = artifact.content_hash.clone();
        let artifacts = self.deps.stores.artifacts.clone();
        let cache = self.content_by_hash.clone();
        let body = Promise::spawn(async move {
            artifacts.content(&artifact.id).await.map_err(|cause| {
                cache.borrow_mut().shift_remove(&artifact.content_hash);
                let Artifact { id, name, version, .. } = &artifact;
                let message = format!(
                    "artifact '{name}' v{version} ({id}) is in the index but its body could not be read: {}",
                    cause.message()
                );
                OrreryError::new(ErrorCode::ArtifactMissing, message)
                    .with_details(json!({
                        "artifactId": id,
                        "name": name,
                        "version": version,
                        "contentHash": artifact.content_hash,
                    }))
                    .with_cause(cause)
            })
        });
        self.content_by_hash.borrow_mut().insert(hash, body.clone());
        body
    }

    pub async fn next_artifact_version(&self, name: &str) -> Result<i64> {
        let visible = self.visible_artifacts().await?;
        Ok(visible.get(name).map_or(0, |artifact| artifact.version) + 1)
    }

    /// The most recent decision choice made in this run.
    pub fn last_choice(&self) -> Option<String> {
        let state = self.state.borrow();
        let steps = state.step_order.iter().rev().filter_map(|id| state.steps.get(id));
        let mut choices = steps.filter_map(|step| step.result.as_ref()?.choice.clone());
        choices.next()
    }

    /// The object expressions and templates are evaluated against, documented in
    /// docs/DATA-MODEL.md, with `extra`'s fields over it. A field the TypeScript leaves `undefined`
    /// is not there.
    pub async fn eval_context(&self, extra: Option<JsonObject>) -> Result<JsonObject> {
        let (request, work_item, visible) =
            try_join3(self.request(), self.work_item(), self.visible_artifacts()).await?;
        let bodies = try_join_all(visible.values().map(|artifact| self.content(artifact))).await?;
        let mut artifacts = JsonObject::new();
        let mut by_kind: IndexMap<String, (String, Json)> = IndexMap::new();
        for ((name, artifact), content) in visible.into_iter().zip(bodies) {
            let (kind, created_at) = (artifact.kind.clone(), artifact.created_at.clone());
            let view = ResolvedArtifact { artifact, content }.to_json()?;
            artifacts.insert(name, view.clone());
            if by_kind.get(&kind).is_none_or(|(current, _)| *current < created_at) {
                by_kind.insert(kind, (created_at, view));
            }
        }
        let by_kind: JsonObject = by_kind.into_iter().map(|(kind, (_, view))| (kind, view)).collect();
        let (run, workspace) = {
            let state = self.state.borrow();
            (state.run.clone(), state.run.workspace.clone())
        };
        let mut steps = JsonObject::new();
        for node_id in self.definition.nodes.keys() {
            let state = self.state.borrow();
            if let Some(step) = latest_step_for_node(&state, node_id) {
                steps.insert(node_id.clone(), js::to_value(step));
            }
        }
        let declares_work_item = self.definition.inputs.contains_key("workItem");
        let context_item = match (&work_item, run.vars.get("workItem")) {
            (Some(item), _) => Some(js::to_value(item)),
            (None, Some(item)) if declares_work_item => {
                if let Some(problem) = launch_work_item_problem(item) {
                    return Err(workflow_invalid(format!("vars.workItem {problem}")));
                }
                Some(item.clone())
            }
            (None, _) => None,
        };
        if let Some(id) = run.work_item_id.as_ref().filter(|id| !id.is_empty())
            && work_item.is_none()
        {
            return Err(workflow_invalid(format!("work item {id} is missing")));
        }
        if declares_work_item && context_item.is_none() {
            return Err(workflow_invalid(
                "workflow requires workItem; use submit or pass --var workItem with slug, title and description",
            ));
        }
        let var = |name: &str| run.vars.get(name).cloned();
        let vars = Json::Object(run.vars.clone().into_iter().collect());
        let mut about = JsonObject::from_iter([
            ("id".to_owned(), json!(self.id)),
            ("workflowId".to_owned(), json!(run.workflow_id)),
            ("status".to_owned(), json!(run.status)),
        ]);
        about.extend(run.parent_run_id.map(|id| ("parentRunId".to_owned(), json!(id))));
        about.insert("vars".to_owned(), vars.clone());
        let fields = [
            ("run", Some(Json::Object(about))),
            ("vars", Some(vars)),
            ("workspace", Some(js::to_value(&workspace))),
            ("request", request.as_ref().map(js::to_value)),
            ("workItem", context_item),
            ("artifacts", Some(Json::Object(artifacts))),
            ("artifactsByKind", Some(Json::Object(by_kind))),
            ("steps", Some(Json::Object(steps))),
            ("choice", self.last_choice().map(Json::String)),
            ("iteration", var("iteration")),
            ("item", var("item")),
            ("index", var("index")),
            ("now", Some(Json::String(self.deps.clock.iso_now()))),
        ];
        let mut context: JsonObject = fields
            .into_iter()
            .filter_map(|(name, value)| Some((name.to_owned(), value?)))
            .collect();
        context.extend(extra.into_iter().flatten());
        Ok(context)
    }

    /// `ownership of run X was lost`.
    pub fn ownership_lost(&self) -> OrreryError {
        OrreryError::new(ErrorCode::RunLeased, format!("ownership of run {} was lost", self.id))
    }
}

/// The artifacts of the runs seen so far, each run once.
#[derive(Default)]
struct Collected {
    seen: IndexSet<String>,
    all: Vec<Artifact>,
}

impl Collected {
    /// Whether this run was new.
    fn visit(&mut self, state: &RunState) -> bool {
        if !self.seen.insert(state.run.id.clone()) {
            return false;
        }
        self.all.extend(state.artifacts.values().cloned());
        true
    }
}

fn child_run_ids(state: &RunState) -> Vec<String> {
    let steps = state.steps.values();
    steps.flat_map(|step| step.child_run_ids.iter().cloned()).collect()
}

fn workflow_invalid(message: impl AsRef<str>) -> OrreryError {
    OrreryError::new(ErrorCode::WorkflowInvalid, message)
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
