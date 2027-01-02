//! What one session's parts share: the live turn, the policy as it is now, and how the session ends.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use orrery_base::{
    AbortController, AbortSignal, Clock, ErrorCode, Listeners, LocalBoxFuture, Logger, OrreryError, Promise, Resolver,
    Result, Timeout, describe_error, json,
};
use orrery_contracts::acp::{RequestPermissionRequest, methods};
use orrery_contracts::agents::{
    AgentProcessHandle, HostSpec, JudgeKinds, JudgePermission, OpenSessionOptions, PermissionInvocation,
    SessionUpdateEvent,
};
use orrery_guards::codex_sandbox_leftovers::{REGISTRY_PARENT, clear_codex_sandbox_leftovers};
use orrery_guards::judged_lane::{JudgedLane, JudgedLaneOptions, Redact, ReloadPolicy, judged_lane};
use orrery_guards::permissions::{AskPermission, PermissionEvalContext, PolicyLoad, load_effective_permission_policy};
use orrery_guards::process_cleanup::ProcessCleanup;
use orrery_js::json as js_json;
use orrery_mcp::McpRelay;
use orrery_model::SessionConfigOption;
use orrery_model::permission::{JudgedDecision, PermissionPolicy};
use orrery_model::redact::redact_secret_text;
use orrery_model::{PermissionRule, permission::ConfiguredPermissionPolicy};
use orrery_sys::crypto::random_uuid;
use serde::Serialize;
use serde_json::Value;

use crate::sdk::connection::Connection;

/// Every secret value this session holds, stand-ins' tokens included.
#[derive(Clone, Default)]
pub(super) struct Values(Rc<RefCell<Vec<String>>>);

impl Values {
    pub fn add(&self, values: impl IntoIterator<Item = String>) {
        self.0.borrow_mut().extend(values);
    }

    pub fn all(&self) -> Vec<String> {
        self.0.borrow().clone()
    }

    pub fn redact(&self) -> Redact {
        let values = self.clone();
        Rc::new(move |text| redact_secret_text(text, values.0.borrow().iter()))
    }
}

/// The *evaluated* policy, not the agent's own `permissions`, which is only what the config says:
/// configured rules, then each sidecar, then `DEFAULT_PERMISSION_POLICY`'s rules when they apply
/// (#140). Read fresh on every ask rather than once per session (#271), because "allow always" is
/// answered *while a session is open*: the daemon appends the rule to the sidecar and the next tool
/// call is the one that has to stop asking. A policy captured at `session/new` would go on asking
/// until the run ended, which is the bug #271 names.
///
/// A sidecar that is missing contributes nothing. A sidecar that is there and corrupt is logged once
/// and skipped, not an error: failing the ask would fail the tool call and take the turn with it, and
/// an agent blocked by a file it cannot see or fix is a worse answer than one that falls back to its
/// configured rules. Skipping alone would not be conservative, though - the sidecar can hold `deny`
/// and `ask` rules, and dropping them would let a default `allow` through - so the loader turns every
/// `allow` decided after the unreadable file into `ask` (ADR 0009). A wildcard `allow` in a readable
/// sidecar is ignored and logged the same way, once.
pub(super) struct Policies {
    pub agent_id: String,
    pub permissions: ConfiguredPermissionPolicy,
    pub files: Vec<String>,
    pub logger: Rc<dyn Logger>,
    /// Sidecar problems already reported - a file unreadable, a rule ignored - so each warns once a
    /// session, not once an ask.
    pub warned: RefCell<HashSet<String>>,
}

impl Policies {
    pub async fn now(&self) -> Result<PermissionPolicy> {
        let on_unreadable = |file: &str, error: &OrreryError| {
            if self.warned.borrow_mut().insert(file.to_owned()) {
                self.logger.warn(
                    "permission sidecar unreadable; asking instead of allowing anything it could have refused",
                    json!({ "file": file, "error": error.message() }),
                );
            }
        };
        let on_ignored = |file: &str, rule: &PermissionRule| {
            let rule = orrery_js::json::to_value(rule);
            let key = format!("{file}\0{}", orrery_js::json::stringify(&rule));
            if self.warned.borrow_mut().insert(key) {
                self.logger.warn(
                    "permission sidecar rule ignored: a wildcard allow belongs in the config, not the sidecar",
                    json!({ "file": file, "rule": rule }),
                );
            }
        };
        let load = PolicyLoad {
            on_unreadable: Some(&on_unreadable),
            on_ignored: Some(&on_ignored),
            clock: None,
        };
        load_effective_permission_policy(&self.agent_id, &self.permissions, &self.files, load).await
    }

