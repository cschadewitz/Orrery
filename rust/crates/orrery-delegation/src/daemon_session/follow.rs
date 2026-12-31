//! Following an admitted remote run to its end: its log, its questions, its collaboration, and its cancel.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, OrreryError, Promise, Result, json};
use orrery_contracts::acp::{PermissionOption, PermissionOptionKind, RequestPermissionRequest, ToolCallUpdate};
use orrery_contracts::agents::{PermissionInvocation, TurnCollaboration, TurnContext};
use orrery_model::{
    AgentUpdateSummary, OrreryEventPayload, PeerAttempt, PeerBinding, PeerBindingStep, PeerCloseReason,
    PeerParticipantState, PeerScope, PeerScopeRun,
};
use orrery_protocol::{InputsListResult, OpenInputView, RunsEventsResult, RunsGetResult};
use orrery_sys::crypto::random_uuid;

use super::remote::Bound;
use super::settle::ended;
use super::{Ended, Followed, ForwardedAnswer, Session, Turn, TurnBridge};
use crate::peer_bridge::{LocalPeerBridgeEnd, PeerBridge};
use crate::peer_bridge_remote::RemotePeerBridgeEnd;
use crate::receipts::DelegationReceiptOutcome as Outcome;
use crate::remote_client::{RemoteFault, RemoteUnreachable, js_string};

/// Refusals of `inputs.answer` that decide nothing: the answer is sent again while its question is open.
const ANSWER_AGAIN: [&str; 2] = ["RUN_LEASED_ELSEWHERE", "STORE_LOCK_TIMEOUT"];
/// Event pages read per follow round, so a long log cannot hold the loop past its checks.
const MAX_PAGES_PER_ROUND: usize = 50;
/// How deep a remote input's run may sit below the delegated run.
const MAX_CHILD_DEPTH: usize = 8;

/// How far a run was read.
#[derive(Default)]
struct Read {
    cursor: Option<i64>,
    /// Once a terminal event is seen it stays seen: the cursor is past it, so a lost read of the authoritative
    /// result must be retried, never followed by more pages.
    terminal: bool,
    /// The questions already forwarded.
    asked: Rc<RefCell<HashSet<String>>>,
}

/// What became of a remote question.
#[derive(PartialEq)]
enum Forwarded {
    Done,
    /// Whether it is this turn's could not be read: it is to be asked at a later poll.
    Later,
}

/// A remote agent's update as the parent run logs it, without the media the remote run kept (#2536): those
/// bytes are in the remote's store under the remote run's id. Bringing them over is #2543.
fn relayed_update(update: AgentUpdateSummary) -> AgentUpdateSummary {
    AgentUpdateSummary {
        media: None,
        media_omitted: None,
        ..update
    }
}

impl Session {
    pub(super) async fn follow(self: &Rc<Self>, turn: &Rc<Turn>, bound: &Bound) -> Result<Followed> {
        let (remote, run_id) = (&self.remote, &turn.run_id);
        let mut read = Read::default();
        let mut lost = false;
        loop {
            if bound.aborted() || turn.cancelled.get() {
                turn.cancelled.set(true);
                if self.cancel_run(turn, "cancelled by the delegating run").await.is_some() {
                    self.pump(turn, true).await;
                }
                return Ok(Followed::Cancelled);
            }
            if self.now() > bound.deadline {
                return Ok(Followed::TimedOut);
            }
            if self.closing.borrow().is_some() {
                let message = "the delegating session was closed while its remote run was followed";
                return Err(OrreryError::new(ErrorCode::AgentTransport, message)
                    .with_details(json!({ "profile": remote.profile, "remoteRunId": run_id })));
            }
            let failure = turn.failure.borrow().clone();
            if let Some(failure) = failure {
                // The parent parked or failed on a forwarded question: the remote run must not go on waiting
                // for an answer nobody will send through this turn.
                turn.cancelled.set(true);
                self.cancel_run(turn, "the delegating step stopped on a forwarded question")
                    .await;
                // Another question may have failed meanwhile: the last failure is the turn's.
                let last = turn.failure.borrow().clone();
                return Err(last.unwrap_or(failure));
            }
            match self.round(turn, bound, &mut read).await {
                Ok(Some(ended)) => return Ok(Followed::Ended(ended)),
                Ok(None) => {
                    if std::mem::take(&mut lost) {
                        self.note(format!("Reattached to run {run_id} on {}.", remote.name));
                    }
                }
                Err(error) => match RemoteFault::of(&error) {
                    // A read that raced a write to the remote run's log (`RUN_STATE`) is read again.
                    Some(fault) if fault.code == "RUN_STATE" => {}
                    None if remote.transport.failed().is_none() => {
                        if !lost && !bound.aborted() {
                            lost = true;
                            let name = &remote.name;
                            self.note(format!("Lost the connection to {name}; reattaching to run {run_id}."));
                        }
                    }
                    _ => return Err(remote.fault(error)),
                },
            }
            bound.sleep(remote.poll_ms).await;
        }
    }

