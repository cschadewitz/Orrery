//! The action gate (#1885): a call that changes something is proposed, decided by the thread's owner (or
//! a mandate they granted), and made at most once, as the approver.

use std::rc::Rc;

use orrery_auth::errors::auth_forbidden;
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Promise, Resolver, Result, json};
use orrery_core::ids::IdPrefix;
use orrery_js::json::to_value;
use orrery_model::coordinator::*;
use orrery_model::*;
use orrery_protocol::{
    CoordinatorActionsDecideParams, CoordinatorActionsDecideParamsApprove, CoordinatorActionsDecideResult,
    CoordinatorToolsCallResult,
};
use orrery_store::CoordinatorDurableAppend;

use super::calls::{Withheld, withheld};
use super::grants::{argument, draft_epoch_key, is_draft_tool, narrow_request};
use super::mandates::{MandateDecision, same_arguments};
use super::{
    CoordinatorService, DEFAULT_ACTION_EXPIRY_MINUTES, Live, RunningTurn, SessionBinding, by_daemon, by_person, clip,
    short_code,
};
use crate::coordinator_model::{action_changed_seqs, action_detail_view};
use crate::gateway::{
    ExecutedAnswer, ExecutedOutcome, GatedCall, MandateRefusalReason, action_call, coordinator_digest,
    coordinator_idempotency_key, error_code, routed_daemon_of,
};
use crate::held_messages::held_for_next_prompt;

/// What a `tool.result` says of an action's call.
pub(super) struct CallAnswer {
    pub outcome: CoordinatorToolOutcome,
    pub result_digest: Option<String>,
    pub refs: Vec<String>,
    pub code: Option<String>,
}

impl CallAnswer {
    pub(super) fn new(outcome: CoordinatorToolOutcome, code: Option<&str>) -> Self {
        CallAnswer {
            outcome,
            result_digest: None,
            refs: Vec::new(),
            code: code.map(str::to_owned),
        }
    }

    pub(super) fn waiting() -> Self {
        Self::new(CoordinatorToolOutcome::Waiting, None)
    }

    pub(super) fn denied(code: &str) -> Self {
        Self::new(CoordinatorToolOutcome::Denied, Some(code))
    }
}

/// The arguments the agent called with; none is an empty call.
pub(super) fn call_arguments(args: &Json) -> JsonObject {
    args.as_object().cloned().unwrap_or_default()
}

impl CoordinatorService {
    /// An action record, appended durably (flushed) under its key, and announced.
    pub(super) async fn durable(
        &self,
        thread_id: &str,
        owner: &str,
        input: CoordinatorEventInput,
    ) -> Result<CoordinatorDurableAppend> {
        let written = self.journal().append_durable(thread_id, input).await?;
        if written.fresh {
            self.publish_event(owner, thread_id, &written.event);
        }
        Ok(written)
    }

    pub(super) async fn answer_call(
        &self,
        thread_id: &str,
        owner: &str,
        call_id: &str,
        answer: CallAnswer,
    ) -> Result<()> {
        let mut result = CoordinatorEventToolResult::new(call_id.to_owned(), answer.outcome);
        result.result_digest = answer.result_digest.filter(|digest| !digest.is_empty());
        result.refs = answer.refs;
        result.code = short_code(answer.code.as_deref());
        self.append_to(thread_id, owner, by_daemon(result)).await?;
        Ok(())
    }

    /// A warning that names `error` and the action it is about.
    pub(super) fn warn_action(&self, message: &str, thread_id: &str, action_id: &str, error: &OrreryError) {
        self.options().logger.warn(
            message,
            json!({ "threadId": thread_id, "actionId": action_id, "error": error.to_js_string() }),
        );
    }

    /// The `action.proposed` record of `gated`, with the exact arguments a person reads and approves: the
    /// call, and for an answer the input it answers (#1889).
    pub(super) fn proposal(
        &self,
        action_id: &str,
        call_id: &str,
        gated: &GatedCall,
        args: &Json,
    ) -> CoordinatorEventInput {
        let call = call_arguments(args);
        let digest = |args: &JsonObject| coordinator_digest(&Json::Object(args.clone()));
        let record = gated.args.as_ref().unwrap_or(&call);
        let config = self.config();
        let minutes = config.and_then(|config| config.action_expiry_minutes);
        let minutes = minutes.unwrap_or(DEFAULT_ACTION_EXPIRY_MINUTES);
        let mut proposed = CoordinatorEventActionProposed::new(
            action_id.to_owned(),
            call_id.to_owned(),
            gated.tool.clone(),
            gated.effect,
            digest(record),
            self.iso_in(minutes * 60_000),
        );
        proposed.call_args_digest = gated.args.is_some().then(|| digest(&call));
        proposed.args = Some(record.clone().into_iter().collect());
        // A linked daemon's id (#1899): on the card, and never covered by a mandate.
        proposed.daemon = gated.daemon.clone();
        by_daemon(proposed)
    }

