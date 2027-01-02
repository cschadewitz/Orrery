//! What one running session holds: its Claude Code, the turn under way and everything Claude Code reported
//! that a later message, call or control is held against.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::time::Duration;

use indexmap::IndexMap;
use orrery_base::{
    AbortController, AbortListener, ErrorCode, Listeners, OrreryError, Promise, Resolver, Result, Timeout, json, spawn,
};
use orrery_contracts::acp::SessionUpdate;
use orrery_contracts::agents::{
    AgentReportInput, HookTelemetrySource, SessionUpdateEvent, SteerOutcome, SteerResult, SubagentTask,
    SubagentTaskStatus, TurnContext, TurnResult,
};
use orrery_mcp::mcp_relay::McpRelay;
use orrery_sys::crypto::random_uuid;
use serde_json::Value;
use tokio::sync::Mutex;

use super::ClaudeSdkSessionOptions;
use super::settings::Settings;
use super::stopping::Stopping;
use crate::adapter::{HookCallback, Query, SdkError};
use crate::audit_hooks::ClaudeSdkAudit;
use crate::host_grants::{ConfirmClaudeSdkStopped, confirm_claude_sdk_stopped};
use crate::js::text_of;
use crate::live_controls::LiveTaskSet;
use crate::permission_bridge::{ClaudeSdkLiveTurn, ClaudeSdkPermissionBridge, ClaudeSdkTurnStep};
use crate::prewarm::ClaudeSdkSpare;
use crate::tool_telemetry::InProcessHookTelemetry;
use crate::usage::CallSample;

/// The turn under way.
pub(super) struct ActiveTurn {
    pub(super) id: String,
    /// Aborted when the turn is cancelled, and when it ends.
    pub(super) abort: AbortController,
    pub(super) started: i64,
    pub(super) done: Resolver<Result<TurnResult>>,
    pub(super) cancelled: Cell<bool>,
    /// The cancel was for the turn's own time limit.
    pub(super) timed_out: Cell<bool>,
    /// Stops the session when an interrupted turn does not end.
    pub(super) grace: RefCell<Option<Timeout>>,
    /// A call of this turn failed on a rate limit (#1127).
    pub(super) rate_limited_call: Cell<bool>,
    /// What Claude Code named the error of this turn's last main-loop call, if it failed (#2672).
    pub(super) call_error: RefCell<Option<String>>,
    /// Claude Code reported a usage limit reached during this turn.
    pub(super) rejected_in_turn: Cell<bool>,
    /// The turn's last main-loop call: what its context usage is read from.
    pub(super) last_call: RefCell<Option<CallSample>>,
    /// The retry on another model a person picked in this turn (#1135): from, to.
    pub(super) approved_fallback: RefCell<Option<(String, String)>>,
    /// The workflow step that started the turn, when one did.
    pub(super) step: Option<Rc<ClaudeSdkTurnStep>>,
}

impl ActiveTurn {
    pub(super) fn new(started: i64, step: Option<&TurnContext>) -> Rc<Self> {
        Rc::new(Self {
            id: random_uuid(),
            abort: AbortController::new(),
            started,
            done: Promise::with_resolver().1,
            cancelled: Cell::default(),
            timed_out: Cell::default(),
            grace: RefCell::default(),
            rate_limited_call: Cell::default(),
            call_error: RefCell::default(),
            rejected_in_turn: Cell::default(),
            last_call: RefCell::default(),
            approved_fallback: RefCell::default(),
            step: step.map(|step| {
                Rc::new(ClaudeSdkTurnStep {
                    task: step.task.clone(),
                    deliverables: step.deliverables.clone(),
                    sensitive: step.sensitive,
                    follow_up: u32::try_from(step.follow_up).unwrap_or(0),
                })
            }),
        })
    }
}

/// Text waiting for the running turn's next main-thread tool boundary (#1854).
pub(super) struct WaitingSteer {
    pub(super) turn_id: String,
    pub(super) text: String,
    /// Held for the next prompt when the turn ends without taking it.
    pub(super) hold: bool,
    pub(super) done: Resolver<Result<SteerResult>>,
    /// Takes it back when its caller gives up.
    pub(super) cancel: RefCell<Option<AbortListener>>,
}

impl WaitingSteer {
    fn settle(&self, outcome: SteerOutcome, reason: &str) {
        self.done.resolve(Ok(SteerResult {
            outcome,
            reason: Some(reason.to_owned()),
        }));
    }
}