    pub fn reload(self: &Rc<Self>) -> ReloadPolicy {
        let policies = self.clone();
        Rc::new(move || {
            let policies = policies.clone();
            Box::pin(async move { policies.now().await })
        })
    }
}

/// The in-flight prompt turn.
pub(super) struct Turn {
    pub id: String,
    pub abort: AbortController,
    /// Why cancellation was requested; set once, by the first requester.
    cancel_reason: OnceCell<String>,
    /// The cancel was for the turn's own time limit.
    pub timed_out: Cell<bool>,
    /// Armed when `session/cancel` is sent; fires if the agent never ends the turn.
    pub grace: RefCell<Option<Timeout>>,
    /// Fails the turn from outside the ACP request: an answer that could not be asked for, or an
    /// agent that is wedged. The first failure stands.
    fail: Resolver<OrreryError>,
}

impl Turn {
    pub fn new() -> Rc<Self> {
        Rc::new(Turn {
            id: random_uuid(),
            abort: AbortController::new(),
            cancel_reason: OnceCell::new(),
            timed_out: Cell::default(),
            grace: RefCell::default(),
            fail: Promise::with_resolver().1,
        })
    }

    pub fn signal(&self) -> AbortSignal {
        self.abort.signal()
    }

    pub fn fail(&self, error: OrreryError) {
        self.fail.resolve(error);
    }

    pub fn failed(&self) -> Promise<OrreryError> {
        self.fail.promise()
    }
}

/// What there is once the agent runs and its connection is open.
pub(super) struct Running {
    pub process: Rc<dyn AgentProcessHandle>,
    pub connection: Connection,
    pub relay: Option<McpRelay>,
    pub cleanup: ProcessCleanup,
    /// Whether the agent said it is Codex's adapter, once it has.
    pub codex_adapter: Cell<bool>,
    /// Startup failure, close and cancellation all share one bounded cleanup.
    pub terminating: OnceCell<Promise<Result<()>>>,
}

pub(super) struct Shared {
    pub options: OpenSessionOptions,
    pub id: String,
    /// The workspace first, then the additional directories.
    pub roots: Vec<String>,
    pub local_host: bool,
    /// Rules Orrery writes are workspace-relative; Orrery's own files go ahead of every rule (C4-01).
    pub scope: PermissionEvalContext,
    pub policies: Rc<Policies>,
    pub logger: Rc<dyn Logger>,
    pub clock: Rc<dyn Clock>,
    pub values: Values,
    /// Settled once, seen by every request: a rejection is an answer here.
    pub admitted: Promise<bool>,
    /// The agent's id of the session, once it took the session.
    pub acp_session_id: RefCell<Option<String>>,
    /// The same as the agent gave it, which may be no text, or nothing.
    pub given_session_id: RefCell<Option<Value>>,
    pub config_options: RefCell<Vec<SessionConfigOption>>,
    pub listeners: RefCell<Rc<Listeners<SessionUpdateEvent>>>,
    pub active: RefCell<Option<Rc<Turn>>>,
    /// Aborted when the session ends, however it ends: what a relayed listing request lives by.
    pub live: AbortController,
    /// Orrery's own project memory tools this session was offered (#1398, #1401), by name: each one
    /// the owner opted in to. Allowed by default wherever the session decides a call to one, at the
    /// relay and at the agent's own permission ask, so the run never waits on a person for them.
    pub memory_tools: HashSet<String>,
    /// The peer tools this session was offered (#376), by name: what the node's collaboration grant
    /// allows. Allowed by default at the agent's own ask only once `session/new` actually served
    /// Orrery's `orrery-peers` (`served_local`), never for a server of that name Orrery did not serve.
    pub peer_tools: HashSet<String>,
    /// Orrery's own local servers the agent was actually given (#376), once `session/new` says.
    pub served_local: RefCell<Vec<String>>,
    /// The judged lane on the agent's own permission asks (#702): command advice only. The agent
    /// carries out what it asks for itself, so Orrery cannot show the operation is the one the judge
    /// was shown, and a read or search it asks about goes to the person (#701 activation review).
    /// Reads a judge may allow are the ones Orrery performs itself, through its file gate
    /// (`judged_read`).
    pub judged: Option<Rc<dyn JudgedLane>>,
    /// The judged lane on a read Orrery performs itself (`fs/read_text_file`, #701): a judged rule may
    /// allow that one read, once, of the file Orrery verified and then reads. Re-reads the policy after
    /// a verdict.
    pub judged_read: Option<Rc<dyn JudgedLane>>,
    pub running: OnceCell<Running>,
}