    /// The call must not be proposed when its turn or session ended, or the turn's end took it: then it is
    /// recorded unanswered (unless the turn's end did), and the agent hears `message`.
    pub(super) async fn unproposed(
        &self,
        live: &Rc<Live>,
        turn: &Rc<RunningTurn>,
        binding: &Rc<SessionBinding>,
        call_id: &str,
        message: &str,
    ) -> Result<Option<CoordinatorToolsCallResult>> {
        let entry = turn.call(call_id);
        let gone = withheld(live, turn, binding);
        if entry.is_some() && gone.is_none() {
            return Ok(None);
        }
        turn.settled(call_id);
        if entry.is_some() {
            let code = gone.map_or(Withheld::TurnEnded.code(), Withheld::code);
            let mut result = CoordinatorEventToolResult::new(call_id.to_owned(), CoordinatorToolOutcome::Error);
            result.code = Some(code.to_owned());
            self.append(live, by_daemon(result)).await?;
        }
        let mut refused = self.refused("RUN_STATE", message);
        refused.call_id = call_id.to_owned();
        Ok(Some(refused))
    }

    /// A call that changes something: journaled as a proposed action with its exact arguments (durably,
    /// keyed by the new action id), and answered `waiting`. Nothing is called.
    pub(super) async fn propose(
        &self,
        live: &Rc<Live>,
        turn: &Rc<RunningTurn>,
        binding: &Rc<SessionBinding>,
        call_id: &str,
        gated: GatedCall,
        args: &Json,
    ) -> Result<CoordinatorToolsCallResult> {
        // A watch's turn opens no card: only a mandate granted earlier may decide its call (#1895).
        if turn.cause == CoordinatorTurnCause::Watch {
            return self.propose_unasked(live, turn, binding, call_id, gated, args).await;
        }
        let late = "the turn ended before the action was proposed; nothing was done";
        if let Some(refused) = self.unproposed(live, turn, binding, call_id, late).await? {
            return Ok(refused);
        }
        let action_id = self.new_id(IdPrefix::CoordinatorAction);
        // Settles once the action is decided by a mandate or waits on a person: from then on its action
        // answers the call, and a turn that ends meanwhile records nothing for it.
        let decided = self.takes_over(turn, call_id);
        let proposed = async {
            let proposal = self.proposal(&action_id, call_id, &gated, args);
            self.durable(&live.thread_id, &live.owner, proposal).await?;
            // A mandate may decide it now (#1894); otherwise it waits on a person, as a card.
            self.decide_by_mandate_or_wait(&live.thread_id, &live.owner, &action_id, call_id, &decided)
                .await
        };
        let covered = proposed.await;
        decided.resolve(false);
        let covered = match covered {
            Ok(covered) => covered,
            Err(error) => {
                turn.settled(call_id);
                self.warn("coordinator action could not be proposed", &live.thread_id, &error);
                let outcome = CoordinatorToolOutcome::Error;
                let mut failed = CoordinatorToolsCallResult::new(call_id.to_owned(), outcome, self.iso_now());
                failed.code = Some(error_code(&error));
                failed.message = Some("the action could not be recorded; nothing was done".to_owned());
                return Ok(failed);
            }
        };
        if let Some(covered) = covered {
            return self
                .deliver_covered(live, turn, binding, call_id, &action_id, &gated, covered)
                .await;
        }
        turn.settled(call_id);
        let outcome = CoordinatorToolOutcome::Waiting;
        let mut waiting = CoordinatorToolsCallResult::new(call_id.to_owned(), outcome, self.iso_now());
        waiting.action_id = Some(action_id);
        waiting.message = Some(
            "Waiting for approval: nothing has happened yet. The person decides this action in Orrery; you will hear how it came out at the start of a later turn. Do not call it again."
                .to_owned(),
        );
        Ok(waiting)
    }