/// One session's Claude Code and what is known about it. The callbacks Claude Code is given hold it weakly;
/// what keeps it is the session handed out and, until Claude Code's stream ends, the stream.
pub(super) struct Live {
    pub(super) o: Rc<ClaudeSdkSessionOptions>,
    /// Orrery's id for the session.
    pub(super) id: String,
    pub(super) stopping: Rc<Stopping>,
    /// The abort the query was started with.
    pub(super) abort: AbortController,
    /// A prewarmed process the session took.
    pub(super) spare: Option<Rc<ClaudeSdkSpare>>,
    pub(super) query: OnceCell<Query>,
    pub(super) bridge: OnceCell<Rc<ClaudeSdkPermissionBridge>>,
    pub(super) audit: OnceCell<ClaudeSdkAudit>,
    pub(super) relay: OnceCell<McpRelay>,
    pub(super) telemetry: Option<InProcessHookTelemetry>,
    /// Whether this process's end is the telemetry's: a restarting session (#1150) finishes its own.
    pub(super) own_telemetry: bool,
    pub(super) host_grants_on: bool,
    /// Claude Code was stopped for a revoked host grant; the promise says whether that is confirmed.
    pub(super) on_host_grant_revoked: Option<Rc<dyn Fn(Promise<bool>)>>,
    /// While a host grant may exist (#1150), checked again on a timer too: a command may use it between calls.
    pub(super) host_grant_check: RefCell<Option<Timeout>>,

    /// Resolves true once the session is open; false if it never is.
    pub(super) admitted: Resolver<bool>,
    /// Aborted when the session ends: its MCP servers serve nothing after it (#1125).
    pub(super) session_live: AbortController,
    /// Claude Code ended, or did what the session cannot go on after.
    pub(super) ended: Cell<bool>,
    terminating: RefCell<Option<Promise<()>>>,
    pub(super) closed: Resolver<()>,

    active: RefCell<Option<Rc<ActiveTurn>>>,
    pub(super) waiting_steers: RefCell<Vec<Rc<WaitingSteer>>>,
    /// Text held for the next prompt: a person's guidance no turn could take.
    pub(super) held_guidance: RefCell<Vec<String>>,

    pub(super) updates: Listeners<SessionUpdateEvent>,
    pub(super) reports: Listeners<AgentReportInput>,

    /// The last entry of the session's own transcript chain Claude Code reported (#1140): where a fork taken
    /// now would branch. A fork starts at its own fork point; a resumed session does not know its last entry
    /// until Claude Code reports one, and a fork without a point takes it all.
    pub(super) fork_point: RefCell<Option<String>>,
    /// The role subagents Claude Code started in this session (#1141), by task id.
    pub(super) tasks: RefCell<IndexMap<String, SubagentTask>>,
    /// Other subagents' tasks (#1141), by id: the type each started as, so their calls are placed.
    pub(super) other_tasks: RefCell<IndexMap<String, String>>,
    /// Which tool call started the subagent that made a tool call, from the stream (this turn's).
    pub(super) parents: RefCell<HashMap<String, String>>,
    /// The tool uses Claude Code reported, by id: each one's tool.
    pub(super) tools: RefCell<HashMap<String, String>>,

    pub(super) settings: RefCell<Settings>,
    /// Changes asked for and not yet settled: no turn starts then, and no change starts during a turn.
    pub(super) config_pending: Cell<usize>,
    /// One change at a time, so the SDK and the options never disagree about the order.
    pub(super) config_order: Mutex<()>,
    /// One control at a time, after any config change already asked for.
    pub(super) control_order: Mutex<()>,
    /// Claude Code's retry offers being put to a person now: no live model switch meanwhile (#1144).
    pub(super) offers_open: Cell<usize>,
    /// Claude Code's background tasks, and the permission mode it last reported (#1144).
    pub(super) live_tasks: RefCell<LiveTaskSet>,
    pub(super) permission_mode: RefCell<Option<String>>,
    /// Set while Orrery waits for Claude Code to confirm it left a mode Orrery does not offer: no turn starts.
    pub(super) mode_fenced: Cell<bool>,
    /// The MCP servers a live control turned off (#1144), for the step's put-back.
    pub(super) mcp_off: RefCell<HashSet<String>>,
    pub(super) rate_limit: RefCell<Option<Value>>,

    /// A tool-only session's tools, by Claude's name for them (#1904).
    pub(super) tool_only_names: Option<HashSet<String>>,
    /// A tool-only session's inventory (#1904): set once this Claude Code process's `system/init` showed only
    /// the session's own tools and servers, and cleared on any report that does not. It belongs to this
    /// process: a replaced or restarted Claude Code starts unverified.
    pub(super) tool_only_verified: Cell<bool>,
}

