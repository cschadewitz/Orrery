//! Following an admitted remote run to its end: its log, its questions, its collaboration, and its cancel.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use orrery_base::{AbortController, ErrorCode, Json, OrreryError, Promise, Result, Timeout, json};
use orrery_contracts::acp::{PermissionOption, PermissionOptionKind, RequestPermissionRequest, ToolCallUpdate};
use orrery_contracts::agents::{PermissionInvocation, TurnCollaboration, TurnContext};
use orrery_model::{AgentUpdateSummary, OrreryEventPayload, PeerAttempt, PeerBindingStep, PeerScope, PeerScopeRun};
use orrery_protocol::{InputsListResult, OpenInputView, RunsEventsResult, RunsGetResult};
use orrery_sys::crypto::random_uuid;

use super::remote::Bound;
use super::settle::ended;
use super::{Ended, Followed, ForwardedAnswer, Session, Turn};
use crate::peer_bridge::{BoundedPeerBridgeEnd, LocalPeerBridgeEnd, PeerBridge, PeerBridgeEnd};
use crate::peer_bridge_remote::RemotePeerBridgeEnd;
use crate::receipts::{DelegationReceipt, DelegationReceiptOutcome as Outcome};
use crate::remote_client::{CallOptions, RemoteFault, RemoteUnreachable, js_string};