    /// From now on the call's action answers it: the turn's end waits for this to settle, and then records
    /// nothing for the call.
    pub(super) fn takes_over(&self, turn: &RunningTurn, call_id: &str) -> Resolver<bool> {
        let (journaled, decided) = Promise::with_resolver();
        if let Some(entry) = turn.call(call_id) {
            *entry.journaled.borrow_mut() = Some(journaled);
        }
        decided
    }

    /// Under the thread's action lock: decide the proposed `action_id` by the first active mandate that
    /// covers it now and whose approver may still make the call now, and make it; or, when none does, answer
    /// its call `waiting` for a person's card. `decided` is told once either is durable.
    async fn decide_by_mandate_or_wait(
        &self,
        thread_id: &str,
        owner: &str,
        action_id: &str,
        call_id: &str,
        decided: &Resolver<bool>,
    ) -> Result<Option<MandateDecision>> {
        let decide = async {
            match self.decide_by_mandate(thread_id, action_id, decided).await {
                Ok(None) => {}
                Ok(covered) => return Ok(covered),
                // Never covered by accident: a mandate that cannot be checked or recorded leaves the card.
                Err(error) => {
                    let message = "coordinator mandate check failed; the action waits for a person";
                    self.warn_action(message, thread_id, action_id, &error);
                }
            }
            // Answered meanwhile (a person decided it already, or the thread closed): its action answers it.
            if let Some(thread) = self.thread(thread_id).await?
                && thread.tool_calls.get(call_id).is_none_or(|call| call.result.is_none())
                && let Some(action) = thread.actions.get(action_id)
                && action.status == CoordinatorActionStatus::Proposed
            {
                self.answer_call(thread_id, owner, call_id, CallAnswer::waiting())
                    .await?;
            }
            decided.resolve(false);
            Ok(None)
        };
        self.0.action_locks.run(thread_id, decide).await
    }

    /// Make an approved action's call as `approver`, at most once (see the module's comment). Called with
    /// the thread's action lock held. Never fails: a journal that refuses leaves the action to the sweep (an
    /// unstarted approval lapses) or to recovery (a started call becomes `unknown`).
    ///
    /// `narrowed` is for a mandate request's approval only (#1894): the request as the person narrowed it.
    pub(super) async fn execute(
        &self,
        thread_id: &str,
        action_id: &str,
        approver: &MutationActor,
        narrowed: Option<JsonObject>,
    ) -> Option<ExecutedAnswer> {
        let made = self.make_call(thread_id, action_id, approver, narrowed).await;
        made.unwrap_or_else(|error| {
            self.warn_action(
                "coordinator action could not be completed",
                thread_id,
                action_id,
                &error,
            );
            None
        })
    }