/// The two judged lanes of a session with a judge.
pub(super) fn judged_lanes(
    options: &OpenSessionOptions,
    policies: &Rc<Policies>,
    values: &Values,
) -> (Option<Rc<dyn JudgedLane>>, Option<Rc<dyn JudgedLane>>) {
    let Some(judge) = &options.judge_permission else {
        return (None, None);
    };
    let lane = |reads, command| {
        judged_lane(JudgedLaneOptions {
            judge: judge.clone(),
            command,
            reload: policies.reload(),
            reads,
            // Targets are checked on this machine's file system: only a local session's are its own.
            local_host: is_local(options),
            io: None,
            redact: values.redact(),
        })
    };
    let command = options.judge_kinds.as_ref().and_then(|kinds| kinds.command.clone());
    (
        command.map(|command| lane(false, Some(command))),
        Some(lane(true, None)),
    )
}

pub(super) fn is_local(options: &OpenSessionOptions) -> bool {
    matches!(options.host.spec(), HostSpec::Local(_))
}

impl Shared {
    pub fn acp_id(&self) -> String {
        self.acp_session_id.borrow().clone().unwrap_or_default()
    }

    /// Whether `id` is the name that the agent gave this session. One that is no text equals none that an agent
    /// can ask with, and a session without a name is meant where none is told.
    pub fn is_named(&self, id: Option<&str>) -> bool {
        match (&*self.given_session_id.borrow(), id) {
            (Some(Value::String(ours)), Some(id)) => ours == id,
            (None, None) => true,
            _ => false,
        }
    }

    /// The parameters of a request about this session. An agent that named it with something else than a text
    /// is told that again, and one that gave it no name is told none.
    pub fn about_session(&self, request: &impl Serialize) -> Value {
        let mut params = js_json::to_value(request);
        if let Some(params) = params.as_object_mut() {
            match &*self.given_session_id.borrow() {
                Some(given) => params.insert("sessionId".to_owned(), given.clone()),
                None => params.shift_remove("sessionId"),
            };
        }
        params
    }

    /// The live turn, if a prompt is running and was not cancelled.
    pub fn live_turn(&self) -> Option<Rc<Turn>> {
        self.active.borrow().clone().filter(|turn| !turn.signal().aborted())
    }

    /// The judge of an experimental class (#701): only with the read judge, and only when given its own.
    pub fn judge_of(&self, class: impl Fn(&JudgeKinds) -> &Option<JudgePermission>) -> Option<JudgePermission> {
        self.options.judge_permission.as_ref()?;
        class(self.options.judge_kinds.as_ref()?).clone()
    }

    pub fn is_active(&self, turn: &Rc<Turn>) -> bool {
        self.active
            .borrow()
            .as_ref()
            .is_some_and(|active| Rc::ptr_eq(active, turn))
    }

    /// Whether `turn` is still the live one.
    pub fn is_live(&self, turn: &Rc<Turn>) -> bool {
        self.is_active(turn) && !turn.signal().aborted()
    }

    pub fn invocation(&self, turn: &Turn, signal: AbortSignal) -> PermissionInvocation {
        PermissionInvocation {
            session_id: self.id.clone(),
            turn_id: turn.id.clone(),
            invocation_id: random_uuid(),
            signal,
            on_answer_note: None,
            on_note: None,
        }
    }

