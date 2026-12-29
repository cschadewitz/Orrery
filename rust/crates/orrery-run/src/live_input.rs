//! Tool decisions that only their owner can deliver, from packages/engine/src/live-input.ts.
//!
//! The log describes the ask; only this registry can deliver its answer to the original callback. A
//! workflow gate still parks.
//!
//! The TypeScript also has `retainOriginalDelivery` and what goes with it, for a file read service
//! that the daemon does not have.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{
    AbortListener, AbortSignal, ErrorCode, Listeners, LocalBoxFuture, OrreryError, Promise, Resolver, Result,
    Subscription, Work, carry, json,
};
use orrery_model::elicitation::parse_elicitation_answer;
use orrery_model::{HumanAnswered, HumanInputLiveIdentity};

use crate::human_input::{HumanAnswer, HumanInputKind, HumanInputPending, HumanInputPort, HumanInputQuery};
use crate::model::{EventDraft, MutationActor, OrreryEvent, RunState};

/// `LiveDecisionIdentity`.
pub type LiveDecisionIdentity = HumanInputLiveIdentity;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveDecisionTarget {
    pub identity: LiveDecisionIdentity,
    pub run_id: String,
    pub step_run_id: String,
    pub request_id: String,
}

/// The run that owns a waiting callback.
#[async_trait(?Send)]
pub trait LiveInputOwner {
    /// Uses the already-held interpreter lease, including its mutation mutex.
    async fn with_ownership(&self, operation: Work<'_>) -> Result<()>;
    /// Only called within `with_ownership`; must update both private and public projections.
    async fn emit_owned(&self, event: EventDraft) -> Result<OrreryEvent>;
}

#[derive(Clone)]
pub struct LiveInputBinding {
    pub identity: LiveDecisionIdentity,
    /// Run ownership, agent and turn lifetime and current execution authority, never UI lifetime.
    pub signal: AbortSignal,
    pub owner: Rc<dyn LiveInputOwner>,
}

/// Explicit execution attachment, distinct from one-time input-answer authority.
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
    /// Server-owned capability; rechecked inside the acquired execution lease.
    async fn authorize(&self, origin: &ExecutionResumeOrigin) -> Result<()>;
}

#[async_trait(?Send)]
pub trait LiveAnswerAuthority {
    /// Server-verified actor; not a field in the answer command.
    fn actor(&self) -> &MutationActor;
    /// Revalidate current credential, exact resource and (separately) standing-rule authority.
    async fn authorize(&self, target: &LiveDecisionTarget, standing: bool) -> Result<()>;
}

#[derive(Clone, Debug)]
pub struct LiveAnswer {
    pub target: LiveDecisionTarget,
    pub option_id: String,
    pub note: Option<String>,
    /// A live answer always means delivering to this turn; "no resume" is not supported.
    pub standing: bool,
}

/// What [`LiveHumanInput::answer`] gives once the answer is recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveAnswered {
    /// The waiting callback got the answer. False when its turn ended meanwhile.
    pub delivered: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveInputState {
    Pending,
    Accepting,
    Expired,
    OwnerUnavailable,
}

impl LiveInputState {
    pub fn as_str(self) -> &'static str {
        match self {
            LiveInputState::Pending => "pending",
            LiveInputState::Accepting => "accepting",
            LiveInputState::Expired => "expired",
            LiveInputState::OwnerUnavailable => "owner-unavailable",
        }
    }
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

/// Internal daemon activity gate: counts what keeps the daemon busy. New admission is distinct from
/// existing-work producers; no authority or grant semantics. The subscription ends the activity.
pub trait ExecutionActivity {
    fn enter(&self, reason: ExecutionActivityReason, new_admission: bool) -> Result<Subscription>;

    /// The same for every handle to one gate, and null where nobody needs to tell them apart.
    fn identity(&self) -> *const () {
        std::ptr::null()
    }
}

/// Drives a run to its end or its next pause.
pub type Execute<'a> = Box<dyn FnOnce() -> LocalBoxFuture<'a, Result<RunState>> + 'a>;