    async fn make_call(
        &self,
        thread_id: &str,
        action_id: &str,
        approver: &MutationActor,
        narrowed: Option<JsonObject>,
    ) -> Result<Option<ExecutedAnswer>> {
        let Some(thread) = self.thread(thread_id).await? else {
            return Ok(None);
        };
        let Some(action) = thread.actions.get(action_id) else {
            return Ok(None);
        };
        if action.status != CoordinatorActionStatus::Approved || action.started_at.is_some() {
            return Ok(None);
        }
        // Only as the person who approved it, who owns the thread; only before its execution deadline.
        if thread.owner != approver.principal_id || action.decided_by.as_ref() != Some(&approver.principal_id) {
            return Ok(None);
        }
        let Some(execute_by) = action.execute_by.clone() else {
            return Ok(None);
        };
        if coordinator_deadline_passed(&execute_by, &self.iso_now()) {
            return Ok(None);
        }
        // A mandate's decision (#1894) is made only as the mandate's approver, with the credential they
        // granted it with, while the mandate has not ended: asked again here, under the same lock as a
        // revocation, so a revoked mandate never starts a call.
        if let Some(mandate_id) = &action.mandate_id {
            let holds = |mandate: &CoordinatorMandate| {
                mandate.status == CoordinatorActiveStatus::Active
                    && mandate.approver == approver.principal_id
                    && self.mandate_approver(mandate).credential_id == approver.credential_id
                    && !coordinator_deadline_passed(&mandate.expires_at, &self.iso_now())
                    && self.gateway().may_use_mandate(approver, &action.tool)
            };
            if !thread.mandates.get(mandate_id).is_some_and(holds) {
                return Ok(None);
            }
        }
        // The exact call that was approved: the arguments still hash to what the call, the proposal and the
        // approval named.
        let Some(args) = action.args.as_ref().filter(|_| same_arguments(action)) else {
            return Ok(None);
        };
        // The agent's call, without the daemon's snapshot of the input an answer carries (#1889), the review
        // a publish carries (#1892) or the store a routed change names (#1899); for a first use of a linked
        // daemon, the call it was asked in place of.
        let asked = action_call(&action.tool, Some(args));
        let asked_digest = coordinator_digest(&asked.args.map_or(Json::Null, Json::Object));
        let same_call = |call: &CoordinatorToolCall| call.tool == asked.tool && call.args_digest == asked_digest;
        if !thread.tool_calls.get(&action.call_id).is_some_and(same_call)
            // The daemon the card named is the one the arguments name (#1899).
            || action.daemon.as_deref() != routed_daemon_of(Some(args))
        {
            return Ok(None);
        }
        // A draft action about to be made ends, for any covered call still in flight, the approval it read
        // (#1891): told before the call can have any effect, synchronously.
        if is_draft_tool(&action.tool)
            && let Some(workflow_id) = argument(Some(args), "workflowId")
        {
            let key = draft_epoch_key(thread_id, workflow_id);
            *self.0.draft_epochs.borrow_mut().entry(key).or_default() += 1;
        }
        let started = CoordinatorEventActionStarted {
            action_id: action_id.to_owned(),
            idempotency_key: coordinator_idempotency_key(action_id),
        };
        let started = self.durable(thread_id, &thread.owner, by_daemon(started)).await?;
        // Another writer started it first: it is theirs to finish, never made twice.
        if !started.fresh {
            return Ok(None);
        }
        // The deadline travels with the call to its dispatch: the durable start above, and the gateway's
        // discovery and checks, can take long enough for `execute_by` to pass, and then the handler is not
        // invoked (`attempted: false` below).
        let clock = self.options().clock.clone();
        let due = move || !coordinator_deadline_passed(&execute_by, &clock.iso_now());
        let started_at = started.event.at;
        // A mandate request's call is the grant itself: made here, never through the gateway.
        if action.tool == COORDINATOR_REQUEST_MANDATE_TOOL {
            let request = narrowed.unwrap_or_else(|| args.clone());
            let granted = self.grant(&thread, action, approver, request, started_at, &due);
            return granted.await.map(Some);
        }
        let via = CoordinatorVia {
            coordinator: thread_id.to_owned(),
            action: action_id.to_owned(),
            mandate: action.mandate_id.clone(),
        };
        let gateway = self.gateway();
        let answer = gateway
            .execute(approver, &action.tool, Some(args), via, Rc::new(due))
            .await;
        // An answer is `ok` only when it was made; one refused before dispatch is never `unknown`.
        let outcome = match answer.outcome {
            _ if !answer.made => CoordinatorActionOutcome::Failed,
            ExecutedOutcome::Ok => CoordinatorActionOutcome::Ok,
            ExecutedOutcome::Failed => CoordinatorActionOutcome::Failed,
            ExecutedOutcome::Unknown => CoordinatorActionOutcome::Unknown,
        };
        let ok = outcome == CoordinatorActionOutcome::Ok;
        let mut executed = CoordinatorEventActionExecuted::new(action_id.to_owned(), started_at, outcome);
        executed.receipt = Some(clip(&answer.receipt, 256));
        executed.code = short_code(answer.code.as_deref());
        executed.attempted = Some(answer.made);
        // Words that wait for the step's next prompt (#1888): how they came out is told later.
        executed.held = (ok && held_for_next_prompt(&action.tool, answer.result.as_ref()))
            .then_some(CoordinatorEventActionExecutedHeld::NextPrompt);
        self.durable(thread_id, &thread.owner, by_daemon(executed)).await?;
        let told = match outcome {
            CoordinatorActionOutcome::Unknown => {
                CallAnswer::new(CoordinatorToolOutcome::Error, Some("outcome-unknown"))
            }
            _ => CallAnswer {
                outcome: match ok {
                    true => CoordinatorToolOutcome::Ok,
                    false => CoordinatorToolOutcome::Error,
                },
                result_digest: answer.result_digest.clone().filter(|_| ok),
                // A refused answer keeps its link to the card in Attention (#1889); an unconfirmed one has none.
                refs: answer.refs.clone(),
                code: answer.code.clone(),
            },
        };
        self.answer_call(thread_id, &thread.owner, &action.call_id, told)
            .await?;
        Ok(Some(answer))
    }