/// What a [`Live`] starts with.
pub(super) struct Starting {
    pub(super) id: String,
    pub(super) stopping: Rc<Stopping>,
    pub(super) spare: Option<Rc<ClaudeSdkSpare>>,
    pub(super) telemetry: Option<InProcessHookTelemetry>,
    pub(super) own_telemetry: bool,
    pub(super) host_grants_on: bool,
    pub(super) on_host_grant_revoked: Option<Rc<dyn Fn(Promise<bool>)>>,
    pub(super) fork_point: Option<String>,
    pub(super) tool_only_names: Option<HashSet<String>>,
}

impl Live {
    pub(super) fn new(o: Rc<ClaudeSdkSessionOptions>, starting: Starting) -> Rc<Self> {
        Rc::new(Self {
            o,
            id: starting.id,
            stopping: starting.stopping,
            abort: starting
                .spare
                .as_ref()
                .map_or_else(AbortController::new, |spare| spare.abort.clone()),
            spare: starting.spare,
            query: OnceCell::new(),
            bridge: OnceCell::new(),
            audit: OnceCell::new(),
            relay: OnceCell::new(),
            telemetry: starting.telemetry,
            own_telemetry: starting.own_telemetry,
            host_grants_on: starting.host_grants_on,
            on_host_grant_revoked: starting.on_host_grant_revoked,
            host_grant_check: RefCell::default(),
            admitted: Promise::with_resolver().1,
            session_live: AbortController::new(),
            ended: Cell::default(),
            terminating: RefCell::default(),
            closed: Promise::with_resolver().1,
            active: RefCell::default(),
            waiting_steers: RefCell::default(),
            held_guidance: RefCell::default(),
            updates: Listeners::new(),
            reports: Listeners::new(),
            fork_point: RefCell::new(starting.fork_point),
            tasks: RefCell::default(),
            other_tasks: RefCell::default(),
            parents: RefCell::default(),
            tools: RefCell::default(),
            settings: RefCell::default(),
            config_pending: Cell::default(),
            config_order: Mutex::default(),
            control_order: Mutex::default(),
            offers_open: Cell::default(),
            live_tasks: RefCell::default(),
            permission_mode: RefCell::new(Some("default".to_owned())),
            mode_fenced: Cell::default(),
            mcp_off: RefCell::default(),
            rate_limit: RefCell::default(),
            tool_only_names: starting.tool_only_names,
            tool_only_verified: Cell::default(),
        })
    }

    pub(super) fn agent_id(&self) -> &str {
        &self.o.agent.id
    }

    /// An error of this session's agent.
    pub(super) fn error(&self, code: ErrorCode, what: &str) -> OrreryError {
        self.stopping.error(code, what)
    }

    /// The running query. There is one from the moment the session is open.
    pub(super) fn sdk(&self) -> Result<Query, SdkError> {
        self.query.get().cloned().ok_or_else(SdkError::adapter_gone)
    }

    pub(super) fn terminating(&self) -> bool {
        self.terminating.borrow().is_some()
    }

    /// Nothing more is asked of Claude Code.
    pub(super) fn over(&self) -> bool {
        self.ended.get() || self.terminating()
    }

    pub(super) fn check_live(&self) -> Result<()> {
        if self.over() {
            Err(self.error(ErrorCode::AgentTransport, "the session has ended"))
        } else {
            Ok(())
        }
    }

    // ---- the turn --------------------------------------------------------------------------

    /// The turn that has not ended, cancelled or not.
    pub(super) fn active_turn(&self) -> Option<Rc<ActiveTurn>> {
        self.active.borrow().clone()
    }

    pub(super) fn start_turn(&self, turn: Rc<ActiveTurn>) {
        self.active.replace(Some(turn));
    }

    /// The turn a call is decided and answered in: not ended, not cancelled.
    fn answerable_turn(&self) -> Option<Rc<ActiveTurn>> {
        self.active_turn()
            .filter(|turn| !turn.cancelled.get() && !turn.abort.signal().aborted())
    }

    pub(super) fn live_turn(&self) -> Option<ClaudeSdkLiveTurn> {
        self.answerable_turn().map(|turn| ClaudeSdkLiveTurn {
            id: turn.id.clone(),
            signal: turn.abort.signal(),
            step: turn.step.clone(),
        })
    }

    pub(super) fn live_turn_id(&self) -> Option<String> {
        self.answerable_turn().map(|turn| turn.id.clone())
    }

