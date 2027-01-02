//! One prompt: the turn it starts, how the turn is cancelled, and what became of what it was
//! running.

use std::pin::pin;
use std::rc::Rc;
use std::time::Duration;

use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use orrery_base::{AbortController, AbortSignal, ErrorCode, LocalBoxFuture, OrreryError, Promise, Result, Timeout};
use orrery_contracts::acp::{ContentBlock, StopReason};
use orrery_contracts::agents::{PermissionInfo, PromptInput, PromptOptions, TurnCancel, TurnContext, TurnResult};
use orrery_guards::judged_lane::AdviceAsk;
use orrery_guards::permissions::permission_rule_record;
use orrery_model::permission::JudgedAdviceKind;
use orrery_sys::crypto::random_uuid;
use serde_json::{Map, Value, json};

use crate::codex_app_server_client::CodexRpcError;
use crate::codex_app_server_config::CodexSandboxMode;
use crate::codex_protocol::v0_180_0::types::ReviewTarget;
use crate::json::{text, to_json};
use crate::start::start;

use super::asks::advised;
use super::items::codex_usage_update;
use super::outcomes::{codex_review_target, codex_stop_reason};
use super::restart::is_restart_cancelled;
use super::state::{ActiveTurn, Connection, HeldWords, Protection, Session, item_of, reason_of};