    /// Expire `action` (never into a yes) and answer its call `denied`. Called with the action lock held.
    async fn settle_expired(&self, thread: &CoordinatorThread, action: &CoordinatorAction) -> Result<()> {
        let expired = CoordinatorEventActionDecided::new(action.id.clone(), CoordinatorActionDecision::Expired);
        self.durable(&thread.id, &thread.owner, by_daemon(expired)).await?;
        let code = match action.status {
            CoordinatorActionStatus::Approved => "lapsed",
            _ => "expired",
        };
        self.answer_call(&thread.id, &thread.owner, &action.call_id, CallAnswer::denied(code))
            .await
    }

    /// Expire every action whose deadline passed: a proposed one at `expires_at`, an approved one whose call
    /// never started at `execute_by`. Never into a yes. Returns once each open thread was checked.
    pub async fn sweep(&self) {
        self.ready().await;
        let ids = self.thread_ids("coordinator expiry could not list threads").await;
        for thread_id in ids.unwrap_or_default() {
            self.expire_due(&thread_id).await;
        }
        // A slot may also have come back with no turn or session of this service ending (#2676).
        self.slot_freed();
    }

    /// Expire what is due in one thread. Never fails.
    pub(super) async fn expire_due(&self, thread_id: &str) {
        let expire = async {
            let thread = self.thread(thread_id).await?;
            let Some(thread) = thread.filter(|thread| thread.status != CoordinatorThreadStatus::Closed) else {
                return Ok(());
            };
            let now = self.iso_now();
            for action in thread.actions.values() {
                let due = match action.status {
                    CoordinatorActionStatus::Proposed => coordinator_deadline_passed(&action.expires_at, &now),
                    CoordinatorActionStatus::Approved if action.started_at.is_none() => {
                        let execute_by = action.execute_by.as_deref();
                        execute_by.is_none_or(|execute_by| coordinator_deadline_passed(execute_by, &now))
                    }
                    _ => false,
                };
                if due {
                    self.settle_expired(&thread, action).await?;
                }
            }
            self.expire_mandates(&thread, &now).await?;
            self.expire_watches(&thread, &now).await
        };
        if let Err(error) = self.0.action_locks.run(thread_id, expire).await {
            self.warn("coordinator expiry skipped a thread", thread_id, &error);
        }
    }

    async fn action_result(&self, thread_id: &str, action_id: &str) -> Result<CoordinatorActionsDecideResult> {
        let events = self.journal().read(thread_id).await?;
        let thread = self.thread(thread_id).await?;
        let decided = thread
            .as_ref()
            .and_then(|thread| Some((thread, thread.actions.get(action_id)?)));
        let Some((thread, action)) = decided else {
            return Err(refuse(
                thread_id,
                action_id,
                "not-found",
                "no such action in this thread",
            ));
        };
        let changed = action_changed_seqs(&events, thread)
            .get(action_id)
            .copied()
            .unwrap_or(0);
        Ok(CoordinatorActionsDecideResult {
            action: action_detail_view(thread_id, action, changed),
            as_of: self.iso_now(),
        })
    }

    /// `coordinator.actions.decide`: the thread's owner decides a proposed action, and an approved one is
    /// made at once.
    pub(super) async fn decide(
        &self,
        params: CoordinatorActionsDecideParams,
        who: MutationActor,
    ) -> Result<CoordinatorActionsDecideResult> {
        let thread_id = params.thread_id().to_owned();
        self.0
            .action_locks
            .run(&thread_id, self.decide_action(params, &who))
            .await
    }

