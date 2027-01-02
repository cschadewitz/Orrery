//! Mandates (#1894): one approval for a bounded series, decided on the agent's call instead of a card.

use std::rc::Rc;

use orrery_base::{Json, JsonObject, OrreryError, Resolver, Result, json};
use orrery_core::ids::IdPrefix;
use orrery_model::coordinator::*;
use orrery_model::*;
use orrery_protocol::CoordinatorToolsCallResult;
use orrery_schema::Parse;

use super::actions::CallAnswer;
use super::calls::{Withheld, withheld};
use super::grants::{admitted_run, granted_first};
use super::{CoordinatorService, Live, RunningTurn, SessionBinding, by_daemon, by_person, clip, short_code};
use crate::gateway::{
    AnswerAuthority, ExecutedAnswer, ExecutedOutcome, GatedCall, MandateRefusalReason, coordinator_digest,
    coordinator_idempotency_key,
};

/// A proposed action a mandate decided and had made (#1894), with what the call came to.
pub(super) struct MandateDecision {
    pub mandate_id: String,
    pub approver: MutationActor,
    /// `None` when the call did not start.
    pub answer: Option<ExecutedAnswer>,
}

/// Why a mandate is not granted.
struct Refusal {
    code: &'static str,
    message: String,
}

impl Refusal {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        let message = message.into();
        Refusal { code, message }
    }
}

impl CoordinatorService {
    /// The actor a mandate's calls are made as: its approver, as the credential that stands for the one they
    /// granted it with (#2675). What it may do is asked as it stands now, each time.
    pub(super) fn mandate_approver(&self, mandate: &CoordinatorMandate) -> MutationActor {
        let mut approver = MutationActor::new(mandate.approver.clone());
        approver.credential_id = Some(self.gateway().carried_on(&mandate.credential_id));
        approver
    }

    /// `mandate.ended`, by the person `by` or the daemon. Whether this call ended it.
    async fn end_mandate(
        &self,
        thread: &CoordinatorThread,
        mandate_id: &str,
        reason: CoordinatorMandateEndReason,
        by: Option<&str>,
    ) -> Result<bool> {
        let mandate_id = mandate_id.to_owned();
        let ended = CoordinatorEventMandateEnded { mandate_id, reason };
        let input = match by {
            Some(principal) => by_person(principal, ended),
            None => by_daemon(ended),
        };
        Ok(self.durable(&thread.id, &thread.owner, input).await?.fresh)
    }

    /// `coordinator.stop`: end every active mandate `who` granted, each under its thread's lock. How many.
    pub(super) async fn end_mandates(&self, who: &MutationActor) -> Result<i64> {
        let mut ended = 0;
        for thread_id in self
            .thread_ids("coordinator stop could not list threads")
            .await
            .unwrap_or_default()
        {
            let end = async {
                let mut ended = 0;
                // A thread that cannot be read has no mandate to end here.
                let thread = self.open_thread(&thread_id).await.ok().flatten();
                let Some(thread) = thread.filter(|thread| thread.owner == who.principal_id) else {
                    return Ok(ended);
                };
                for mandate in active(&thread).filter(|mandate| mandate.approver == who.principal_id) {
                    let reason = CoordinatorMandateEndReason::Stopped;
                    let by = Some(&*who.principal_id);
                    ended += i64::from(self.end_mandate(&thread, &mandate.id, reason, by).await?);
                }
                Ok::<_, OrreryError>(ended)
            };
            ended += self.0.action_locks.run(&thread_id, end).await?;
        }
        Ok(ended)
    }