    /// One poll of the run: the pages the cursor has (a bounded number per round), then the open questions;
    /// each is idempotent to repeat. How the run ended, once it has.
    async fn round(self: &Rc<Self>, turn: &Rc<Turn>, bound: &Bound, read: &mut Read) -> Result<Option<Ended>> {
        let remote = &self.remote;
        for _ in 0..MAX_PAGES_PER_ROUND {
            if read.terminal {
                break;
            }
            let mut params = json!({ "runId": turn.run_id });
            if let Some(cursor) = read.cursor {
                params["after"] = json!(cursor);
            }
            params["limit"] = json!(200);
            let page: RunsEventsResult = remote.ask("runs.events", params, remote.within(bound)).await?;
            for event in page.events {
                read.terminal |= matches!(
                    event.payload,
                    OrreryEventPayload::RunCompleted(_)
                        | OrreryEventPayload::RunFailed(_)
                        | OrreryEventPayload::RunCancelled(_)
                );
                self.relay(event.payload);
            }
            read.cursor = page.next_cursor.or(read.cursor);
            if !page.has_more {
                break;
            }
        }
        if read.terminal {
            if let Some(ended) = self.result(&turn.run_id, bound).await? {
                // The run ended: what its agents sent last still crosses, then their mirrors close.
                self.pump(turn, true).await;
                return Ok(Some(ended));
            }
            // The log said it ended, and the run was taken up again since: follow it on.
            read.terminal = false;
        }
        let params = json!({ "runId": turn.run_id });
        let open: InputsListResult = remote.ask("inputs.list", params, remote.within(bound)).await?;
        for input in open.inputs {
            let answer = turn.answers.borrow().get(&input.id).cloned();
            if let Some(answer) = answer {
                // Answered here and still open there: the answer was lost on the way (#2606).
                self.send_answer(answer, turn);
            } else if read.asked.borrow_mut().insert(input.id.clone()) {
                let (session, turn, asked) = (self.clone(), turn.clone(), read.asked.clone());
                // What it notes before its first wait comes before anything this round notes.
                drop(Promise::start(async move {
                    let id = input.id.clone();
                    if session.forward(input, turn).await == Forwarded::Later {
                        asked.borrow_mut().remove(&id);
                    }
                }));
            }
        }
        // The delegation bridge (#376): one pass both ways on every poll. A pass that fails on the way (a lost
        // connection) is taken up again at the next one; it never fails the turn.
        self.pump(turn, false).await;
        Ok(None)
    }

    /// The run's authoritative result, or `None` while it is not ended.
    async fn result(&self, run_id: &str, bound: &Bound) -> Result<Option<Ended>> {
        let params = json!({ "runId": run_id });
        let state: RunsGetResult = self.remote.ask("runs.get", params, self.remote.within(bound)).await?;
        Ok(ended(state.run.status).map(|status| Ended {
            status,
            error: state.run.error,
        }))
    }