    async fn decide_action(
        &self,
        params: CoordinatorActionsDecideParams,
        who: &MutationActor,
    ) -> Result<CoordinatorActionsDecideResult> {
        let (thread_id, action_id) = (params.thread_id().to_owned(), params.action_id().to_owned());
        let thread = self.owned(&thread_id, who).await?;
        let refuse = |reason, message: String| Err(refuse(&thread_id, &action_id, reason, message));
        let Some(action) = thread.actions.get(&action_id) else {
            return refuse("not-found", format!("no action {action_id} in this thread"));
        };
        if action.status != CoordinatorActionStatus::Proposed {
            return refuse(
                "not-pending",
                format!("action {action_id} is {}", action.status.as_str()),
            );
        }
        if coordinator_deadline_passed(&action.expires_at, &self.iso_now()) {
            self.settle_expired(&thread, action).await?;
            let message = format!("action {action_id} expired at {}", action.expires_at);
            return refuse("expired", message);
        }
        let note = |note: Option<String>| note.filter(|note| !note.is_empty());
        match params {
            CoordinatorActionsDecideParams::Approve(approval) => {
                let narrowed = self.approvable(action, &approval, who)?;
                let approved = CoordinatorActionDecision::Approved;
                let mut decided = CoordinatorEventActionDecided::new(action_id.clone(), approved);
                decided.args_digest = Some(approval.args_digest);
                decided.execute_by = Some(self.iso_in(self.options().execute_within_ms));
                decided.note = note(approval.note);
                self.durable(&thread.id, &thread.owner, by_person(&who.principal_id, decided))
                    .await?;
                self.execute(&thread_id, &action_id, who, narrowed).await;
            }
            CoordinatorActionsDecideParams::Deny(denial) => {
                let denied = CoordinatorActionDecision::Denied;
                let mut decided = CoordinatorEventActionDecided::new(action_id.clone(), denied);
                decided.note = note(denial.note);
                self.durable(&thread.id, &thread.owner, by_person(&who.principal_id, decided))
                    .await?;
                self.answer_call(&thread.id, &thread.owner, &action.call_id, CallAnswer::denied("denied"))
                    .await?;
            }
        }
        self.action_result(&thread_id, &action_id).await
    }

    /// Whether `who` may give `approval` to `action` now, or why not. For a mandate request, the mandate as it
    /// would be granted: the request, narrowed.
    fn approvable(
        &self,
        action: &CoordinatorAction,
        approval: &CoordinatorActionsDecideParamsApprove,
        who: &MutationActor,
    ) -> Result<Option<JsonObject>> {
        let action_id = &approval.action_id;
        let refuse = |reason, message: String| Err(refuse(&approval.thread_id, action_id, reason, message));
        // The approval binds the exact call the person read; a changed call is another action.
        if approval.args_digest != action.args_digest {
            let message = format!("action {action_id} was proposed with other arguments");
            return refuse("args-changed", message);
        }
        let Some(args) = action.args.as_ref().filter(|_| same_arguments(action)) else {
            return refuse("not-executable", format!("action {action_id} cannot be run"));
        };
        // The decider holds `coordinator.use` and the method's own permission now, or nothing is recorded.
        if !self.gateway().may_decide(who, &action.tool, Some(args)) {
            return Err(auth_forbidden());
        }
        if action.tool != COORDINATOR_REQUEST_MANDATE_TOOL {
            return match approval.narrow {
                Some(_) => {
                    let message = format!("action {action_id} is not a mandate request; nothing narrows it");
                    refuse("not-narrower", message)
                }
                None => Ok(None),
            };
        }
        // It must fit the limits in force, and name only tools this person may approve now (checked again at
        // the grant).
        let Some(narrowed) = narrow_request(args, approval.narrow.as_ref()) else {
            let message = "a narrowed mandate is at most what was asked";
            return refuse("not-narrower", message.to_owned());
        };
        let narrowed = to_value(&narrowed);
        match self.gateway().mandate_refusal(who, &narrowed) {
            Some(refusal) if refusal.reason == MandateRefusalReason::Authority => return Err(auth_forbidden()),
            Some(refusal) => {
                let message = format!("{}; approve it narrowed, or deny it", refusal.message);
                return refuse("not-narrower", message);
            }
            None => {}
        }
        Ok(Some(call_arguments(&narrowed)))
    }
}

/// A decision that is not taken, and why.
fn refuse(thread_id: &str, action_id: &str, reason: &str, message: impl AsRef<str>) -> OrreryError {
    OrreryError::new(ErrorCode::CoordinatorInvalid, message)
        .with_details(json!({ "threadId": thread_id, "actionId": action_id, "reason": reason }))
}
