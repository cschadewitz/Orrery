//! A tool call of an agent's turn: journaled before it runs and after, and checked once more before
//! its result is delivered.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{Json, Promise, Resolver, Result, json};
use orrery_core::ids::IdPrefix;
use orrery_js::regexp;
use orrery_model::coordinator::CoordinatorThreadStatus;
use orrery_model::*;
use orrery_protocol::{CoordinatorToolsCallResult, CoordinatorUpdateItem, CoordinatorUpdateItemTool};

use super::{CoordinatorService, Live, RunningTurn, SessionBinding, by_daemon, daemon_grant, draft_grant, view_grant};
use super::{grants, short_code};
use crate::gateway::{
    CoordinatorCallScope, GatedCall, GatewayAnswer, GatewayCall, GatewayOutcome, argument_refs, coordinator_digest,
    is_first_use, routed_daemon_of,
};
use crate::memory::CoordinatorMemoryCall;

/// Why a call's answer is withheld.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Withheld {
    TurnEnded,
    SessionEnded,
    /// The owner's credential no longer holds the method the result was read through.
    AuthInvalid,
}

impl Withheld {
    pub(super) fn code(self) -> &'static str {
        match self {
            Withheld::TurnEnded => "turn-ended",
            Withheld::SessionEnded => "session-ended",
            Withheld::AuthInvalid => "AUTH_INVALID",
        }
    }
}

/// Why a call answered now must not be delivered: its turn or its session has ended.
pub(super) fn withheld(live: &Live, turn: &Rc<RunningTurn>, binding: &Rc<SessionBinding>) -> Option<Withheld> {
    let current = live.turn.borrow().as_ref().is_some_and(|live| Rc::ptr_eq(live, turn));
    if turn.over() || !current {
        return Some(Withheld::TurnEnded);
    }
    let bound = live
        .binding
        .borrow()
        .as_ref()
        .is_some_and(|live| Rc::ptr_eq(live, binding));
    (binding.revoked.get() || !bound).then_some(Withheld::SessionEnded)
}

fn watch_turn_denied(message: &str) -> GatewayAnswer {
    GatewayAnswer::denied("WATCH_TURN", message)
}

impl CoordinatorService {
    pub(super) fn refused(&self, code: &str, message: impl Into<String>) -> CoordinatorToolsCallResult {
        let outcome = CoordinatorToolOutcome::Denied;
        let mut refused = CoordinatorToolsCallResult::new(String::new(), outcome, self.iso_now());
        refused.code = Some(code.to_owned());
        refused.message = Some(message.into());
        refused
    }

    /// What the agent is told of a call whose answer is withheld.
    fn late(&self, call_id: &str, why: Withheld) -> CoordinatorToolsCallResult {
        let refused = match why {
            Withheld::AuthInvalid => self.refused(
                "AUTH_INVALID",
                "the owner's credential was revoked or replaced before the result was delivered; it is withheld",
            ),
            Withheld::SessionEnded => self.refused(
                "RUN_STATE",
                "the coordinator session ended before the read completed; its result is withheld",
            ),
            Withheld::TurnEnded => self.refused(
                "RUN_STATE",
                "the turn ended before the read completed; its result is withheld",
            ),
        };
        CoordinatorToolsCallResult {
            call_id: call_id.to_owned(),
            ..refused
        }
    }