    /// One remote event as this session's update: the remote agents' own, and step milestones.
    fn relay(&self, payload: OrreryEventPayload) {
        let name = &self.remote.name;
        match payload {
            OrreryEventPayload::AgentUpdate(agent) => self.emit(relayed_update(agent.update)),
            OrreryEventPayload::StepScheduled(step) => {
                self.note(format!("{name}: step {} started.", step.node_id));
            }
            OrreryEventPayload::StepFailed(step) => {
                let retried = if step.will_retry { " and will be retried" } else { "" };
                self.note(format!("{name}: a step failed{retried}."));
            }
            OrreryEventPayload::RunPaused(_) => {
                self.note(format!("{name}: the run is waiting for an answer."));
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------ questions

    /// Whether `run_id` is the delegated run or one of its descendants, by the remote's own run records (each
    /// child names its parent): an input is answered only on a run this turn owns.
    async fn owns(&self, turn: &Turn, run_id: &str) -> Result<bool> {
        let bound = turn.bound();
        let mut chain = Vec::new();
        let mut id = run_id.to_owned();
        for _ in 0..MAX_CHILD_DEPTH {
            if turn.owned.borrow().contains(&id) {
                turn.owned.borrow_mut().extend(chain);
                return Ok(true);
            }
            let params = json!({ "runId": id });
            let state: RunsGetResult = self.remote.ask("runs.get", params, self.remote.within(&bound)).await?;
            let Some(parent) = state.run.parent_run_id.filter(|parent| !parent.is_empty()) else {
                return Ok(false);
            };
            chain.push(std::mem::replace(&mut id, parent));
        }
        Ok(false)
    }

    /// Ask the parent an open remote input, and answer it on the remote with what the parent chose.
    async fn forward(self: Rc<Self>, input: OpenInputView, turn: Rc<Turn>) -> Forwarded {
        match self.owns(&turn, &input.run_id).await {
            Ok(_) if !self.may_answer(&turn) => {}
            Ok(true) => self.ask_parent(input, turn).await,
            Ok(false) => {
                let fields = json!({
                    "profile": self.remote.profile, "runId": turn.run_id, "inputRunId": input.run_id,
                });
                self.logger.warn("remote input not on the delegated run", fields);
            }
            Err(error) => {
                // Not provable now (a lost connection, a busy log): the next poll that sees it open tries again.
                let fields = json!({
                    "profile": self.remote.profile, "inputRunId": input.run_id, "error": js_string(&error),
                });
                self.logger.debug("remote input's run could not be read yet", fields);
                return Forwarded::Later;
            }
        }
        Forwarded::Done
    }

    /// Whether the turn may still ask and answer the remote's questions.
    fn may_answer(&self, turn: &Turn) -> bool {
        !turn.cancelled.get() && !turn.abort.signal().aborted() && self.now() <= turn.deadline
    }

    async fn ask_parent(self: &Rc<Self>, input: OpenInputView, turn: Rc<Turn>) {
        let name = &self.remote.name;
        let Some(ask_permission) = self.ask_permission.as_ref().filter(|_| !input.options.is_empty()) else {
            self.note(format!("{name} asks \"{}\"; answer it on that daemon.", input.question));
            return;
        };
        let signal = turn.abort.signal();
        // The same shape as an ACP agent's permission ask, so the parent's live and parked question flows take
        // it unchanged. Every option is a one-time choice: a remote gate's answer is never a standing rule here.
        let tool_call = ToolCallUpdate::new(format!("remote:{}", input.id))
            .with_title(format!("{name}: {}", input.question))
            .with_kind("other")
            .with_status("pending")
            .with(
                "rawInput",
                json!({ "remoteRunId": input.run_id, "remoteRequestId": input.id, "kind": input.kind }),
            );
        let options = input.options.iter().map(|option| {
            let kind = match option.destructive {
                Some(true) => PermissionOptionKind::RejectOnce,
                _ => PermissionOptionKind::AllowOnce,
            };
            PermissionOption::new(&option.id, &option.label, kind)
        });
        let request = RequestPermissionRequest::new(&self.acp_session_id, tool_call, options.collect());
        let invocation = PermissionInvocation {
            session_id: self.id.clone(),
            turn_id: turn.id.clone(),
            invocation_id: random_uuid(),
            signal: signal.clone(),
            on_answer_note: None,
            on_note: None,
        };
        let chosen = match ask_permission(request, Some(invocation), None).await {
            Ok(chosen) => chosen,
            Err(error) => {
                if !signal.aborted() {
                    *turn.failure.borrow_mut() = Some(error);
                }
                return;
            }
        };
        let Some(chosen) = chosen else {
            return;
        };
        if !input.options.iter().any(|option| option.id == chosen) {
            return;
        }
        let id = input.id.clone();
        let answer = Rc::new(ForwardedAnswer {
            input,
            option_id: chosen,
            sending: Cell::new(false),
        });
        turn.answers.borrow_mut().insert(id, answer.clone());
        self.send_answer(answer, &turn);
    }

    /// Send the parent's answer, unless it is on its way already or the turn is being cancelled. An answer that
    /// got no reply, or met a remote
    /// that was only busy, stays in `Turn::answers`: the follow loop sends it again once it reads the question
    /// as still open (#2606). It names the question exactly as the parent was asked it, so it can never answer
    /// another one.
    fn send_answer(self: &Rc<Self>, answer: Rc<ForwardedAnswer>, turn: &Rc<Turn>) {
        if !self.may_answer(turn) || answer.sending.replace(true) {
            return;
        }
        let (session, turn) = (self.clone(), turn.clone());
        drop(Promise::start(async move {
            let (remote, input) = (&session.remote, &answer.input);
            let mut params = json!({ "requestId": input.id, "runId": input.run_id, "optionId": answer.option_id });
            if let Some(live) = &input.live {
                params["live"] = json!(live.target);
            }
            params["resume"] = json!(true);
            // The remote re-drives its run under the answer and replies once it parks again or ends; the wait is
            // bounded by this turn, and the follow loop sees the outcome either way.
            let within = remote.within_at_most(&turn.bound(), i64::MAX);
            let Err(error) = remote.client.call("inputs.answer", params, within).await else {
                return;
            };
            let refused = RemoteFault::of(&error).map(|fault| fault.code.as_str());
            if refused == Some("INPUT_ANSWERED") {
                return;
            }
            if RemoteUnreachable::of(&error).is_some() || refused.is_some_and(|code| ANSWER_AGAIN.contains(&code)) {
                answer.sending.set(false);
                return;
            }
            // Refused for good: it stays marked as sent, so it is not sent again.
            let fields = json!({ "profile": remote.profile, "error": js_string(&error) });
            session.logger.warn("forwarded answer refused", fields);
            session.note(format!(
                "{} did not take the answer to \"{}\".",
                remote.name, input.question
            ));
        }));
    }

    // ------------------------------------------------------------------ cancel

    /// The cancel of the turn's run: sent now, or already on its way. The run's terminal status once seen. From
    /// here on the turn answers nothing (#2606): an answer resumes the remote run, so its questions are
    /// withdrawn, and an answer still on its way is given up, before the remote is asked to cancel. What the
    /// remote already took cannot be recalled.
    pub(super) fn cancel_run(self: &Rc<Self>, turn: &Turn, reason: &'static str) -> Promise<Option<Outcome>> {
        turn.abort.abort_default();
        let mut cancelling = turn.cancelling.borrow_mut();
        let cancelling = cancelling.get_or_insert_with(|| {
            let (session, run_id) = (self.clone(), turn.run_id.clone());
            Promise::spawn(async move { session.settler.cancel_and_confirm(&run_id, reason).await })
        });
        cancelling.clone()
    }

    // ------------------------------------------------------------------ collaboration

    /// The delegation bridge of a turn whose step is in a collaboration group (#376): this daemon's scope as
    /// home, the delegated run's on the remote over this session's connection. Mirrors of the remote run's
    /// participants register here under the delegated step's binding, and act under the root run's owner; every
    /// remote call is bounded by the turn. Nothing it needs is held only in memory: a new bridge (a reattached
    /// session, or one recovered from the receipt) reads the mirrors and forwarded copies back from both
    /// journals. `None` without a peer service or an origin, which `check_turn` refuses.
    pub(super) fn bridge_for(
        &self,
        turn: &TurnContext,
        collaboration: &TurnCollaboration,
        run_id: &str,
        bound: &Bound,
    ) -> Option<TurnBridge> {
        let scope = &collaboration.scope;
        let home = LocalPeerBridgeEnd {
            service: self.peers.clone()?,
            scope: PeerScope::Run(PeerScopeRun {
                scope_id: scope.scope_id.clone(),
                root_run_id: scope.root_run_id.clone(),
            }),
            workspace_id: self.origin_workspace_id.clone()?,
            group: collaboration.group.clone(),
            binding: PeerBindingStep {
                run_id: turn.run_id.clone(),
                delegation_id: turn.delegation_id.clone(),
                node_id: turn.node_id.clone(),
                branch_key: None,
            },
            attempt: PeerAttempt::new(turn.step_run_id.clone()),
            owner_principal_id: collaboration.owner_principal_id.clone(),
            own_copies_only: false,
        };
        let (remote, bound) = (self.remote.clone(), bound.clone());
        let far = RemotePeerBridgeEnd {
            call: Rc::new(move |method, params: Json| {
                let (remote, within) = (remote.clone(), remote.within(&bound));
                Box::pin(async move { remote.client.call(method, params, within).await })
            }),
            run_id: run_id.to_owned(),
            group: collaboration.group.clone(),
            workspace_id: self.binding.workspace_id.clone(),
        };
        Some(TurnBridge {
            bridge: PeerBridge::new(Rc::new(home), Rc::new(far), collaboration.limits),
            scope_id: scope.scope_id.clone(),
            delegation_id: turn.delegation_id.clone(),
        })
    }

    /// One pass of the turn's bridge, if it has one. Never fails: a pass that stopped part way is logged and
    /// taken up again by the next. `last` (the remote run ended): after the pass, the mirrors this step holds
    /// of the remote run's participants are closed, as those participants are on the remote, so nothing more
    /// waits for them here.
    async fn pump(&self, turn: &Turn, last: bool) {
        let Some(bridged) = &turn.bridge else { return };
        let pass = bridged.bridge.pump().await;
        let mut fields = json!({ "profile": self.remote.profile, "remoteRunId": turn.run_id });
        if pass.interrupted.is_some() {
            self.logger
                .warn("delegation bridge pass stopped; the next poll goes on", fields);
            return;
        }
        if pass.mirrored + pass.forwarded + pass.refused + pass.closed > 0 {
            let mut counted = fields.clone();
            for (name, count) in [
                ("mirrored", pass.mirrored),
                ("forwarded", pass.forwarded),
                ("replayed", pass.replayed),
                ("refused", pass.refused),
                ("closed", pass.closed),
            ] {
                counted[name] = json!(count);
            }
            self.logger.debug("delegation bridge pass", counted);
        }
        if !last {
            return;
        }
        if let Err(error) = self.close_mirrors(bridged).await {
            // They stay open; the run's end or a later sweep closes them.
            fields["error"] = json!(js_string(&error));
            self.logger.warn("delegation bridge mirrors not closed", fields);
        }
    }

    async fn close_mirrors(&self, bridged: &TurnBridge) -> Result<()> {
        let Some(service) = &self.peers else { return Ok(()) };
        for snapshot in service.participants(&bridged.scope_id).await? {
            let participant = snapshot.participant;
            let from = participant.bridged.as_ref().map(|origin| &origin.workspace_id);
            if participant.state != PeerParticipantState::Closed
                && from == Some(&self.binding.workspace_id)
                && matches!(&participant.binding, PeerBinding::Step(step) if step.delegation_id == bridged.delegation_id)
            {
                let id = &participant.participant_id;
                service.close(&bridged.scope_id, id, PeerCloseReason::RunEnded).await?;
            }
        }
        Ok(())
    }
}

impl Turn {
    /// What a call made for a forwarded question is bounded by.
    fn bound(&self) -> Bound {
        Bound {
            deadline: self.deadline,
            signal: Some(self.abort.signal()),
        }
    }
}