    pub(super) fn settle(&self, turn: &Rc<ActiveTurn>, outcome: Result<TurnResult>) {
        if !self.active.borrow().as_ref().is_some_and(|now| Rc::ptr_eq(now, turn)) {
            return;
        }
        self.active.replace(None);
        self.end_steers(&turn.id);
        turn.abort.abort("turn ended");
        self.parents.borrow_mut().clear();
        let grace = turn.grace.take();
        drop(grace);
        turn.done.resolve(outcome);
    }

    /// Ends the running turn, if there is one, with `error`.
    pub(super) fn fail_turn(&self, error: &OrreryError) {
        if let Some(turn) = self.active_turn() {
            self.settle(&turn, Err(error.clone()));
        }
    }

    pub(super) fn request_cancel(self: &Rc<Self>, reason: &str) {
        self.cancel_turn(reason, false);
    }

    /// [`request_cancel`](Self::request_cancel), and whether the turn's own time limit is why.
    pub(super) fn cancel_turn(self: &Rc<Self>, reason: &str, timed_out: bool) {
        let Some(turn) = self.active_turn().filter(|turn| !turn.cancelled.replace(true)) else {
            return;
        };
        turn.timed_out.set(timed_out);
        turn.abort.abort(reason);
        let grace_ms = self.o.cancel_grace_ms.unwrap_or(self.o.agent.cancel_grace_ms);
        self.o.logger.debug(
            "interrupting claude turn",
            json!({ "reason": reason, "graceMs": grace_ms }),
        );
        if let Ok(sdk) = self.sdk() {
            // The process may already be gone.
            drop(Promise::start(async move { sdk.interrupt().await.is_ok() }));
        }
        let (live, stuck, reason) = (self.clone(), turn.clone(), reason.to_owned());
        let grace = Timeout::new(u64::try_from(grace_ms).unwrap_or(0), move || {
            let what =
                format!("Claude Code did not end its turn within {grace_ms}ms of an interrupt ({reason}); stopping it");
            let error = live
                .error(ErrorCode::AgentTransport, &what)
                .with_details(json!({ "reason": reason }));
            live.settle(&stuck, Err(error));
            live.terminate(true);
        });
        turn.grace.replace(Some(grace));
    }

    // ---- in-turn steering (#1854) ------------------------------------------------------------

    /// What waits for `turn_id`, taken out.
    fn take_steers(&self, turn_id: &str) -> Vec<Rc<WaitingSteer>> {
        let mut waiting = self.waiting_steers.borrow_mut();
        waiting.extract_if(.., |steer| steer.turn_id == turn_id).collect()
    }

    /// Orrery's own steer hook: after a tool call of the main thread in the live turn, the text waiting for
    /// that turn goes to the model with the tool's result. A subagent's tool calls take none.
    pub(super) fn steer_hook(self: &Rc<Self>) -> HookCallback {
        let live = Rc::downgrade(self);
        Rc::new(move |input, _, _| {
            let answer = live.upgrade().and_then(|live| live.steer_after_tool(&input));
            Box::pin(std::future::ready(answer.unwrap_or_else(|| json!({}))))
        })
    }

    fn steer_after_tool(&self, input: &Value) -> Option<Value> {
        let turn = self.active_turn().filter(|turn| !turn.cancelled.get())?;
        if text_of(input.get("agent_id")).is_some() {
            return None;
        }
        let mine = self.take_steers(&turn.id);
        if mine.is_empty() {
            return None;
        }
        // Handed to Claude Code, which never confirms that a hook's added context reached the model: no later
        // message is tied to this output (the next assistant message is not proof), so the outcome stays
        // `unknown`, and a peer batch goes back as a possible repeat.
        for steer in &mine {
            steer.settle(
                SteerOutcome::Unknown,
                "Claude Code does not confirm that a hook's context reached the model",
            );
        }
        let event = match text_of(input.get("hook_event_name")) {
            Some("PostToolUseFailure") => "PostToolUseFailure",
            _ => "PostToolUse",
        };
        let text: Vec<&str> = mine.iter().map(|steer| steer.text.as_str()).collect();
        Some(json!({
            "hookSpecificOutput": { "hookEventName": event, "additionalContext": text.join("\n\n") },
        }))
    }

    /// A turn ended: what still waits for it was not taken, and is held or handed back.
    fn end_steers(&self, turn_id: &str) {
        for steer in self.take_steers(turn_id) {
            let outcome = if steer.hold {
                self.held_guidance.borrow_mut().push(steer.text.clone());
                SteerOutcome::NextPrompt
            } else {
                SteerOutcome::NotSteered
            };
            steer.settle(outcome, "the turn ended before its next tool call");
        }
    }