    pub(super) async fn tool_call(
        &self,
        live: &Rc<Live>,
        turn: &Rc<RunningTurn>,
        binding: &Rc<SessionBinding>,
        tool: &str,
        args: Json,
    ) -> Result<CoordinatorToolsCallResult> {
        if !regexp!(r"^[^\s]{1,128}$").test(tool) {
            return Ok(self.refused("PROTOCOL_MESSAGE", "not a tool name"));
        }
        let call_id = self.new_id(IdPrefix::CoordinatorCall);
        let agent_id = self.config().and_then(|config| config.host.agent);
        let digest = match args.is_null() {
            true => coordinator_digest(&json!({})),
            false => coordinator_digest(&args),
        };
        let mut called = CoordinatorEventToolCalled::new(turn.id.clone(), call_id.clone(), tool.to_owned(), digest);
        called.refs = argument_refs(Some(&args));
        let agent = CoordinatorOriginAgent {
            agent_id: agent_id.clone(),
            session_id: Some(turn.session_id.clone()),
        };
        self.append(live, CoordinatorEventInput::new(agent, called)).await?;
        let item = CoordinatorUpdateItemTool {
            call_id: call_id.clone(),
            tool: tool.to_owned(),
        };
        self.queue(live, turn, CoordinatorUpdateItem::Tool(item));
        turn.outstanding.borrow_mut().insert(call_id.clone(), Rc::default());

        // A covered draft call (#1891) once its last check passed: its result, whatever it is, is
        // journaled as it came out, and the turn's end waits for that rather than calling it unanswered.
        let effect: Rc<RefCell<Option<Resolver<bool>>>> = Rc::default();
        let answered = self.answer(live, turn, binding, &call_id, tool, &args, agent_id, &effect);
        let mut answered = answered.await?;
        // Fail closed (#1895, #1899): a watch's turn never proposes anything for a linked daemon, not even
        // to a mandate (which never covers one), whatever the gateway answered.
        if turn.cause == CoordinatorTurnCause::Watch
            && let GatewayCall::Gated(GatedCall { daemon, args, .. }) = &answered
            && (daemon.is_some() || is_first_use(args.as_ref()) || routed_daemon_of(args.as_ref()).is_some())
        {
            answered = watch_turn_denied("a turn a watch started proposes nothing on a linked daemon").into();
        }
        let answer = match answered {
            GatewayCall::Gated(gated) => return self.propose(live, turn, binding, &call_id, gated, &args).await,
            GatewayCall::Answered(answer) => answer,
        };
        let result = CoordinatorEventToolResult {
            call_id: call_id.clone(),
            outcome: match answer.outcome {
                GatewayOutcome::Ok => CoordinatorToolOutcome::Ok,
                GatewayOutcome::Error => CoordinatorToolOutcome::Error,
                GatewayOutcome::Denied => CoordinatorToolOutcome::Denied,
            },
            result_digest: answer.result_digest.clone().filter(|digest| !digest.is_empty()),
            refs: answer.refs.clone(),
            code: short_code(answer.code.as_deref()),
            covered_by: answer.covered_by.clone().filter(|action| !action.is_empty()),
        };
        // Still outstanding unless the turn's end has already recorded it unanswered.
        let entry = turn.call(&call_id);
        // Rechecked now that the read is done: a turn or session that ended under it gets no result.
        let gone = withheld(live, turn, binding);
        let journal = {
            let (me, live) = (self.clone(), live.clone());
            async move {
                let written = me.append(&live, by_daemon(result)).await;
                if let Err(error) = &written {
                    me.warn("coordinator tool result could not be journaled", &live.thread_id, error);
                }
                written.is_ok()
            }
        };
        let effect = effect.take();
        let landed = if let Some(effect) = effect {
            // The covered call passed its last check, so it may have changed something: what it came to is
            // journaled whatever happened to the turn meanwhile (the turn's end waits for it), and only its
            // delivery can be withheld.
            let written = journal.await;
            effect.resolve(written);
            written
        } else if let (Some(entry), None) = (&entry, gone) {
            // What was produced is journaled before delivery; the call stays outstanding until delivery
            // settles.
            let journaled = Promise::spawn(journal);
            *entry.journaled.borrow_mut() = Some(journaled.clone());
            journaled.await
        } else {
            let gone = gone.unwrap_or(Withheld::TurnEnded);
            turn.settled(&call_id);
            if entry.is_some() {
                let mut result = CoordinatorEventToolResult::new(call_id.clone(), CoordinatorToolOutcome::Error);
                result.code = Some(gone.code().to_owned());
                self.append(live, by_daemon(result)).await?;
            }
            return Ok(self.late(&call_id, gone));
        };
        // The turn's end took the call while its result was written: it recorded it withheld.
        let current = turn.call(&call_id);
        if !matches!((&entry, &current), (Some(entry), Some(current)) if Rc::ptr_eq(entry, current)) {
            let why = withheld(live, turn, binding).unwrap_or(Withheld::TurnEnded);
            return Ok(self.late(&call_id, why));
        }
        turn.settled(&call_id);
        // Final delivery: the captured turn and session, and the owner's authority, checked once more now
        // that the journal has the result. Nothing is awaited between this check and the return.
        let holds = |method: &str| {
            let gateway = self.gateway();
            gateway.holds(&turn.actor, method, answer.authority, answer.grants)
        };
        let ended = withheld(live, turn, binding)
            .or_else(|| (!answer.method.as_deref().is_none_or(holds)).then_some(Withheld::AuthInvalid));
        if !landed {
            return Ok(self.late(&call_id, ended.unwrap_or(Withheld::TurnEnded)));
        }
        self.settle_delivery(live, turn, &call_id, ended.map(Withheld::code));
        if let Some(ended) = ended {
            return Ok(self.late(&call_id, ended));
        }
        let mut result = CoordinatorToolsCallResult::new(call_id, CoordinatorToolOutcome::Denied, self.iso_now());
        result.outcome = match answer.outcome {
            GatewayOutcome::Ok => CoordinatorToolOutcome::Ok,
            GatewayOutcome::Error => CoordinatorToolOutcome::Error,
            GatewayOutcome::Denied => CoordinatorToolOutcome::Denied,
        };
        result.result = answer.result.filter(|_| answer.outcome == GatewayOutcome::Ok);
        result.code = answer.code.filter(|code| !code.is_empty());
        result.message = answer.message.filter(|message| !message.is_empty());
        Ok(result)
    }