/// Daemon-owned callbacks (`OrchestratorOptions.liveInput`); execution authority lifetime is
/// independent of any UI connection. The methods with a default are optional in TypeScript.
#[async_trait(?Send)]
pub trait LiveExecution {
    fn port(&self) -> &Rc<LiveHumanInput>;
    /// Aborts when the run may no longer execute.
    fn execution_signal(&self, run_id: &str) -> AbortSignal;
    /// Whether the run was attached under a verified authority at all.
    fn execution_verified(&self, _run_id: &str) -> bool {
        true
    }
    async fn prepare_execution(&self, _run_id: &str) -> Result<()> {
        Ok(())
    }
    fn release_execution(&self, _run_id: &str) {}
    /// Run `operation` with the resuming person's authority for this run in force.
    async fn with_resume_authority(
        &self,
        _run_id: &str,
        _authority: Option<Rc<dyn ExecutionResumeAuthority>>,
        operation: Execute<'_>,
    ) -> Result<RunState> {
        operation().await
    }
}

/// The `RUN_STATE` envelope with a machine-readable lifetime reason.
fn unavailable(state: LiveInputState) -> OrreryError {
    let state = state.as_str();
    OrreryError::new(ErrorCode::RunState, format!("live permission callback is {state}"))
        .with_details(json!({ "liveInputState": state }))
}

struct Pending {
    query: Rc<HumanInputQuery>,
    binding: LiveInputBinding,
    target: LiveDecisionTarget,
    /// Someone is answering.
    accepting: Cell<bool>,
    answer: Resolver<Result<Option<String>>>,
    /// Held for as long as the question is pending.
    activity: RefCell<Option<Subscription>>,
    aborts: RefCell<Vec<AbortListener>>,
}

struct Registry {
    instance_id: String,
    pending: RefCell<IndexMap<String, Rc<Pending>>>,
    invalidations: Listeners<LiveDecisionTarget>,
    observation_incarnation: String,
    observation_counter: Cell<u64>,
    closed: Cell<bool>,
}

impl Registry {
    fn observed(&self) {
        self.observation_counter.set(self.observation_counter.get() + 1);
    }

    fn holds(&self, entry: &Rc<Pending>) -> bool {
        let pending = self.pending.borrow();
        pending
            .get(&entry.target.request_id)
            .is_some_and(|own| Rc::ptr_eq(own, entry))
    }

    fn dispose(&self, entry: &Rc<Pending>, invalidated: bool) {
        let removed = self.holds(entry);
        if removed {
            self.pending.borrow_mut().shift_remove(&entry.target.request_id);
            self.observed();
            drop(entry.activity.take());
        }
        drop(entry.aborts.take());
        // Ephemeral, owner-local state only. Lease loss cannot append an event.
        if removed && invalidated {
            self.invalidations.emit(&entry.target);
        }
    }

    fn expire(&self, entry: &Rc<Pending>) {
        self.dispose(entry, true);
        entry.answer.resolve(Ok(None));
    }

    fn state(&self, target: &LiveDecisionTarget) -> LiveInputState {
        if target.identity.instance_id != self.instance_id {
            return LiveInputState::OwnerUnavailable;
        }
        match self.pending.borrow().get(&target.request_id) {
            Some(entry) if entry.target != *target => LiveInputState::Expired,
            Some(entry) if entry.accepting.get() => LiveInputState::Accepting,
            Some(_) => LiveInputState::Pending,
            None => LiveInputState::Expired,
        }
    }
}

/// How far an answer got before it failed.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Progress {
    Checked,
    AttemptedWrite,
    Recorded,
}

pub struct LiveHumanInput {
    registry: Rc<Registry>,
    runtime_activity: RefCell<Option<Rc<dyn ExecutionActivity>>>,
}

impl LiveHumanInput {
    pub fn new(instance_id: &str) -> Result<Self> {
        if instance_id.is_empty() {
            return Err(OrreryError::new(
                ErrorCode::ConfigInvalid,
                "live inputs require a daemon boot identity",
            ));
        }
        Ok(LiveHumanInput {
            registry: Rc::new(Registry {
                instance_id: instance_id.to_owned(),
                pending: RefCell::default(),
                invalidations: Listeners::new(),
                observation_incarnation: orrery_sys::crypto::random_uuid(),
                observation_counter: Cell::new(0),
                closed: Cell::new(false),
            }),
            runtime_activity: RefCell::default(),
        })
    }