    /// The mandate decision (#1894), with the action lock held: `None` (nothing written) unless an active
    /// mandate of the thread covers the proposed action at this moment (`coordinator_mandate_covers`, the
    /// reducer's own rule), its approver is the thread's owner, and that approver's credential as it stands
    /// now may still make the call (`may_use_mandate`). Then the decision is journaled durably (counted as a
    /// use), the call is made exactly as an approved card's is, and its use recorded.
    pub(super) async fn decide_by_mandate(
        &self,
        thread_id: &str,
        action_id: &str,
        decided: &Resolver<bool>,
    ) -> Result<Option<MandateDecision>> {
        let Some(thread) = self.open_thread(thread_id).await? else {
            return Ok(None);
        };
        let proposed = |action: &&CoordinatorAction| action.status == CoordinatorActionStatus::Proposed;
        let Some(action) = thread.actions.get(action_id).filter(proposed) else {
            return Ok(None);
        };
        if !same_arguments(action) {
            return Ok(None);
        }
        let now = self.iso_now();
        if coordinator_deadline_passed(&action.expires_at, &now) {
            return Ok(None);
        }
        let mut mandates: Vec<_> = active(&thread).collect();
        mandates.sort_by(|a, b| granted_first(a, b));
        for mandate in mandates {
            let miss = coordinator_mandate_covers(
                mandate,
                &action.tool,
                action.args.as_ref(),
                action.daemon.as_deref(),
                &now,
            );
            if miss.is_some() || mandate.approver != thread.owner {
                continue;
            }
            let approver = self.mandate_approver(mandate);
            // The approver's credential as it stands now, and the approvals in force: else a card.
            if !self.gateway().may_use_mandate(&approver, &action.tool) {
                continue;
            }
            let within = self.now() + self.options().execute_within_ms;
            let expires = coordinator_instant(&mandate.expires_at).unwrap_or(within);
            let execute_by = orrery_base::iso_from_ms(within.min(expires));
            if coordinator_deadline_passed(&execute_by, &now) {
                continue;
            }
            let mut approved =
                CoordinatorEventActionDecided::new(action_id.to_owned(), CoordinatorActionDecision::Approved);
            approved.mandate_id = Some(mandate.id.clone());
            approved.args_digest = Some(action.args_digest.clone());
            approved.execute_by = Some(execute_by);
            self.durable(thread_id, &thread.owner, by_daemon(approved)).await?;
            decided.resolve(false);
            let answer = self.execute(thread_id, action_id, &approver, None).await;
            self.record_use(thread_id, &mandate.id, action_id, answer.as_ref())
                .await;
            return Ok(Some(MandateDecision {
                mandate_id: mandate.id.clone(),
                approver,
                answer,
            }));
        }
        Ok(None)
    }

    /// After a mandate's covered call (#1894): `mandate.used` with the runs it admitted, and `mandate.ended`
    /// (`exhausted`) once its last use is spent. Never fails: coverage counts uses from the decisions
    /// themselves and never waits for these records.
    async fn record_use(&self, thread_id: &str, mandate_id: &str, action_id: &str, answer: Option<&ExecutedAnswer>) {
        let recorded = async {
            let Some(thread) = self.thread(thread_id).await? else {
                return Ok(());
            };
            let executed = |action: &&CoordinatorAction| action.status == CoordinatorActionStatus::Executed;
            let Some(action) = thread.actions.get(action_id).filter(executed) else {
                return Ok(());
            };
            let admits = action.outcome == Some(CoordinatorActionOutcome::Ok)
                && COORDINATOR_MANDATE_WORKFLOW_TOOLS.contains(&&*action.tool);
            let result = answer.and_then(|answer| answer.result.as_ref());
            let mut used = CoordinatorEventMandateUsed::new(mandate_id.to_owned(), action_id.to_owned());
            used.runs = if admits { admitted_run(result) } else { Vec::new() };
            self.durable(thread_id, &thread.owner, by_daemon(used)).await?;
            let now = self.thread(thread_id).await?;
            let mandate = now.as_ref().and_then(|now| now.mandates.get(mandate_id));
            if let Some(mandate) = mandate
                && mandate.status == CoordinatorActiveStatus::Active
                && i64::try_from(mandate.actions.len()).unwrap_or(i64::MAX) >= mandate.max_actions
            {
                let reason = CoordinatorMandateEndReason::Exhausted;
                self.end_mandate(&thread, mandate_id, reason, None).await?;
            }
            Ok::<_, OrreryError>(())
        };
        if let Err(error) = recorded.await {
            self.options().logger.warn(
                "coordinator could not record a mandate's use",
                json!({
                    "threadId": thread_id,
                    "mandateId": mandate_id,
                    "actionId": action_id,
                    "error": error.to_js_string(),
                }),
            );
        }
    }