    /// Record how a call's delivery came out (`withheld`: why it was not delivered) without holding up
    /// the answer; the turn's end waits for it so it lands before `turn.finished` (and before any close).
    pub(super) fn settle_delivery(
        &self,
        live: &Rc<Live>,
        turn: &RunningTurn,
        call_id: &str,
        withheld: Option<&'static str>,
    ) {
        let delivery = match withheld {
            Some(_) => CoordinatorToolDelivery::Withheld,
            None => CoordinatorToolDelivery::Delivered,
        };
        let mut delivered = CoordinatorEventToolDelivered::new(call_id.to_owned(), delivery);
        delivered.code = withheld.map(str::to_owned);
        let (me, live) = (self.clone(), live.clone());
        let recorded = Promise::spawn(async move {
            if let Err(error) = me.append(&live, by_daemon(delivered)).await {
                me.warn(
                    "coordinator tool delivery could not be journaled",
                    &live.thread_id,
                    &error,
                );
            }
        });
        turn.settling.borrow_mut().push(recorded);
    }

    /// What `tool` answers, from the service or the gateway.
    #[allow(clippy::too_many_arguments, reason = "the call and what it belongs to")]
    async fn answer(
        &self,
        live: &Rc<Live>,
        turn: &Rc<RunningTurn>,
        binding: &Rc<SessionBinding>,
        call_id: &str,
        tool: &str,
        args: &Json,
        agent_id: Option<String>,
        effect: &Rc<RefCell<Option<Resolver<bool>>>>,
    ) -> Result<GatewayCall> {
        // Why the call must not be made, or answered, now: its turn or session ended, or the turn's end
        // took it. Synchronous; asked before the call is made and, for a covered draft call, again at its
        // effect boundary.
        let stopped = {
            let (live, turn, binding, call_id) = (live.clone(), turn.clone(), binding.clone(), call_id.to_owned());
            move || {
                let taken = || turn.call(&call_id).is_none().then_some(Withheld::TurnEnded);
                let why = withheld(&live, &turn, &binding).or_else(taken)?;
                Some(why.code().to_owned())
            }
        };
        // Checked before the call is made, not only once it answers.
        if let Some(why) = stopped() {
            return Ok(GatewayAnswer::denied("RUN_STATE", why).into());
        }
        let watch_turn = turn.cause == CoordinatorTurnCause::Watch;
        // A turn a watch started may only read and notify, unless a mandate covers the call (#1895).
        if watch_turn && let Some(narrowed) = grants::watch_turn_refusal(tool) {
            return Ok(watch_turn_denied(narrowed).into());
        }
        if tool == COORDINATOR_WATCH_TOOL {
            return self.watch_run(live, turn, call_id, args).await;
        }
        if tool == COORDINATOR_NOTIFY_TOOL {
            return Ok(self.notify_user(live, turn, call_id, args).await?.into());
        }
        // The draft approvals in force in this thread, as the journal has them now. Which draft actions had
        // started is taken first: one started after it (a discard, or another create or open of the
        // workflow) ends what this call read, and the call's effect-boundary check refuses then.
        let epochs = self.0.draft_epochs.borrow().clone();
        let thread = self.thread(&live.thread_id).await?.map(Rc::new);
        let open = thread
            .clone()
            .filter(|thread| thread.status != CoordinatorThreadStatus::Closed);
        let in_force = {
            let (me, thread_id) = (self.clone(), live.thread_id.clone());
            move |grant: &crate::gateway::CoordinatorDraftGrant| {
                let key = grants::draft_epoch_key(&thread_id, &grant.workflow_id);
                let started = me.0.draft_epochs.borrow().get(&key).copied().unwrap_or(0);
                started == epochs.get(&key).copied().unwrap_or(0)
            }
        };
        let begin = {
            let (turn, effect, call_id) = (turn.clone(), effect.clone(), call_id.to_owned());
            move || {
                let Some(entry) = turn.call(&call_id).filter(|_| effect.borrow().is_none()) else {
                    return;
                };
                let (journaled, settle) = Promise::with_resolver();
                *entry.journaled.borrow_mut() = Some(journaled);
                *effect.borrow_mut() = Some(settle);
            }
        };
        let (drafts, daemons, views) = (open.clone(), open.clone(), open);
        let scope = CoordinatorCallScope {
            thread_id: live.thread_id.clone(),
            draft_grant: Rc::new(move |workflow_id| draft_grant(drafts.as_deref()?, workflow_id)),
            daemon_grant: Some(Rc::new(move |daemon| daemon_grant(daemons.as_deref()?, daemon))),
            // The view approvals in force in this thread (#1974): a revision of a covered view is made at
            // once.
            view_grant: Some(Rc::new(move |view_id| view_grant(views.as_deref()?, view_id))),
            // A linked daemon is used only through a link this thread's owner enrolled (#1899).
            owner: thread.map(|thread| thread.owner.clone()),
            // A watch's turn reads only a linked daemon already approved, and proposes nothing there.
            watch_turn,
            in_force: Some(Rc::new(in_force)),
            ended: Some(Rc::new(stopped)),
            begin: Some(Rc::new(begin)),
        };
        let current = {
            let (live, turn, binding) = (live.clone(), turn.clone(), binding.clone());
            move || withheld(&live, &turn, &binding).is_none()
        };
        let context = CoordinatorMemoryCall {
            thread_id: live.thread_id.clone(),
            turn_id: turn.id.clone(),
            call_id: call_id.to_owned(),
            agent_id,
            live: Rc::new(current),
        };
        let gateway = self.gateway();
        Ok(gateway.call(&turn.actor, tool, args, Some(&scope), Some(context)).await)
    }
}