/// Refusals of `inputs.answer` that decide nothing: the answer is sent again while its question is open.
const ANSWER_AGAIN: [&str; 2] = ["RUN_LEASED_ELSEWHERE", "STORE_LOCK_TIMEOUT"];
/// How long an ended run's bridge may take to drain and close, in all, before that is left to recovery.
pub(super) const BRIDGE_FINISH_MS: i64 = 10_000;
/// The part of it the last pass may use, so that closing the mirrors always has the rest.
const BRIDGE_DRAIN_SHARE: f64 = 0.6;
const BRIDGE_FINISH_ATTEMPTS: u32 = 3;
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
/// bytes are in the remote's store under the remote run's id. `RemoteMedia` brings them over.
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
                self.cancel_run(turn, "cancelled by the delegating run").await;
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
                self.relay(event.payload, turn);
            }
            read.cursor = page.next_cursor.or(read.cursor);
            if !page.has_more {
                break;
            }
        }
        if read.terminal {
            if let Some(ended) = self.result(&turn.run_id, bound).await? {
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
        if let Some(bridge) = &turn.bridge {
            self.pump(bridge, &turn.run_id).await;
        }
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
    fn relay(&self, payload: OrreryEventPayload, turn: &Turn) {
        let name = &self.remote.name;
        match payload {
            OrreryEventPayload::AgentUpdate(agent) => {
                let media = turn.media.as_ref().map(|media| media.of(&agent.update));
                self.emit(relayed_update(agent.update), media.unwrap_or_default());
            }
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
    /// remote call is bounded by `within`, read at each call. Nothing it needs is held only in memory: a new
    /// bridge (a reattached session, or one recovered from the receipt) reads the mirrors and forwarded copies
    /// back from both journals. `None` without a peer service or an origin, which `check_turn` refuses.
    pub(super) fn bridge_for(
        &self,
        turn: &TurnContext,
        collaboration: &TurnCollaboration,
        run_id: &str,
        within: Rc<dyn Fn() -> CallOptions>,
        hold: impl Fn(Rc<dyn PeerBridgeEnd>) -> Rc<dyn PeerBridgeEnd>,
    ) -> Option<PeerBridge> {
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
        let remote = self.remote.clone();
        let far = RemotePeerBridgeEnd {
            call: Rc::new(move |method, params: Json| {
                let (remote, within) = (remote.clone(), within());
                Box::pin(async move { remote.client.call(method, params, within).await })
            }),
            run_id: run_id.to_owned(),
            group: collaboration.group.clone(),
            workspace_id: self.binding.workspace_id.clone(),
        };
        let (home, far) = (hold(Rc::new(home)), hold(Rc::new(far)));
        Some(PeerBridge::new(home, far, collaboration.limits))
    }

    /// One pass of a bridge; true once it went all the way. Never fails: a pass that stopped part way is logged
    /// and taken up again by the next.
    async fn pump(&self, bridge: &PeerBridge, run_id: &str) -> bool {
        let pass = bridge.pump().await;
        let mut fields = json!({ "profile": self.remote.profile, "remoteRunId": run_id });
        if pass.interrupted.is_some() {
            let message = "delegation bridge pass stopped; the next poll goes on";
            self.logger.warn(message, fields);
            return false;
        }
        if pass.mirrored + pass.forwarded + pass.refused + pass.closed > 0 {
            for (name, count) in [
                ("mirrored", pass.mirrored),
                ("forwarded", pass.forwarded),
                ("replayed", pass.replayed),
                ("refused", pass.refused),
                ("closed", pass.closed),
            ] {
                fields[name] = json!(count);
            }
            self.logger.debug("delegation bridge pass", fields);
        }
        true
    }

    /// The remote run was seen ended: what its agents sent last still crosses, then every mirror the bridge
    /// holds closes, here and on the remote, where nothing else would close the ones of participants still open
    /// here. Runs before the receipt is settled, so a session that died before this did leaves an `admitted`
    /// receipt whose next reader does it. It has its own bound, not the turn's: a cancelled or timed-out turn
    /// cleans up too. The bound (`bridge_finish_ms`) is on the whole of it, local journal work and remote calls
    /// alike: once it passes, nothing more is started or waited for, so it cannot hold back the receipt. Never
    /// fails. What was not closed by then stays open until that daemon's next restart, whose recovery closes
    /// the participants of ended runs.
    pub(super) async fn finish_bridge(&self, turn: &TurnContext, receipt: &DelegationReceipt) {
        let (Some(_), Some(collaboration), Some(run_id)) =
            (&receipt.collaboration, &turn.collaboration, &receipt.remote_run_id)
        else {
            return;
        };
        if !self.takes.bridge {
            return;
        }
        let total = self.bridge_finish_ms;
        let (drain, finish) = (AbortController::new(), AbortController::new());
        let _timers =
            [((total as f64 * BRIDGE_DRAIN_SHARE) as i64, &drain), (total, &finish)].map(|(ms, controller)| {
                let controller = controller.clone();
                Timeout::new(ms.max(1) as u64, move || controller.abort_default())
            });
        // The part under way: the last pass, then closing the mirrors.
        let part = Rc::new(RefCell::new(drain.signal()));
        let signal = {
            let part = part.clone();
            Rc::new(move || part.borrow().clone())
        };
        let within = {
            let signal = signal.clone();
            Rc::new(move || CallOptions {
                timeout_ms: Some(5_000),
                signal: Some(signal()),
            })
        };
        let hold = |end| -> Rc<dyn PeerBridgeEnd> {
            let signal = signal.clone();
            Rc::new(BoundedPeerBridgeEnd { end, signal })
        };
        let Some(bridge) = self.bridge_for(turn, collaboration, run_id, within, hold) else {
            return;
        };
        // Waits before another attempt; false when there is none left, or no time for it.
        let again = async |attempt: u32| {
            let bound = Bound {
                deadline: i64::MAX,
                signal: Some(signal()),
            };
            if attempt >= BRIDGE_FINISH_ATTEMPTS || bound.aborted() {
                return false;
            }
            bound.sleep(self.remote.poll_ms).await;
            !bound.aborted()
        };
        let mut attempt = 1;
        while !self.pump(&bridge, run_id).await && again(attempt).await {
            attempt += 1;
        }
        *part.borrow_mut() = finish.signal();
        attempt = 1;
        loop {
            let failed = bridge.close().await.failed;
            if failed.is_empty() {
                return;
            }
            if !again(attempt).await {
                let fields = json!({ "profile": self.remote.profile, "remoteRunId": run_id, "failed": failed });
                self.logger.warn("delegation bridge mirrors not closed", fields);
                return;
            }
            attempt += 1;
        }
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