    /// Hand a mandate-covered call's answer to the agent in the same call, after the same last check as a
    /// read: the turn and session are still current and the approver may still make the call. If not,
    /// nothing is recorded as delivered, and the agent hears how it came out at its next turn.
    #[allow(
        clippy::too_many_arguments,
        reason = "the call, what it belongs to and what decided it"
    )]
    pub(super) async fn deliver_covered(
        &self,
        live: &Rc<Live>,
        turn: &Rc<RunningTurn>,
        binding: &Rc<SessionBinding>,
        call_id: &str,
        action_id: &str,
        gated: &GatedCall,
        covered: MandateDecision,
    ) -> Result<CoordinatorToolsCallResult> {
        let entry = turn.call(call_id);
        let thread = self.thread(&live.thread_id).await?;
        let action = thread.as_ref().and_then(|thread| thread.actions.get(action_id));
        let call = thread.as_ref().and_then(|thread| thread.tool_calls.get(call_id));
        let current = turn.call(call_id);
        let mine = matches!((&entry, &current), (Some(entry), Some(current)) if Rc::ptr_eq(entry, current));
        if mine {
            turn.settled(call_id);
        }
        let by = format!("mandate {}", covered.mandate_id);
        let answered = call.and_then(|call| call.result.as_ref());
        let executed = action.filter(|action| action.status == CoordinatorActionStatus::Executed);
        let (action, answered) = match (executed, answered) {
            (Some(action), Some(answered)) if answered.outcome != CoordinatorToolOutcome::Waiting => (action, answered),
            // Decided by the mandate, but its call never started (the approval lapses, never runs late).
            _ => {
                let waiting = CoordinatorToolOutcome::Waiting;
                let mut result = CoordinatorToolsCallResult::new(call_id.to_owned(), waiting, self.iso_now());
                result.action_id = Some(action_id.to_owned());
                result.message = Some(format!(
                    "Decided under {by}, but the call did not start; nothing was done yet. You will hear how it came out at the start of a later turn. Do not call it again."
                ));
                result.mandate_id = Some(covered.mandate_id);
                return Ok(result);
            }
        };
        let revoked = || {
            let made = covered.answer.as_ref().is_some_and(|answer| answer.made);
            let act = AnswerAuthority::Act;
            made && !self.gateway().holds(&covered.approver, &gated.method, act, &[])
        };
        let ended = (!mine)
            .then_some(Withheld::TurnEnded)
            .or_else(|| withheld(live, turn, binding))
            .or_else(|| revoked().then_some(Withheld::AuthInvalid));
        if let Some(ended) = ended {
            let code = match ended {
                Withheld::AuthInvalid => "AUTH_INVALID",
                Withheld::TurnEnded | Withheld::SessionEnded => "RUN_STATE",
            };
            let why = ended.code();
            let mut result = self.refused(
                code,
                format!(
                    "The call was made under {by}, but its answer is withheld ({why}); you will hear how it came out at the start of a later turn. Do not call it again."
                ),
            );
            result.call_id = call_id.to_owned();
            result.action_id = Some(action_id.to_owned());
            result.mandate_id = Some(covered.mandate_id);
            return Ok(result);
        }
        self.settle_delivery(live, turn, call_id, None);
        let ok = action.outcome == Some(CoordinatorActionOutcome::Ok);
        let outcome = match ok {
            true => CoordinatorToolOutcome::Ok,
            false => CoordinatorToolOutcome::Error,
        };
        let mut result = CoordinatorToolsCallResult::new(call_id.to_owned(), outcome, self.iso_now());
        result.message = Some(match action.outcome {
            Some(CoordinatorActionOutcome::Ok) => format!("Made at once as the person under {by}, with no card."),
            Some(CoordinatorActionOutcome::Unknown) => format!(
                "Made under {by}, but the outcome is unconfirmed; it was not repeated. Reconcile it by key {}.",
                idempotency_key(action)
            ),
            _ => format!(
                "Decided under {by}, and the call was refused: {}.",
                action.code.as_deref().unwrap_or("failed")
            ),
        });
        result.result = covered.answer.and_then(|answer| answer.result).filter(|_| ok);
        result.code = answered.code.clone();
        result.action_id = Some(action_id.to_owned());
        result.mandate_id = Some(covered.mandate_id);
        Ok(result)
    }

    /// Why the approved `request` grants no mandate now, or the request as it is granted, with the
    /// approver's credential.
    fn grantable(
        &self,
        thread: &CoordinatorThread,
        approver: &MutationActor,
        request: Json,
        due: &dyn Fn() -> bool,
    ) -> std::result::Result<(CoordinatorMandateRequest, String), Refusal> {
        let parsed = CoordinatorMandateRequest::parse(&request).ok();
        let refused = parsed
            .is_some()
            .then(|| self.gateway().mandate_refusal(approver, &request));
        let Some(credential_id) = &approver.credential_id else {
            return Err(Refusal::new(
                "AUTH_INVALID",
                "a mandate is granted only with a credential",
            ));
        };
        let Some(parsed) = parsed else {
            return Err(Refusal::new(
                "PROTOCOL_MESSAGE",
                "the approved request no longer fits request_mandate",
            ));
        };
        if let Some(refused) = refused.flatten() {
            let code = match refused.reason {
                MandateRefusalReason::Authority => "AUTH_FORBIDDEN",
                MandateRefusalReason::Invalid | MandateRefusalReason::Limits => "not-narrower",
            };
            return Err(Refusal::new(code, refused.message));
        }
        let held = active(thread).count();
        if i64::try_from(held).unwrap_or(i64::MAX) >= COORDINATOR_MANDATES_ACTIVE_MAX {
            let message = format!("this thread already holds {held} active mandates");
            return Err(Refusal::new("too-many-mandates", message));
        }
        if !due() {
            return Err(Refusal::new(
                "lapsed",
                "the approval lapsed before the mandate was granted",
            ));
        }
        Ok((parsed, credential_id.clone()))
    }

    /// Carry out an approved mandate request (#1894), its `action.started` written: check it again as the
    /// approver now (the request as narrowed still fits `coordinator.mandates`, names only tools the
    /// approver's credential, as it stands, may approve, and the thread has room for another active mandate,
    /// before the approval lapses), then journal `mandate.granted` and the action's execution. A refusal
    /// grants nothing (`failed`, nothing attempted). Fails only when the journal does.
    pub(super) async fn grant(
        &self,
        thread: &CoordinatorThread,
        action: &CoordinatorAction,
        approver: &MutationActor,
        request: JsonObject,
        started_at: String,
        due: &dyn Fn() -> bool,
    ) -> Result<ExecutedAnswer> {
        let grantable = self.grantable(thread, approver, Json::Object(request), due);
        let answer = match grantable {
            Err(Refusal { code, message }) => not_granted(action, code, message),
            Ok((request, credential_id)) => {
                let mandate_id = self.new_id(IdPrefix::CoordinatorMandate);
                let granted = CoordinatorEventMandateGranted {
                    mandate_id: mandate_id.clone(),
                    action_id: action.id.clone(),
                    approver: approver.principal_id.clone(),
                    credential_id,
                    expires_at: self.iso_in(request.expires_in_minutes * 60_000),
                    summary: request.summary,
                    scope: CoordinatorMandateScope {
                        tools: request.tools,
                        workflows: request.workflows,
                        runs: request.runs,
                    },
                    max_actions: request.max_actions,
                };
                match self.durable(&thread.id, &thread.owner, by_daemon(granted)).await {
                    Ok(_) => {
                        let result = json!({ "mandateId": mandate_id });
                        ExecutedAnswer {
                            outcome: ExecutedOutcome::Ok,
                            made: true,
                            result_digest: Some(coordinator_digest(&result)),
                            result: Some(result),
                            refs: vec![mandate_id.clone()],
                            receipt: mandate_id,
                            code: None,
                            message: None,
                        }
                    }
                    Err(error) => {
                        self.warn_action("coordinator could not grant a mandate", &thread.id, &action.id, &error);
                        let message = "the mandate could not be recorded; nothing was granted";
                        not_granted(action, "not-granted", message.to_owned())
                    }
                }
            }
        };
        let outcome = match answer.made {
            true => CoordinatorActionOutcome::Ok,
            false => CoordinatorActionOutcome::Failed,
        };
        let mut executed = CoordinatorEventActionExecuted::new(action.id.clone(), started_at, outcome);
        executed.receipt = Some(clip(&answer.receipt, 256));
        executed.code = short_code(answer.code.as_deref());
        executed.attempted = Some(answer.made);
        self.durable(&thread.id, &thread.owner, by_daemon(executed)).await?;
        let outcome = match answer.made {
            true => CoordinatorToolOutcome::Ok,
            false => CoordinatorToolOutcome::Error,
        };
        let told = CallAnswer {
            outcome,
            result_digest: answer.result_digest.clone(),
            refs: answer.refs.clone(),
            code: answer.code.clone(),
        };
        self.answer_call(&thread.id, &thread.owner, &action.call_id, told)
            .await?;
        Ok(answer)
    }

    /// An expired mandate already covers nothing; the record says so for its readers (#1894).
    pub(super) async fn expire_mandates(&self, thread: &CoordinatorThread, now: &str) -> Result<()> {
        for mandate in active(thread) {
            if coordinator_deadline_passed(&mandate.expires_at, now) {
                let reason = CoordinatorMandateEndReason::Expired;
                self.end_mandate(thread, &mandate.id, reason, None).await?;
            }
        }
        Ok(())
    }
}

fn active(thread: &CoordinatorThread) -> impl Iterator<Item = &CoordinatorMandate> {
    let mandates = thread.mandates.values();
    mandates.filter(|mandate| mandate.status == CoordinatorActiveStatus::Active)
}

fn not_granted(action: &CoordinatorAction, code: &str, message: String) -> ExecutedAnswer {
    ExecutedAnswer {
        outcome: ExecutedOutcome::Failed,
        made: false,
        result: None,
        result_digest: None,
        refs: Vec::new(),
        receipt: coordinator_idempotency_key(&action.id),
        code: Some(code.to_owned()),
        message: Some(message),
    }
}

/// Whether the action's stored arguments still hash to the digest it was proposed with.
pub(super) fn same_arguments(action: &CoordinatorAction) -> bool {
    let args = action.args.as_ref();
    args.is_some_and(|args| coordinator_digest(&Json::Object(args.clone())) == action.args_digest)
}

/// The key the action's call was made under, or would have been.
pub(super) fn idempotency_key(action: &CoordinatorAction) -> String {
    let key = action.idempotency_key.clone();
    key.unwrap_or_else(|| coordinator_idempotency_key(&action.id))
}