    pub fn instance_id(&self) -> &str {
        &self.registry.instance_id
    }

    pub fn set_runtime_activity(&self, activity: Rc<dyn ExecutionActivity>) {
        *self.runtime_activity.borrow_mut() = Some(activity);
    }

    pub fn pending_count(&self) -> usize {
        self.registry.pending.borrow().len()
    }

    pub fn available(&self) -> bool {
        !self.registry.closed.get()
    }

    /// Internal observation token, never execution authority or a durable event cursor.
    pub fn observation_revision(&self) -> String {
        let registry = &self.registry;
        let counter = registry.observation_counter.get().to_string();
        json!([registry.instance_id, registry.observation_incarnation, counter]).to_string()
    }

    /// Internal feed. Every recipient must be authorized for the exact run before delivery.
    pub fn on_invalidated(&self, listener: impl Fn(&LiveDecisionTarget) + 'static) -> Subscription {
        self.registry.invalidations.subscribe(listener)
    }

    /// Called only after the reader has authorized this exact input's run. No global public list.
    pub fn inspect(&self, target: &LiveDecisionTarget) -> LiveInputState {
        self.registry.state(target)
    }

    fn enter_callback(&self) -> Result<Option<Subscription>> {
        let activity = self.runtime_activity.borrow().clone();
        activity
            .map(|activity| activity.enter(ExecutionActivityReason::Callback, false))
            .transpose()
    }

    /// Record an answer and hand it to the callback that waits for it. `after_answer` writes a
    /// standing rule: it happens after durable acceptance under the very same lease.
    pub async fn answer(
        &self,
        answer: LiveAnswer,
        authority: &dyn LiveAnswerAuthority,
        after_answer: Option<Work<'_>>,
    ) -> Result<LiveAnswered> {
        let _activity = self.enter_callback()?;
        let registry = &self.registry;
        let actor = authority.actor().clone();
        authority.authorize(&answer.target, answer.standing).await?;
        let entry = registry.pending.borrow().get(&answer.target.request_id).cloned();
        let entry = match (registry.state(&answer.target), entry) {
            (LiveInputState::Pending, Some(entry)) => entry,
            (state, _) => return Err(unavailable(state)),
        };
        // An agent's question is answered with its form's content (#1133), checked against the form
        // the agent sent; anything else with one of the options it offered.
        if let Some(form) = &entry.query.elicitation {
            parse_elicitation_answer(form, &answer.option_id)?;
        } else if !entry.query.options.iter().any(|option| option.id == answer.option_id) {
            return Err(OrreryError::new(
                ErrorCode::RunState,
                "the answer is not an offered option",
            ));
        }
        if answer.standing && entry.query.kind != HumanInputKind::Permission {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "only a permission ask has a standing answer",
            ));
        }
        if answer.standing != after_answer.is_some() {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "standing answer requires its authorized writer",
            ));
        }
        // Claim before any await, so concurrent responders cannot both enter.
        entry.accepting.set(true);
        registry.observed();
        let progress = Cell::new(Progress::Checked);
        let accept = async || {
            authority.authorize(&answer.target, answer.standing).await?;
            if !registry.holds(&entry) || entry.binding.signal.aborted() {
                return Err(unavailable(LiveInputState::Expired));
            }
            progress.set(Progress::AttemptedWrite);
            let mut answered = HumanAnswered::new(
                entry.target.step_run_id.clone(),
                entry.target.request_id.clone(),
                answer.option_id.clone(),
            );
            answered.actor = Some(actor);
            let note = answer.note.as_deref().filter(|note| !note.is_empty());
            answered.note = note.map(str::to_owned);
            entry.binding.owner.emit_owned(answered.into()).await?;
            progress.set(Progress::Recorded);
            if let Some(after_answer) = after_answer
                && after_answer().await.is_err()
            {
                registry.dispose(&entry, true);
                // Tell the owning prompt, so its interpreter parks rather than retrying or executing
                // an accepted tool after a failed standing write.
                entry.answer.resolve(Err(HumanInputPending::error(&entry.query)));
                let message = "answer recorded; standing permission failed; run must remain paused";
                return Err(OrreryError::new(ErrorCode::Internal, message).with_details(json!({
                    "answerRecorded": true,
                    "runId": entry.target.run_id,
                    "requestId": entry.target.request_id,
                })));
            }
            let delivered = registry.holds(&entry) && !entry.binding.signal.aborted();
            registry.dispose(&entry, false);
            // The person's note goes with the answer it was written for, and only a delivered one.
            if let Some(note) = note.filter(|_| delivered) {
                *entry.query.answer_note.borrow_mut() = Some(note.to_owned());
                // To a session that takes it (#1174).
                if let Some(on_note) = &entry.query.on_note {
                    on_note(note);
                }
            }
            entry.answer.resolve(Ok(delivered.then(|| answer.option_id.clone())));
            Ok(LiveAnswered { delivered })
        };
        let owner = &entry.binding.owner;
        let result = carry(accept, async |write| owner.with_ownership(write).await).await;
        if let Err(error) = &result
            && progress.get() != Progress::Recorded
            && registry.holds(&entry)
        {
            if progress.get() == Progress::AttemptedWrite {
                // An append may have reached disk before reporting failure. Never reopen that
                // identity for a second answer, and never write policy after an uncertain append.
                registry.dispose(&entry, true);
                entry.answer.resolve(Err(error.clone()));
            } else if error.is(ErrorCode::RunLeased) {
                // A refused responder does not consume an otherwise live question. Loss of the
                // owning lease does, even when its heartbeat has not fired yet.
                registry.expire(&entry);
            } else {
                entry.accepting.set(false);
                registry.observed();
            }
        }
        result
    }

    /// Daemon shutdown; no persistence, approval, or cancellation of durable workflow gates.
    pub fn close(&self) {
        let registry = &self.registry;
        if !registry.closed.replace(true) {
            registry.observed();
        }
        loop {
            let first = registry.pending.borrow().first().map(|(_, entry)| entry.clone());
            let Some(entry) = first else { return };
            registry.expire(&entry);
        }
    }
}