/// `Promise.race([first, second])`: the outcome of whichever settled first, the first of them when
/// both had when the race began.
pub(super) async fn first_settled<T: 'static>(
    first: impl Future<Output = T> + 'static,
    second: impl Future<Output = T> + 'static,
) -> T {
    let racing: [LocalBoxFuture<'static, T>; 2] = [Box::pin(first), Box::pin(second)];
    let mut racing: FuturesUnordered<_> = racing.into_iter().collect();
    match racing.next().await {
        Some(outcome) => outcome,
        None => std::future::pending().await,
    }
}

/// A prompt's turn, as the session was asked to run it.
struct Asked {
    blocks: Vec<ContentBlock>,
    /// A person's words that wait for this prompt.
    held: Vec<Rc<HeldWords>>,
    review: Option<ReviewTarget>,
    output_schema: Option<Map<String, Value>>,
}

impl Session {
    /// Refused once the session broke or closed.
    pub fn still_open(&self) -> Result<()> {
        if let Some(broken) = self.broken() {
            return Err(broken);
        }
        if self.closing.get() {
            return Err(OrreryError::new(ErrorCode::RunState, "the session is closed"));
        }
        Ok(())
    }

    /// Whether what a cancelled turn left running keeps the session from taking another prompt
    /// (#1299).
    pub fn takes_nothing_more(&self) -> bool {
        self.cancel_not_carried_out.get() || !self.unsettled.borrow().is_empty()
    }

    fn takes_a_prompt(&self) -> Result<()> {
        self.still_open()?;
        let busy = |why| Err(OrreryError::new(ErrorCode::RunState, why));
        if self.active.borrow().is_some() {
            return busy("a prompt turn is already active on this session");
        }
        if self.running_command.get() {
            return busy("a command step is running on this session");
        }
        if self.rewinding.get() {
            return busy("the session's thread is being rewound");
        }
        if self.cancel_not_carried_out.get() {
            return Err(self.refusal(
                ErrorCode::RunState,
                "Codex ran a command to completion after Orrery cancelled its turn; Orrery takes no further prompt \
                 on this session. Close it, and check what the command changed before going on",
                json!({ "reason": "codex-cancel-not-carried-out" }),
            ));
        }
        let unsettled = self.unsettled.borrow().len();
        if unsettled > 0 {
            return Err(self.refusal(
                ErrorCode::RunState,
                "a command from a cancelled turn may still be running (Codex has not reported it ended); Orrery takes \
                 no further prompt on this session. Close it, and check the workspace before going on",
                json!({ "reason": "codex-cancel-unconfirmed", "commands": unsettled }),
            ));
        }
        Ok(())
    }

    /// The review a prompt asks for, if any. A code review (#1176) runs only on a thread that cannot
    /// write, and asks for no shape.
    fn review_asked(&self, options: &PromptOptions) -> Result<Option<ReviewTarget>> {
        let Some(review) = &options.review else { return Ok(None) };
        let sandbox = self.opts().thread.sandbox;
        let refuse = |why: &str| Err(self.refusal(ErrorCode::NotSupported, why, Value::Null));
        if sandbox != CodexSandboxMode::ReadOnly {
            return refuse(&format!(
                "a code review runs only in a session opened read-only; this one's sandbox is {}",
                sandbox.as_str()
            ));
        }
        if options.output_schema.is_some() {
            return refuse("a code review takes no output schema");
        }
        codex_review_target(self.agent_id(), review).map(Some)
    }

    /// A delegated run's task (#1187): the judge's advice on it, recorded beside the turn, once per
    /// step at its first turn. Only the task as the step's template rendered it, never the assembled
    /// prompt, and nothing of a task that holds a protected value (#363). It answers nothing: the
    /// turn goes ahead whatever the judge says, and a typed rule is what would stop a call that
    /// follows.
    fn advise_on_prompt(self: &Rc<Self>, step: &TurnContext, signal: Option<AbortSignal>) {
        if self.setup.lanes.prompt.is_none() || step.sensitive || step.follow_up != 0 || step.task.is_empty() {
            return;
        }
        let mut evidence = Map::new();
        evidence.insert("from".into(), "delegation".into());
        evidence.insert("task".into(), step.task.as_str().into());
        let ask = AdviceAsk {
            about: JudgedAdviceKind::IncomingPrompts,
            title: "A task from another daemon".to_owned(),
            evidence,
        };
        let session = self.clone();
        drop(start(async move {
            let advice = session.setup.lanes.prompt.as_ref()?;
            let policy = (session.setup.policy_for_ask)().await.ok()?;
            let signal = signal.unwrap_or_else(|| AbortController::new().signal());
            let said = advice.advise(&policy, &ask, &signal).await?;
            session.on_permission(PermissionInfo {
                title: "Incoming prompt".to_owned(),
                decision: "prompt:judged:advisory".to_owned(),
                rule: Some(permission_rule_record(&advised(said))),
                ..PermissionInfo::default()
            });
            Some(())
        }));
    }

    pub async fn prompt(self: &Rc<Self>, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        self.takes_a_prompt()?;
        if options.signal.as_ref().is_some_and(AbortSignal::aborted) {
            return Err(OrreryError::new(
                ErrorCode::Cancelled,
                reason_of(options.signal.as_ref()),
            ));
        }
        let review = self.review_asked(&options)?;
        if let Some(step) = options.turn.as_ref().filter(|_| review.is_none()) {
            self.advise_on_prompt(step, options.signal.clone());
        }
        let mut blocks = input.into_blocks();
        if let Some(other) = blocks.iter().find(|block| !matches!(block, ContentBlock::Text(_))) {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                format!(
                    "agent {}: the Codex app-server driver takes text prompts only, not {}",
                    self.agent_id(),
                    other.kind()
                ),
            ));
        }
        // A person's decline reasons that missed their turn go first (#1174). They are dropped only
        // once Codex accepts a turn/start carrying them; a note that arrives meanwhile waits.
        let held = if review.is_some() {
            Vec::new()
        } else {
            self.undelivered.borrow().clone()
        };
        blocks.splice(0..0, held.iter().map(|words| ContentBlock::text(&*words.text)));
        let asked = Asked {
            blocks,
            held,
            review,
            output_schema: options.output_schema,
        };
        let started = self.now();
        // Only limits Codex reports during this turn can name the window a failure ran into.
        let limits_at_start = self.limit_seq.get();
        self.limit_reports.borrow_mut().clear();
        let turn = ActiveTurn::new(
            asked.review.is_some(),
            options
                .turn
                .as_ref()
                .map(|turn| turn.deliverables.clone())
                .unwrap_or_default(),
            options.turn.as_ref().map(|turn| Protection {
                sensitive: turn.sensitive,
                values: turn.protected_values.clone().unwrap_or_default(),
            }),
        );
        *self.active.borrow_mut() = Some(turn.clone());
        let aborting = options.signal.as_ref().map(|signal| {
            let session = self.clone();
            signal.on_abort(move |reason| session.request_cancel(&format!("aborted: {}", reason.to_js_string())))
        });
        let deadline = options.timeout_ms.filter(|ms| *ms != 0).map(|ms| {
            let session = self.clone();
            Timeout::new(u64::try_from(ms).unwrap_or(0), move || {
                session.cancel_turn(&format!("turn timed out after {ms}ms"), true);
            })
        });
        let outcome = self.run_turn(&turn, &asked, started, limits_at_start).await;
        drop((aborting, deadline));
        turn.grace.take();
        turn.finished_early.borrow_mut().clear();
        turn.asks.abort_default();
        turn.know_turn_id();
        self.active.take();
        // However the turn ended: what it used is spent. Once a turn, not at each model call.
        self.report_token_usage();
        outcome
    }

    fn report_token_usage(&self) {
        let Some(usage) = self.token_usage.take() else { return };
        let partial = !self.subagents.borrow().is_empty();
        self.emit(codex_usage_update(&usage, partial));
    }

    /// The connection the turn starts on, or `None` once the prompt was cancelled first. The account
    /// gate, passed with no await between it and turn/start going out: a pending account re-read
    /// holds the turn until it answers, under the prompt's cancel and deadline (once either fires, no
    /// turn/start goes out). After a restart the gate runs again, since the replacement's handoff to
    /// this prompt is itself an await.
    async fn turn_connection(self: &Rc<Self>, turn: &Rc<ActiveTurn>) -> Result<Option<Rc<Connection>>> {
        loop {
            while let Some(check) = self.pending_account_check().filter(|_| !turn.cancelled()) {
                let (woken, wake) = Promise::with_resolver();
                *turn.waking.borrow_mut() = Some(wake);
                tokio::select! {
                    biased;
                    () = check => {}
                    () = woken => {}
                }
                turn.waking.take();
            }
            if turn.cancelled() {
                return Ok(None);
            }
            if let Some(broken) = self.broken() {
                return Err(broken);
            }
            if let Some(problem) = self.account_problem.borrow().clone() {
                return Err(problem);
            }
            self.still_open()?;
            if let Some(live) = self.conn() {
                return Ok(Some(live));
            }
            // It exited while this prompt waited, which has failed the prompt: nobody would follow a turn
            // that a new one started for it. The TypeScript starts it all the same.
            if turn.failed.get()
                && let Err(failure) = turn.ended.clone().await
            {
                return Err(failure);
            }
            // The last app-server exited: a new one on the same thread first.
            let restarting = {
                let (session, turn) = (self.clone(), turn.clone());
                start(async move { session.restart(&turn).await })
            };
            *self.restarting.borrow_mut() = Some(restarting.clone());
            let restarted = restarting.await;
            self.restarting.take();
            match restarted {
                // Cancelled while it restarted: no turn was started.
                Err(error) if is_restart_cancelled(&error) => return Ok(None),
                restarted => restarted?,
            }
        }
    }

    /// turn/start's outcome is unknown: Codex may be running the turn, so the session stops.
    fn unknown_start(self: &Rc<Self>, what: &str) -> OrreryError {
        let error = self.refusal(
            ErrorCode::AgentTransport,
            &format!(
                "turn/start got {what}, so whether Codex is running the turn is unknown; Orrery stops the session and \
                 takes no further prompt on it"
            ),
            Value::Null,
        );
        self.break_session(error.clone());
        error
    }

    /// Ask Codex to start the turn on `c`: its id, once Codex took it.
    async fn start_turn(self: &Rc<Self>, c: &Connection, turn: &ActiveTurn, asked: &Asked) -> Result<String> {
        let mut params = Map::new();
        params.insert("threadId".into(), self.thread_id().into());
        let method = if let Some(target) = &asked.review {
            // The review runs inline on the session's thread, which is read-only (#1176).
            params.insert("target".into(), to_json(target));
            params.insert("delivery".into(), "inline".into());
            "review/start"
        } else {
            let input = asked.blocks.iter().filter_map(|block| match block {
                ContentBlock::Text(said) => Some(json!({ "type": "text", "text": said.text, "text_elements": [] })),
                _ => None,
            });
            params.insert("clientUserMessageId".into(), random_uuid().into());
            params.insert("input".into(), input.collect());
            for (name, set) in [("model", &self.model), ("effort", &self.effort)] {
                if let Some(value) = set.borrow().as_ref().filter(|value| !value.is_empty()) {
                    params.insert(name.into(), value.as_str().into());
                }
            }
            if let Some(schema) = &asked.output_schema {
                params.insert("outputSchema".into(), Value::Object(schema.clone()));
            }
            "turn/start"
        };
        // Before turn/start answers, `ended` can only fail (the cancel grace, the connection ending),
        // and then the caller settles without waiting on the answer.
        self.may_have_run.set(true);
        let sent = c.request(method, Value::Object(params));
        let ended = turn.ended.clone();
        let ended = async move { ended.await.map(|finished| finished.turn) };
        let answer = first_settled(sent, ended).await;
        // What failed the turn says more than the closed connection's own error, and an answer that
        // came with it starts nothing.
        if turn.failed.get()
            && let Err(failure) = turn.ended.clone().await
        {
            return Err(failure);
        }
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => {
                // Codex answered with an error: it did not start the turn, and the session goes on.
                if let Some(refused) = CodexRpcError::of(&error) {
                    return Err(OrreryError::new(
                        ErrorCode::AgentProtocol,
                        format!("agent {}: Codex refused {method}: {}", self.agent_id(), refused.message),
                    )
                    .with_details(json!({ "code": refused.code })));
                }
                // No usable answer (timeout, a malformed error): Codex may be running the turn, so the
                // session ends.
                return Err(self.unknown_start(&format!("no usable answer ({})", error.message())));
            }
        };
        let turn_id = answer.get("turn").and_then(|turn| text(turn, "id"));
        match turn_id.filter(|id| !id.is_empty()) {
            Some(id) => Ok(id.to_owned()),
            None => Err(self.unknown_start("an answer without a turn id")),
        }
    }

    /// Codex took the turn: what waited on its id is settled.
    fn turn_started(self: &Rc<Self>, c: &Rc<Connection>, turn: &ActiveTurn, turn_id: &str, held: &[Rc<HeldWords>]) {
        // Codex took the turn and with it the held notes.
        self.undelivered
            .borrow_mut()
            .retain(|words| !held.iter().any(|sent| Rc::ptr_eq(sent, words)));
        *turn.turn_id.borrow_mut() = Some(turn_id.to_owned());
        self.turn_ids.borrow_mut().push(turn_id.to_owned());
        // A subagent turn taken while this turn's id was unknown is reconciled now: one whose work is
        // for another turn is stopped before anything of it is answered (#1183).
        let subagents: Vec<_> = self.subagents.borrow().values().cloned().collect();
        for sub in subagents {
            let theirs = sub.turn_id().filter(|theirs| !self.turn_was_cancelled(theirs));
            if theirs.is_some() && !sub.works_for(turn_id) {
                self.logger().warn(
                    "Codex started a subagent turn for another turn than the step's; Orrery stops it",
                    json!({ "agentId": self.agent_id(), "path": sub.path }),
                );
                self.stop_subagent_turn(Some(c), &sub);
            }
        }
        let early = turn.early_answers.borrow_mut().remove(turn_id);
        if early.is_some() {
            *turn.final_answer.borrow_mut() = early;
        }
        turn.early_answers.borrow_mut().clear();
        turn.know_turn_id();
        let finished = turn.finished_early.borrow().get(turn_id).cloned();
        if let Some(finished) = finished {
            turn.done(finished);
        } else if turn.cancelled() {
            self.interrupt(c, turn_id);
        }
    }

    /// Ask Codex to stop the session thread's turn; its subagents' turns end with it (#1183).
    fn interrupt(&self, c: &Rc<Connection>, turn_id: &str) {
        let params = json!({ "threadId": self.thread_id(), "turnId": turn_id });
        c.request_and_forget("turn/interrupt", params);
        for sub in self.subagents_of(turn_id) {
            self.stop_subagent_turn(Some(c), &sub);
        }
    }

    async fn run_turn(
        self: &Rc<Self>,
        turn: &Rc<ActiveTurn>,
        asked: &Asked,
        started: i64,
        limits_at_start: u64,
    ) -> Result<TurnResult> {
        let Some(c) = self.turn_connection(turn).await? else {
            return Ok(TurnResult {
                timed_out: turn.timed_out.get(),
                ..TurnResult::new(StopReason::Cancelled, self.now() - started)
            });
        };
        let turn_id = self.start_turn(&c, turn, asked).await?;
        self.turn_started(&c, turn, &turn_id, &asked.held);
        let finished = turn.ended.clone().await?;
        // No subagent works on past the step it worked for (#1183).
        self.settle_subagents(&turn_id).await;
        let limits = self.limits_since(limits_at_start);
        let reported = codex_stop_reason(self.agent_id(), &finished.turn, &limits)?;
        // A turn that ended after its time limit is a stopped one, also when Codex says it completed.
        let stop_reason = if finished.timed_out {
            StopReason::Cancelled
        } else {
            reported
        };
        if stop_reason == StopReason::Cancelled {
            // The turn ended: its cancel grace is over, and what remains is whether its commands did.
            turn.grace.take();
            let cancelled = TurnResult::new(stop_reason, self.now() - started);
            return Ok(TurnResult {
                timed_out: finished.timed_out,
                fork_point: Some(turn_id),
                cancel: Some(self.cancel_outcome(turn).await),
                ..cancelled
            });
        }
        let final_answer = if asked.review.is_some() {
            turn.reviews.borrow_mut().remove(&turn_id)
        } else {
            turn.final_answer
                .borrow()
                .clone()
                .filter(|_| asked.output_schema.is_some())
        };
        Ok(TurnResult {
            fork_point: Some(turn_id),
            final_answer,
            ..TurnResult::new(stop_reason, self.now() - started)
        })
    }

    pub fn request_cancel(self: &Rc<Self>, reason: &str) {
        self.cancel_turn(reason, false);
    }

    /// [`request_cancel`](Self::request_cancel), and whether the turn's own time limit is why.
    pub fn cancel_turn(self: &Rc<Self>, reason: &str, timed_out: bool) {
        let Some(turn) = self.active().filter(|turn| !turn.cancelled()) else {
            return;
        };
        *turn.cancel_reason.borrow_mut() = Some(reason.to_owned());
        turn.timed_out.set(timed_out);
        // The commands this cancel has to be shown to have ended (#1299).
        turn.cancel_owned
            .borrow_mut()
            .extend(self.open_commands.borrow().iter().cloned());
        // An ask a person is answering is answered `cancel` now (#1159).
        turn.asks.abort_default();
        // Still waiting on an account re-read: no turn was started, and none will be.
        let waking = turn.waking.borrow().clone();
        if let Some(waking) = waking {
            waking.resolve(());
            return;
        }
        // While the app-server restarts there is no turn yet: the replacement is stopped where it is,
        // and the prompt ends cancelled.
        let Some(c) = self.conn() else {
            self.wake_the_restart();
            let starting = self.starting.borrow().clone();
            if let Some(starting) = starting {
                starting.close_because("closed by Orrery: the prompt was cancelled during a restart");
            }
            return;
        };
        // Before turn/start answers there is no turn id yet; the prompt sends the interrupt then.
        if let Some(turn_id) = turn.turn_id() {
            self.interrupt(&c, &turn_id);
        }
        let grace_ms = self.setup.cancel_grace_ms;
        let (session, ending, reason) = (self.clone(), turn.clone(), reason.to_owned());
        let grace = Timeout::new(grace_ms, move || {
            // Codex ended the turn in time, and the prompt is only yet to hear of it.
            if session.prompt_is_done(&ending) {
                return;
            }
            let error = OrreryError::new(
                ErrorCode::AgentTransport,
                format!(
                    "agent '{}' did not end its turn within {grace_ms}ms of turn/interrupt ({reason}); killing it",
                    session.agent_id()
                ),
            )
            .with_details(json!({ "reason": reason, "stderr": c.proc.stderr_tail() }));
            // The caller settles now, whether turn/start has answered or not, and the process stops
            // without waiting on any reply from it.
            ending.fail(error.clone());
            session.break_session(error);
        });
        *turn.grace.borrow_mut() = Some(grace);
    }

    /// Waits until `open` says nothing is, at most the cancel grace, looking again whenever Codex
    /// reports a command or a subagent's turn started or ended.
    async fn wait_while(&self, open: impl Fn() -> bool) {
        let mut out_of_time = pin!(tokio::time::sleep(Duration::from_millis(self.setup.cancel_grace_ms)));
        loop {
            let mut news = pin!(self.command_news.notified());
            // Told of anything from here on, before looking.
            news.as_mut().enable();
            if !open() {
                return;
            }
            tokio::select! {
                biased;
                () = news => {}
                () = &mut out_of_time => return,
            }
        }
    }

    /// Whether the turn ended and nothing is left that its prompt waits for before it lets go of the
    /// cancel grace.
    fn prompt_is_done(&self, turn: &ActiveTurn) -> bool {
        let settled = |id: String| self.subagents_of(&id).is_empty() && self.subagent_commands_of(&id).is_empty();
        turn.ended.is_settled() && (turn.failed.get() || turn.turn_id().is_none_or(settled))
    }

    /// The commands still open that a subagent runs for the turn `root`.
    fn subagent_commands_of(&self, root: &str) -> Vec<String> {
        let turns = self.subagent_turns.borrow();
        let mine = |key: &&String| {
            let of = key.split('\0').next().unwrap_or_default();
            turns.get(of).is_some_and(|theirs| theirs.as_deref() == Some(root))
        };
        self.open_commands.borrow().iter().filter(mine).cloned().collect()
    }

    /// Once a turn of the session's thread ended, however it ended, the subagents still working for
    /// it are stopped (#1183): Orrery waits up to the cancel grace for Codex to report their turns and
    /// commands ended. A command still open then may run on, so, as for a cancelled turn's (#1299),
    /// the session takes no further prompt until Codex reports it ended.
    async fn settle_subagents(self: &Rc<Self>, root: &str) {
        let open = || self.subagent_commands_of(root);
        let paths = |subs: &[Rc<super::state::CodexSubagent>]| -> Vec<Value> {
            subs.iter().map(|sub| sub.path.as_str().into()).collect()
        };
        let running = self.subagents_of(root);
        if running.is_empty() && open().is_empty() {
            return;
        }
        if !running.is_empty() {
            self.logger().warn(
                "Codex subagents were still working when the step's turn ended; Orrery stops them",
                json!({ "agentId": self.agent_id(), "subagents": paths(&running) }),
            );
        }
        for sub in &running {
            self.stop_subagent_turn(self.conn().as_ref(), sub);
        }
        self.wait_while(|| !self.subagents_of(root).is_empty() || !open().is_empty())
            .await;
        let still_open = open();
        self.unsettled.borrow_mut().extend(still_open.iter().cloned());
        let still_running = self.subagents_of(root);
        if !still_open.is_empty() || !still_running.is_empty() {
            self.logger().warn(
                "Codex did not report that the stopped subagents ended; their commands may still run",
                json!({
                    "agentId": self.agent_id(),
                    "subagents": paths(&still_running),
                    "commands": items(&still_open),
                }),
            );
        }
    }

    /// Whether a cancelled turn's commands are known to have ended (#1299). Codex's `interrupted`
    /// says the turn stopped, not that a command it started did: Orrery waits up to the cancel grace
    /// for Codex to report each command in flight at the cancel ended. One still open then may run on,
    /// so the session takes no further prompt until Codex reports it ended.
    async fn cancel_outcome(&self, turn: &ActiveTurn) -> TurnCancel {
        let turn_id = turn.turn_id();
        if let Some(turn_id) = &turn_id {
            self.cancelled_turns.borrow_mut().insert(turn_id.clone());
        }
        // Only this turn's: a command from an app-server that since exited is never reported ended.
        // Read live: a command Codex reports starting during the wait is the cancel's as well.
        let prefix = format!("{}\0", turn_id.unwrap_or_default());
        let owned = || -> Vec<String> {
            let owned = turn.cancel_owned.borrow();
            owned.iter().filter(|key| key.starts_with(&prefix)).cloned().collect()
        };
        let open = || -> Vec<String> {
            let commands = self.open_commands.borrow();
            owned().into_iter().filter(|key| commands.contains(key)).collect()
        };
        self.wait_while(|| !open().is_empty()).await;
        // Read with no await before the prompt settles, so no report falls between this and the fence.
        let still_open = open();
        let ended = turn.cancel_ended.borrow();
        let mut completed = owned();
        completed.retain(|key| ended.get(key).is_some_and(|status| status == "completed"));
        self.unsettled.borrow_mut().extend(still_open.iter().cloned());
        let (outcome, why) = if !completed.is_empty() {
            self.cancel_not_carried_out.set(true);
            (
                TurnCancel::NotCarriedOut,
                "Codex ended the turn as interrupted, but reported a command in flight at the cancel as completed",
            )
        } else if !still_open.is_empty() {
            (
                TurnCancel::Unconfirmed,
                "Codex ended the turn as interrupted without reporting that its commands ended; they may still run",
            )
        } else {
            return TurnCancel::Confirmed;
        };
        self.logger().warn(
            why,
            json!({
                "agentId": self.agent_id(),
                "completed": items(&completed),
                "stillOpen": items(&still_open),
            }),
        );
        outcome
    }
}

/// The items a list of turn-and-item keys names.
fn items(keys: &[String]) -> Vec<Value> {
    keys.iter().map(|key| item_of(key).into()).collect()
}