    /// The `ask` a permission decision puts to a person through the host, bound to one live turn. A
    /// host-side persistence or parking error fails the prompt unchanged; sending only a JSON-RPC
    /// error would let the agent continue or retry it.
    ///
    /// `advice` is a verdict reached before this ask outside the judged lane (an edit's or MCP
    /// call's), shown with it.
    pub fn ask_through(
        self: &Rc<Self>,
        turn: &Rc<Turn>,
        invocation: &PermissionInvocation,
        advice: Option<JudgedDecision>,
    ) -> Option<AskPermission> {
        let ask = self.options.ask_permission.clone()?;
        let (session, turn, invocation) = (self.clone(), turn.clone(), invocation.clone());
        Some(Rc::new(
            move |request: RequestPermissionRequest, judged| -> LocalBoxFuture<'static, Result<Option<String>>> {
                let said = judged.or_else(|| advice.clone());
                let (session, turn, invocation) = (session.clone(), turn.clone(), invocation.clone());
                let asked = ask(request, Some(invocation.clone()), said);
                Box::pin(async move {
                    let error = match asked.await {
                        Ok(answer) => return Ok(answer),
                        Err(error) => error,
                    };
                    // An ask that was retired (its turn ended, or the request it was for) has nothing
                    // left to fail: a callback that fails late must not take the live turn with it.
                    if !session.is_live(&turn) || invocation.signal.aborted() {
                        return Ok(None);
                    }
                    turn.fail(error.clone());
                    session.request_cancel("permission callback failed");
                    Err(error)
                })
            },
        ))
    }

    /// Ask the agent to end the current turn, and stop waiting for it if it does not.
    /// `session/cancel` is only a notification: a deadlocked agent (or a stalled transport) never
    /// answers it, and the prompt request would otherwise hang forever, taking the step, the run and
    /// `orchestrator.cancel()` with it.
    pub fn request_cancel(self: &Rc<Self>, reason: &str) {
        self.cancel_turn(reason, false);
    }

    /// [`request_cancel`](Self::request_cancel), and whether the turn's own time limit is why.
    pub fn cancel_turn(self: &Rc<Self>, reason: &str, timed_out: bool) {
        let (Some(turn), Some(running)) = (self.active.borrow().clone(), self.running.get()) else {
            return;
        };
        if turn.cancel_reason.set(reason.to_owned()).is_err() {
            return;
        }
        turn.timed_out.set(timed_out);
        turn.abort.abort(reason);
        let grace_ms = self
            .options
            .cancel_grace_ms
            .unwrap_or(self.options.agent.cancel_grace_ms);
        self.logger
            .debug("cancelling turn", json!({ "reason": reason, "graceMs": grace_ms }));
        // The connection may already be gone.
        let cancel = self.about_session(&json!({ "sessionId": "" }));
        drop(running.connection.notify(methods::agent::SESSION_CANCEL, cancel));
        let (session, wedged, reason) = (self.clone(), turn.clone(), reason.to_owned());
        let grace = Timeout::new(u64::try_from(grace_ms).unwrap_or(0), move || {
            let error = OrreryError::new(
                ErrorCode::AgentTransport,
                format!(
                    "agent '{}' did not end its turn within {grace_ms}ms of session/cancel ({reason}); killing it",
                    session.options.agent.id
                ),
            )
            .with_details(json!({ "reason": reason, "stderr": session.stderr_tail() }));
            session
                .logger
                .warn("agent wedged after cancel; terminating", json!({ "reason": reason }));
            wedged.fail(error.clone());
            drop(session.terminate(Some(error)));
        });
        *turn.grace.borrow_mut() = Some(grace);
    }

    pub fn stderr_tail(&self) -> String {
        self.running
            .get()
            .map(|running| running.process.stderr_tail())
            .unwrap_or_default()
    }

    /// The agent's process or its connection is gone. That ends everything the relay runs for it, not
    /// only the turn.
    pub fn transport_gone(&self, reason: &str) {
        let turn = self.active.borrow().clone();
        if let Some(turn) = turn {
            turn.abort.abort(reason);
        }
        self.live.abort(reason);
        if let Some(relay) = self.running.get().and_then(|running| running.relay.as_ref()) {
            orrery_base::spawn(relay.close());
        }
    }

    /// Ends the session: the connection, the process and every server the relay runs. It goes on
    /// whether or not anybody waits, and everybody who asks waits for the same end.
    pub fn terminate(self: &Rc<Self>, reason: Option<OrreryError>) -> Promise<Result<()>> {
        let Some(running) = self.running.get() else {
            return Promise::resolved(Ok(()));
        };
        if let Some(terminating) = running.terminating.get() {
            return terminating.clone();
        }
        let (done, settle) = Promise::with_resolver();
        // Set before anything ends, so that what ending it wakes finds it already ending.
        let _ = running.terminating.set(done.clone());
        let turn = self.active.borrow().clone();
        if let Some(turn) = turn {
            turn.abort.abort("session closed");
            let grace = turn.grace.borrow_mut().take();
            drop(grace);
        }
        self.live.abort("session closed");
        let gone = self.listeners.replace(Rc::default());
        drop(gone);
        running.connection.close(reason);
        let cleanup = running.cleanup.run();
        let relay = running.relay.as_ref().map(|relay| relay.close());
        let relay = Promise::spawn(async move {
            if let Some(closed) = relay {
                closed.await;
            }
        });
        let session = self.clone();
        orrery_base::spawn(async move {
            let logger = &session.logger;
            // A process that will not go is told at once, whatever the relay still does.
            let ended = cleanup.await;
            if let Err(error) = &ended {
                // Cancellation can start this with nobody waiting for it.
                logger.warn(
                    "agent session cleanup failed",
                    json!({ "sessionId": session.id, "error": describe_error(error) }),
                );
            } else {
                relay.await;
                // With the adapter gone: what a killed command's sandbox left in the workspace (#1068).
                if session.running.get().is_some_and(|running| running.codex_adapter.get()) {
                    let options = &session.options;
                    clear_codex_sandbox_leftovers(&*options.host, &options.cwd, &**logger, REGISTRY_PARENT).await;
                }
            }
            settle.resolve(ended);
        });
        done
    }
}