impl HumanInputPort for LiveHumanInput {
    fn records_answer(&self, query: &HumanInputQuery) -> bool {
        query.held_by_agent_turn() && query.live.borrow().is_some()
    }

    fn ask(&self, query: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        let registry = &self.registry;
        if !query.held_by_agent_turn() {
            return Ok(Promise::resolved(Err(HumanInputPending::error(&query))));
        }
        // Unsupported transports retain PausingHumanInput's conservative cancellation.
        let Some(binding) = query.live.borrow().clone() else {
            return Ok(Promise::resolved(Ok(None)));
        };
        let cancelled = query.signal.as_ref().is_some_and(AbortSignal::aborted);
        if registry.closed.get() || binding.signal.aborted() || cancelled {
            return Ok(Promise::resolved(Ok(None)));
        }
        if binding.identity.instance_id != registry.instance_id {
            return Ok(Promise::resolved(Err(unavailable(LiveInputState::OwnerUnavailable))));
        }
        if registry.pending.borrow().contains_key(&query.request_id) {
            return Ok(Promise::resolved(Err(unavailable(LiveInputState::Accepting))));
        }
        let activity = self.enter_callback()?;
        let (answer, resolver) = Promise::with_resolver();
        let entry = Rc::new(Pending {
            target: LiveDecisionTarget {
                identity: binding.identity.clone(),
                run_id: query.run_id.clone(),
                step_run_id: query.step_run_id.clone(),
                request_id: query.request_id.clone(),
            },
            binding,
            query,
            accepting: Cell::new(false),
            answer: resolver,
            activity: RefCell::new(activity),
            aborts: RefCell::default(),
        });
        registry
            .pending
            .borrow_mut()
            .insert(entry.target.request_id.clone(), entry.clone());
        registry.observed();
        let expire_on = |signal: &AbortSignal| {
            let (registry, entry) = (registry.clone(), entry.clone());
            signal.on_abort(move |_| registry.expire(&entry))
        };
        let aborts = [Some(&entry.binding.signal), entry.query.signal.as_ref()];
        let aborts = aborts.into_iter().flatten().map(expire_on).collect();
        *entry.aborts.borrow_mut() = aborts;
        Ok(answer)
    }
}

#[cfg(test)]
mod tests;