    // ---- what the session's listeners hear -----------------------------------------------------

    pub(super) fn emit(&self, raw: SessionUpdate) {
        let event = SessionUpdateEvent::new(self.id.clone(), raw, self.o.clock.now());
        self.updates.emit(&event);
    }

    // ---- the end -------------------------------------------------------------------------------

    /// End the input and give Claude Code its grace to exit, then stop it ([`Stopping::see_out`]). Settles
    /// either way. With `group` (a stuck or failed session, a revoked host grant) its whole process group
    /// goes; asked while a normal close runs, it turns that into one.
    pub(super) fn terminate(self: &Rc<Self>, group: bool) -> Promise<()> {
        if group {
            self.stopping.take_everything();
        }
        self.stopping.close();
        if let Some(ending) = &*self.terminating.borrow() {
            return ending.clone();
        }
        let (ending, over) = Promise::with_resolver();
        self.terminating.replace(Some(ending.clone()));
        // Retired first: nothing new is admitted or started once teardown begins.
        self.admitted.resolve(false);
        self.session_live.abort_default();
        let relay_closed = self.relay.get().map(|relay| Promise::spawn(relay.close()));
        match (self.query.get(), &self.spare) {
            (Some(query), _) => query.end_prompts(),
            // A spare never claimed is discarded: its process ends on its own.
            (None, Some(spare)) => spare.spare.close(),
            (None, None) => {}
        }
        let live = self.clone();
        spawn(async move {
            let grace = Duration::from_millis(live.o.exit_grace_ms);
            live.stopping.see_out(grace, &live.abort).await;
            if let Some(query) = live.query.get() {
                query.close();
            }
            // Closed means nothing of it still runs on the other machine either, or says it may.
            let _unconfirmed = live.stopping.confirmed().await;
            if let Some(relay_closed) = relay_closed {
                relay_closed.await;
            }
            // The last reports and lines the hooks recorded are handed over before the session counts as
            // closed.
            if let Some(audit) = live.audit.get() {
                audit.flush();
            }
            let check = live.host_grant_check.take();
            drop(check);
            if let Some(telemetry) = live.telemetry.as_ref().filter(|_| live.own_telemetry) {
                telemetry.finish().await;
            }
            live.closed.resolve(());
            over.resolve(());
        });
        ending
    }

    /// The session cannot go on: its turn fails with `error` and Claude Code's whole process group goes.
    pub(super) fn stop_for(self: &Rc<Self>, error: &OrreryError) {
        self.ended.set(true);
        self.fail_turn(error);
        self.terminate(true);
    }

    /// An answerer that failed fails the live turn it was asked in, as on the ACP route, and the session is
    /// retired with it: Claude's turn has not ended, and whatever it sends later must never be taken for the
    /// next prompt's (#1306 review).
    pub(super) fn fail_ask(self: &Rc<Self>, turn_id: &str, error: &OrreryError) {
        if self.active_turn().is_some_and(|turn| turn.id == turn_id) {
            self.stop_for(error);
        }
    }
}

impl Live {
    /// Whether one of the session's roles (#1141) has a task running.
    pub(super) fn role_running(&self) -> bool {
        let running = |task: &SubagentTask| task.status == SubagentTaskStatus::Running;
        self.tasks.borrow().values().any(running)
    }

    /// A judged host grant that no longer holds (#1150): Claude Code and what it started are killed at once,
    /// the live turn fails saying why, and the session is retired.
    pub(super) fn stop_for_host_grant(self: &Rc<Self>) {
        if self.ended.get() && self.terminating() {
            return;
        }
        let error = self.host_grant_revoked();
        // Host grants are only ever on for a local Claude Code; a remote one is never confirmed.
        let process = &self.stopping.process;
        let local = process.spawned() && self.o.remote.is_none();
        self.ended.set(true);
        if local {
            process.kill_tree();
        }
        self.stop_for(&error);
        let stopped = if local {
            Promise::spawn(confirm_claude_sdk_stopped(ConfirmClaudeSdkStopped::of(process)))
        } else {
            Promise::resolved(false)
        };
        if let Some(revoked) = &self.on_host_grant_revoked {
            revoked(stopped);
        }
    }
}

/// `f` on the session behind a callback Claude Code holds, while there is one.
pub(super) fn with_live<T>(live: &Weak<Live>, f: impl FnOnce(&Rc<Live>) -> T) -> Option<T> {
    live.upgrade().as_ref().map(f)
}
